//! Interpreter Router: AI-first NLI with explicit deterministic fallback override.
//!
//! This module decides *which* interpreter handles a user message, without
//! duplicating any business logic:
//!   * `/fallback` (explicit, one-message override) → deterministic interpreter, never AI.
//!   * `/nli` (explicit) → force AI NLI attempt; automatic fallback if AI unavailable.
//!   * Normal messages → AI NLI is primary when AI is accessible, otherwise
//!     deterministic interpreter.
//!
//! Both interpreters converge on the same `NormalizedCommand` and flow through
//! the unchanged validation → RBAC → CommandEngine → FinanceService pipeline.
//! The router only selects the interpreter and logs the decision; it never
//! executes commands, never touches the database, and never bypasses
//! confirmation, idempotency, or audit controls.

use yakassist_core::{AppResult, ErrorCode, ExecutionMode, Language};
use tracing::info;

/// Which interpreter should handle the current message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InterpreterMode {
    /// AI NLI is primary; deterministic interpreter is the automatic fallback.
    AiFirst,
    /// The user explicitly requested the deterministic interpreter for one
    /// message via `/fallback`.
    ForcedDeterministic,
    /// The user explicitly requested AI NLI for one message via `/nli`.
    ForcedAi,
}

impl InterpreterMode {
    /// Stable code persisted in session context: `"nli"` or `"fallback"`.
    /// Both AI-primary modes persist as `"nli"`; only an explicit `/fallback`
    /// persists as `"fallback"`.
    pub fn code(self) -> &'static str {
        match self {
            InterpreterMode::AiFirst | InterpreterMode::ForcedAi => "nli",
            InterpreterMode::ForcedDeterministic => "fallback",
        }
    }

    /// Parse a persisted code back into a persistent mode. `"nli"` maps to the
    /// AI-first default, not the one-shot forced mode.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "nli" => Some(InterpreterMode::AiFirst),
            "fallback" => Some(InterpreterMode::ForcedDeterministic),
            _ => None,
        }
    }
}

/// The outcome of interpreter selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedInterpreter {
    /// Use AI NLI (may itself fall back to deterministic internally if AI
    /// fails — see [`InterpreterSelection`]).
    AiNli,
    /// Use the deterministic interpreter directly.
    Deterministic,
}

/// Full result of interpreter selection, including the reason for observability.
#[derive(Debug, Clone)]
pub struct InterpreterSelection {
    pub mode: InterpreterMode,
    pub interpreter: SelectedInterpreter,
    pub reason: &'static str,
    /// True when an explicit override keyword was recognized.
    pub override_used: bool,
}

/// Recognized explicit override keywords, only honored at the start of a
/// message (after optional leading whitespace). Embedded occurrences inside a
/// sentence do not activate override mode.
const KEYWORD_FALLBACK: &str = "/fallback";
const KEYWORD_NLI: &str = "/nli";

/// Detect an explicit interpreter override at the start of `text`.
///
/// Returns `Some((mode, stripped_text))` when the message begins with a
/// recognized keyword. The keyword is removed and the remainder (with leading
/// whitespace trimmed) is returned so callers never pass the keyword to a
/// parser. Returns `None` for ordinary text.
pub fn parse_override(text: &str) -> Option<(InterpreterMode, String)> {
    let trimmed = text.trim_start();
    let lower = trimmed.to_ascii_lowercase();

    for (keyword, mode) in [
        (KEYWORD_FALLBACK, InterpreterMode::ForcedDeterministic),
        (KEYWORD_NLI, InterpreterMode::ForcedAi),
    ] {
        if lower == keyword {
            // Keyword alone, no message to interpret.
            return Some((mode, String::new()));
        }
        if let Some(rest) = trimmed.strip_prefix(keyword) {
            // Only treat as a keyword when it is followed by whitespace or end
            // of string, so "/fallback-foo" or "x/fallback" do not trigger.
            let next = rest.chars().next();
            if next.map(|c| c.is_whitespace()).unwrap_or(true) {
                let stripped = rest.trim_start();
                return Some((mode, stripped.to_string()));
            }
        }
    }

    None
}

/// Select the interpreter for a message.
///
/// `ai_accessible` reflects whether the AI provider could be reached for this
/// message (derived from the AI call result, not a pre-check that would add
/// latency). When the user did not override, AI is primary if accessible.
pub fn select_interpreter(mode: InterpreterMode, ai_accessible: bool) -> InterpreterSelection {
    match mode {
        InterpreterMode::ForcedDeterministic => InterpreterSelection {
            mode,
            interpreter: SelectedInterpreter::Deterministic,
            reason: "explicit_fallback_override",
            override_used: true,
        },
        InterpreterMode::ForcedAi => {
            if ai_accessible {
                InterpreterSelection {
                    mode,
                    interpreter: SelectedInterpreter::AiNli,
                    reason: "explicit_nli_override",
                    override_used: true,
                }
            } else {
                InterpreterSelection {
                    mode,
                    interpreter: SelectedInterpreter::Deterministic,
                    reason: "nli_override_ai_unavailable",
                    override_used: true,
                }
            }
        }
        InterpreterMode::AiFirst => {
            if ai_accessible {
                InterpreterSelection {
                    mode: InterpreterMode::AiFirst,
                    interpreter: SelectedInterpreter::AiNli,
                    reason: "ai_first",
                    override_used: false,
                }
            } else {
                InterpreterSelection {
                    mode: InterpreterMode::AiFirst,
                    interpreter: SelectedInterpreter::Deterministic,
                    reason: "automatic_fallback_ai_unavailable",
                    override_used: false,
                }
            }
        }
    }
}

/// Convert a selected interpreter into the `ExecutionMode` stamped on the
/// `NormalizedCommand` so downstream audit and idempotency can distinguish the
/// path taken.
pub fn execution_mode_for(interpreter: SelectedInterpreter) -> ExecutionMode {
    match interpreter {
        SelectedInterpreter::AiNli => ExecutionMode::AiInterpreter,
        SelectedInterpreter::Deterministic => ExecutionMode::DirectRust,
    }
}

/// Log the interpreter selection for observability. Never logs message
/// contents or credentials.
pub fn log_selection(user_id: &str, selection: &InterpreterSelection, lang: Language) {
    info!(
        user_id = %user_id,
        language = %lang.code(),
        interpreter = ?selection.interpreter,
        reason = selection.reason,
        override_used = selection.override_used,
        mode = ?selection.mode,
        "interpreter selected"
    );
}

/// Validate that an AI response is usable as a basis for a command.
///
/// Returns `Ok(())` when the response carries a real, mappable intent.
/// Returns an `Err` describing why fallback should be triggered.
///
/// Legitimate conversational outcomes (clarification questions, "unsupported"
/// answers, general chat) are NOT errors here — they are valid AI responses
/// and must not trigger automatic fallback merely because they are not
/// mutations.
pub fn validate_ai_response(ai: &yakassist_ai::UnderstandResponse) -> AppResult<()> {
    let intent = ai.intent.trim();
    if intent.is_empty() || intent.eq_ignore_ascii_case("unknown") {
        return Err(yakassist_core::AppError::new(
            yakassist_core::ErrorCode::Internal,
            "AI returned no usable intent",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_keyword_alone() {
        let (mode, rest) = parse_override("/fallback").unwrap();
        assert_eq!(mode, InterpreterMode::ForcedDeterministic);
        assert!(rest.is_empty());
    }

    #[test]
    fn fallback_with_message() {
        let (mode, rest) = parse_override("/fallback show inventory").unwrap();
        assert_eq!(mode, InterpreterMode::ForcedDeterministic);
        assert_eq!(rest, "show inventory");
    }

    #[test]
    fn fallback_leading_whitespace() {
        let (mode, rest) = parse_override("   /fallback add 20 containers").unwrap();
        assert_eq!(mode, InterpreterMode::ForcedDeterministic);
        assert_eq!(rest, "add 20 containers");
    }

    #[test]
    fn nli_keyword() {
        let (mode, rest) = parse_override("/nli show inventory").unwrap();
        assert_eq!(mode, InterpreterMode::ForcedAi);
        assert_eq!(rest, "show inventory");
    }

    #[test]
    fn embedded_fallback_does_not_trigger() {
        assert!(parse_override("please use fallback now").is_none());
        assert!(parse_override("x/fallback show inventory").is_none());
        assert!(parse_override("/fallback-foo").is_none());
    }

    #[test]
    fn ai_first_uses_ai_when_available() {
        let sel = select_interpreter(InterpreterMode::AiFirst, true);
        assert_eq!(sel.interpreter, SelectedInterpreter::AiNli);
        assert_eq!(sel.reason, "ai_first");
        assert!(!sel.override_used);
    }

    #[test]
    fn ai_first_falls_back_when_ai_unavailable() {
        let sel = select_interpreter(InterpreterMode::AiFirst, false);
        assert_eq!(sel.interpreter, SelectedInterpreter::Deterministic);
        assert_eq!(sel.reason, "automatic_fallback_ai_unavailable");
        assert!(!sel.override_used);
    }

    #[test]
    fn forced_deterministic_never_uses_ai() {
        let sel = select_interpreter(InterpreterMode::ForcedDeterministic, true);
        assert_eq!(sel.interpreter, SelectedInterpreter::Deterministic);
        assert_eq!(sel.reason, "explicit_fallback_override");
        assert!(sel.override_used);
    }

    #[test]
    fn forced_ai_uses_ai_when_available() {
        let sel = select_interpreter(InterpreterMode::ForcedAi, true);
        assert_eq!(sel.interpreter, SelectedInterpreter::AiNli);
        assert_eq!(sel.reason, "explicit_nli_override");
        assert!(sel.override_used);
    }

    #[test]
    fn forced_ai_falls_back_when_ai_unavailable() {
        let sel = select_interpreter(InterpreterMode::ForcedAi, false);
        assert_eq!(sel.interpreter, SelectedInterpreter::Deterministic);
        assert_eq!(sel.reason, "nli_override_ai_unavailable");
        assert!(sel.override_used);
    }

    #[test]
    fn execution_mode_maps_correctly() {
        assert_eq!(
            execution_mode_for(SelectedInterpreter::AiNli),
            ExecutionMode::AiInterpreter
        );
        assert_eq!(
            execution_mode_for(SelectedInterpreter::Deterministic),
            ExecutionMode::DirectRust
        );
    }
}

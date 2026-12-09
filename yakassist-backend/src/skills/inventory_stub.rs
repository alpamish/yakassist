//! Stub for the Inventory Skill when the `ai_skills` feature is disabled.
//! Keeps the rest of the codebase compiling without the skill.

use yakassist_ai::UnderstandResponse;

/// Always disabled when `ai_skills` is off.
pub const INVENTORY_SKILL_ENABLED: bool = false;

/// The skill is unavailable; callers must fall back to the default NLI.
pub fn skill_available() -> bool {
    false
}

/// No-op interpretation. Returns the AI intent unchanged so the default rules
/// path handles the message exactly as before.
pub fn interpret_ai_response(
    _ai: &UnderstandResponse,
    _original_text: &str,
) -> Option<crate::command::NormalizedCommand> {
    None
}

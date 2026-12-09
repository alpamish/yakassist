//! Native Rust command parser (Direct Mode). Deterministic, no network, no AI.
//!
//! Uses the existing rule-based intent classifier, then normalizes into a
//! `NormalizedCommand` via the shared builder so AI and Direct paths converge.

use rust_decimal::Decimal;
use serde_json::Value;
use serde_json::json;
use yakassist_core::{AppError, AppResult, Domain, ExecutionMode, Language};

use crate::command::{NormalizedCommand, clean_item_name};
use crate::intent::{IntentParameters, UserIntent};
use crate::parsers::build_normalized_command;
use crate::session::AgentSession;

pub struct NativeRustParser;

impl NativeRustParser {
    pub fn new() -> Self {
        Self
    }

    pub fn parse(
        &self,
        text: &str,
        language: Language,
        session: &AgentSession,
    ) -> AppResult<NormalizedCommand> {
        let classified = crate::intent::classify(text, None, language);
        Ok(build_normalized_command(
            &classified,
            Some(session),
            ExecutionMode::DirectRust,
        ))
    }
}

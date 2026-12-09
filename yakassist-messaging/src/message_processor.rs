//! Message-processing pipeline abstraction.
//! The Telegram webhook handler delegates to this trait so that business logic
//! (memory, conversations, finance, ...) lives in the module crates and not
//! in the HTTP handler.

use serde::Serialize;
use yakassist_core::{AppError, AppResult, Language, RecordId};

/// Result of processing an inbound message.
///
/// There is exactly one reply text and one reply language per message. The
/// webhook sends at most one Telegram message; `should_send` is false for a
/// duplicate/in-progress delivery that must not produce another reply.
#[derive(Debug, Clone, Serialize)]
pub struct ProcessedMessage {
    pub conversation_id: RecordId,
    pub message_id: RecordId,
    /// The single reply to deliver.
    pub text: String,
    /// Language the reply is written in.
    pub language: Language,
    /// Optional inline keyboard JSON (Telegram reply_markup) for confirm/cancel/review buttons.
    pub reply_markup: Option<serde_json::Value>,
    /// False when this delivery is a duplicate and must not send anything.
    pub should_send: bool,
    /// True when the reply came from a previously stored completed message.
    pub duplicate: bool,
}

impl ProcessedMessage {
    pub fn reply(text: impl Into<String>, language: Language) -> Self {
        Self {
            conversation_id: RecordId::new(),
            message_id: RecordId::new(),
            text: text.into(),
            language,
            reply_markup: None,
            should_send: true,
            duplicate: false,
        }
    }

    pub fn reply_with_markup(
        text: impl Into<String>,
        language: Language,
        reply_markup: serde_json::Value,
    ) -> Self {
        Self {
            conversation_id: RecordId::new(),
            message_id: RecordId::new(),
            text: text.into(),
            language,
            reply_markup: Some(reply_markup),
            should_send: true,
            duplicate: false,
        }
    }

    /// A duplicate delivery that has already been answered: send nothing.
    pub fn silent(language: Language) -> Self {
        Self {
            conversation_id: RecordId::new(),
            message_id: RecordId::new(),
            text: String::new(),
            language,
            reply_markup: None,
            should_send: false,
            duplicate: true,
        }
    }

    /// A stored completed reply that has not been delivered yet.
    pub fn stored(
        text: impl Into<String>,
        language: Language,
        reply_markup: Option<serde_json::Value>,
    ) -> Self {
        Self {
            conversation_id: RecordId::new(),
            message_id: RecordId::new(),
            text: text.into(),
            language,
            reply_markup,
            should_send: true,
            duplicate: true,
        }
    }
}

/// Abstraction for handling an inbound text message from a messaging platform.
///
/// Implementations live in the backend crate (which depends on the module
/// crates) so that the messaging crate stays free of module dependencies.
pub trait MessageProcessor: Send + Sync {
    /// Persist an inbound text message and return what to acknowledge.
    async fn handle_inbound_text(
        &self,
        platform_user_id: i64,
        platform_chat_id: i64,
        platform_message_id: Option<i32>,
        text: &str,
        language: Option<Language>,
    ) -> AppResult<ProcessedMessage>;

    /// Mark a stored response as successfully delivered. Called by the webhook
    /// after Telegram accepted the message. Default is a no-op.
    async fn mark_delivered(
        &self,
        _platform_chat_id: i64,
        _platform_message_id: i32,
    ) -> AppResult<()> {
        Ok(())
    }

    /// Handle the /start command in Dari.
    async fn handle_start(&self, platform_user_id: i64) -> AppResult<String>;

    /// Handle the /help command in Dari.
    async fn handle_help(&self, platform_user_id: i64) -> AppResult<String>;
}

/// Boxed, object-safe-friendly alias for the processor.
pub type BoxedMessageProcessor = dyn MessageProcessor;

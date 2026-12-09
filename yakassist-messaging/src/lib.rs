//! Messaging platform abstraction for Yakhshi Assistant.
//! Provides the MessagingAdapter trait, Telegram adapter, and webhook types.

pub mod message_processor;
pub mod telegram;
pub mod webhook_types;

// Re-export for convenience
pub use message_processor::{BoxedMessageProcessor, MessageProcessor, ProcessedMessage};
pub use telegram::TelegramAdapter;
pub use webhook_types::{CallbackQuery, Chat, Message, Update, User};

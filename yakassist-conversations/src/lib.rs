//! Conversations module for Yakhshi Assistant.
//! Conversation archiving, forwarded messages, and attachments.

pub mod models;
pub mod service;

pub use models::*;
pub use service::ConversationService;

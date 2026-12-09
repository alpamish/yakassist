//! Data models for conversations and messages.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use yakassist_core::RecordId;

/// A conversation on a messaging platform.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Conversation {
    pub id: RecordId,
    pub user_id: String,
    pub platform: String,
    pub platform_chat_id: String,
    pub title: Option<String>,
}

/// A message within a conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Message {
    pub id: RecordId,
    pub conversation_id: RecordId,
    pub direction: String,
    pub message_type: String,
    pub original_text: Option<String>,
    pub language: Option<String>,
    pub sender_id: Option<String>,
    pub sender_name: Option<String>,
    pub is_forwarded: bool,
    pub comment: Option<String>,
}

/// An attachment on a message.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageAttachment {
    pub id: RecordId,
    pub message_id: RecordId,
    pub storage_key: String,
    pub original_filename: String,
    pub mime_type: Option<String>,
    pub file_size_bytes: Option<i64>,
    pub checksum_sha256: Option<String>,
}

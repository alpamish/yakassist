//! Data models for universal memory records.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use yakassist_core::{Language, RecordId};
/// A universal memory record — anything the user asks to remember.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryRecord {
    pub id: RecordId,
    pub user_id: String,
    pub category_id: Option<Uuid>,
    pub original_text: String,
    pub corrected_text: Option<String>,
    pub approved_text: Option<String>,
    pub language: Language,
    pub correction_status: String,
    pub source_type: String,
    pub source_platform: Option<String>,
    pub source_message_id: Option<String>,
    pub comment: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateMemoryRecord {
    pub user_id: String,
    pub category_id: Option<Uuid>,
    pub original_text: String,
    pub language: Language,
    pub comment: Option<String>,
    pub source_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryCategory {
    pub id: Uuid,
    pub name: String,
    pub name_dari: Option<String>,
    pub slug: String,
    pub parent_id: Option<Uuid>,
    pub is_custom: bool,
}

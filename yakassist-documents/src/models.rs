//! Data models for documents.

use serde::{Deserialize, Serialize};
use uuid::Uuid;
use yakassist_core::RecordId;

/// A document in the archive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: RecordId,
    pub user_id: String,
    pub title: Option<String>,
    pub original_filename: String,
    pub storage_key: String,
    pub mime_type: Option<String>,
    pub file_size_bytes: Option<i64>,
    pub checksum_sha256: Option<String>,
    pub category: Option<String>,
    pub status: String,
}

/// A comment on a document.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentComment {
    pub id: RecordId,
    pub document_id: RecordId,
    pub user_id: String,
    pub comment: String,
}

/// A link between a document and another record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentLink {
    pub id: RecordId,
    pub document_id: RecordId,
    pub linked_table: String,
    pub linked_record_id: Uuid,
    pub link_type: Option<String>,
}

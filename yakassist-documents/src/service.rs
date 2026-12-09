//! Service for document operations.

use crate::models::{Document, DocumentComment, DocumentLink};
use sqlx::{PgPool, Row, postgres::PgRow};
use tracing::info;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, RecordId};

/// Service for managing documents.
pub struct DocumentService {
    pub db: PgPool,
}

impl DocumentService {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    /// Create a new document record.
    pub async fn create(
        &self,
        user_id: &str,
        original_filename: &str,
        storage_key: &str,
        mime_type: Option<&str>,
        file_size_bytes: Option<i64>,
        checksum_sha256: Option<&str>,
        category: Option<&str>,
        title: Option<&str>,
    ) -> AppResult<Document> {
        info!(
            "Creating document: {} ({} bytes) for user {}",
            original_filename,
            file_size_bytes.unwrap_or(0),
            user_id
        );

        let row = sqlx::query(
            r#"
            INSERT INTO documents (user_id, title, original_filename, storage_key, mime_type,
                                   file_size_bytes, checksum_sha256, category, status)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'active')
            RETURNING id, user_id, title, original_filename, storage_key, mime_type,
                      file_size_bytes, checksum_sha256, category, status
            "#,
        )
        .bind(user_id)
        .bind(title)
        .bind(original_filename)
        .bind(storage_key)
        .bind(mime_type)
        .bind(file_size_bytes)
        .bind(checksum_sha256)
        .bind(category)
        .fetch_one(&self.db)
        .await?;

        self.row_to_document(&row)
    }

    /// Add a comment to a document.
    pub async fn add_comment(
        &self,
        document_id: RecordId,
        user_id: &str,
        comment: &str,
    ) -> AppResult<DocumentComment> {
        info!("Adding comment to document {}", document_id);

        let row = sqlx::query(
            r#"
            INSERT INTO document_comments (document_id, user_id, comment)
            VALUES ($1, $2, $3)
            RETURNING id, document_id, user_id, comment
            "#,
        )
        .bind(document_id.as_uuid())
        .bind(user_id)
        .bind(comment)
        .fetch_one(&self.db)
        .await?;

        self.row_to_document_comment(&row)
    }

    /// Link a document to another record (e.g., transaction, memory record).
    pub async fn link(
        &self,
        document_id: RecordId,
        linked_table: &str,
        linked_record_id: Uuid,
        link_type: Option<&str>,
    ) -> AppResult<DocumentLink> {
        info!(
            "Linking document {} to {}/{}",
            document_id, linked_table, linked_record_id
        );

        let row = sqlx::query(
            r#"
            INSERT INTO document_links (document_id, linked_table, linked_record_id, link_type)
            VALUES ($1, $2, $3, $4)
            RETURNING id, document_id, linked_table, linked_record_id, link_type
            "#,
        )
        .bind(document_id.as_uuid())
        .bind(linked_table)
        .bind(linked_record_id)
        .bind(link_type)
        .fetch_one(&self.db)
        .await?;

        self.row_to_document_link(&row)
    }

    fn row_to_document(&self, row: &PgRow) -> AppResult<Document> {
        Ok(Document {
            id: RecordId::from_uuid(row.try_get("id")?),
            user_id: row.try_get("user_id")?,
            title: row.try_get("title")?,
            original_filename: row.try_get("original_filename")?,
            storage_key: row.try_get("storage_key")?,
            mime_type: row.try_get("mime_type")?,
            file_size_bytes: row.try_get("file_size_bytes")?,
            checksum_sha256: row.try_get("checksum_sha256")?,
            category: row.try_get("category")?,
            status: row.try_get("status")?,
        })
    }

    fn row_to_document_comment(&self, row: &PgRow) -> AppResult<DocumentComment> {
        Ok(DocumentComment {
            id: RecordId::from_uuid(row.try_get("id")?),
            document_id: RecordId::from_uuid(row.try_get("document_id")?),
            user_id: row.try_get("user_id")?,
            comment: row.try_get("comment")?,
        })
    }

    fn row_to_document_link(&self, row: &PgRow) -> AppResult<DocumentLink> {
        Ok(DocumentLink {
            id: RecordId::from_uuid(row.try_get("id")?),
            document_id: RecordId::from_uuid(row.try_get("document_id")?),
            linked_table: row.try_get("linked_table")?,
            linked_record_id: row.try_get("linked_record_id")?,
            link_type: row.try_get("link_type")?,
        })
    }
}

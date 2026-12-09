//! Service for universal memory operations.

use crate::models::{CreateMemoryRecord, MemoryRecord};
use sqlx::{PgPool, Row, postgres::PgRow};
use std::str::FromStr;
use tracing::info;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, ErrorCode, Language, RecordId};

/// Service for managing memory records.
#[derive(Clone)]
pub struct MemoryService {
    pub db: PgPool,
}

impl MemoryService {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    /// Create a new memory record (Quick Record).
    pub async fn create(&self, input: CreateMemoryRecord) -> AppResult<MemoryRecord> {
        info!(
            "Creating memory record for user {} with {} chars of text",
            input.user_id,
            input.original_text.len()
        );

        let row = sqlx::query(
            r#"
            INSERT INTO memory_records (user_id, category_id, original_text, language, comment, source_type, status)
            VALUES ($1, $2, $3, $4, $5, $6, 'active')
            RETURNING id, user_id, category_id, original_text, corrected_text, approved_text,
                      language, correction_status, source_type, source_platform, source_message_id,
                      comment, status
            "#,
        )
        .bind(&input.user_id)
        .bind(input.category_id)
        .bind(&input.original_text)
        .bind(input.language.to_string())
        .bind(&input.comment)
        .bind(&input.source_type)
        .fetch_one(&self.db)
        .await?;

        self.row_to_memory_record(&row)
    }

    fn row_to_memory_record(&self, row: &PgRow) -> AppResult<MemoryRecord> {
        let language_str: String = row.try_get("language")?;
        Ok(MemoryRecord {
            id: RecordId::from_uuid(row.try_get("id")?),
            user_id: row.try_get("user_id")?,
            category_id: row.try_get::<Option<Uuid>, _>("category_id")?,
            original_text: row.try_get("original_text")?,
            corrected_text: row.try_get("corrected_text")?,
            approved_text: row.try_get("approved_text")?,
            language: Language::from_str(&language_str).unwrap_or(Language::Dari),
            correction_status: row.try_get("correction_status")?,
            source_type: row.try_get("source_type")?,
            source_platform: row.try_get("source_platform")?,
            source_message_id: row.try_get("source_message_id")?,
            comment: row.try_get("comment")?,
            status: row.try_get("status")?,
        })
    }

    /// Search memory records by a text query (full-text search over original + corrected text).
    pub async fn search(
        &self,
        user_id: &str,
        query: &str,
        limit: Option<i64>,
    ) -> AppResult<Vec<MemoryRecord>> {
        let limit = limit.unwrap_or(10);
        let rows = sqlx::query(
            r#"
            SELECT id, user_id, category_id, original_text, corrected_text, approved_text,
                   language, correction_status, source_type, source_platform, source_message_id,
                   comment, status
            FROM memory_records
            WHERE user_id = $1
              AND status = 'active'
              AND to_tsvector('simple', original_text || ' ' || coalesce(corrected_text, ''))
                  @@ plainto_tsquery('simple', $2)
            ORDER BY created_at DESC
            LIMIT $3
            "#,
        )
        .bind(user_id)
        .bind(query)
        .bind(limit)
        .fetch_all(&self.db)
        .await?;

        rows.iter()
            .map(|row| self.row_to_memory_record(row))
            .collect()
    }

    /// Retrieve a single memory record by ID for the given user.
    pub async fn get(&self, user_id: &str, record_id: RecordId) -> AppResult<MemoryRecord> {
        let row = sqlx::query(
            r#"
            SELECT id, user_id, category_id, original_text, corrected_text, approved_text,
                   language, correction_status, source_type, source_platform, source_message_id,
                   comment, status
            FROM memory_records
            WHERE user_id = $1 AND id = $2
            "#,
        )
        .bind(user_id)
        .bind(record_id.as_uuid())
        .fetch_one(&self.db)
        .await?;

        self.row_to_memory_record(&row)
    }

    /// Update a memory record's text and/or category.
    pub async fn update(
        &self,
        user_id: &str,
        record_id: RecordId,
        original_text: Option<&str>,
        category_id: Option<Uuid>,
    ) -> AppResult<MemoryRecord> {
        // Use COALESCE so only provided fields change; unprovided fields keep their current value.
        let row = sqlx::query(
            r#"
            UPDATE memory_records
            SET original_text = COALESCE($3::text, original_text),
                category_id = COALESCE($4, category_id),
                updated_at = NOW()
            WHERE id = $1 AND user_id = $2
            RETURNING id, user_id, category_id, original_text, corrected_text, approved_text,
                      language, correction_status, source_type, source_platform, source_message_id,
                      comment, status
            "#,
        )
        .bind(record_id.as_uuid())
        .bind(user_id.to_string())
        .bind(original_text)
        .bind(category_id)
        .fetch_one(&self.db)
        .await?;

        self.row_to_memory_record(&row)
    }

    /// Archive (soft-delete) a memory record for the given user.
    pub async fn archive(&self, user_id: &str, record_id: RecordId) -> AppResult<MemoryRecord> {
        let row = sqlx::query(
            r#"
            UPDATE memory_records
            SET status = 'archived', updated_at = NOW()
            WHERE user_id = $1 AND id = $2 AND status = 'active'
            RETURNING id, user_id, category_id, original_text, corrected_text, approved_text,
                      language, correction_status, source_type, source_platform, source_message_id,
                      comment, status
            "#,
        )
        .bind(user_id)
        .bind(record_id.as_uuid())
        .fetch_one(&self.db)
        .await?;

        self.row_to_memory_record(&row)
    }
}

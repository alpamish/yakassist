//! Service for conversation operations.

use crate::models::{Conversation, Message};
use sqlx::{PgPool, Row, postgres::PgRow};
use std::str::FromStr;
use tracing::info;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, Language, RecordId};

/// Service for managing conversations and messages.
#[derive(Clone)]
pub struct ConversationService {
    pub db: PgPool,
}

impl ConversationService {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    /// Find or create a conversation for a platform chat.
    pub async fn find_or_create(
        &self,
        user_id: &str,
        platform: &str,
        platform_chat_id: &str,
    ) -> AppResult<Conversation> {
        info!(
            "Finding or creating conversation: platform={} chat={}",
            platform, platform_chat_id
        );

        let row = sqlx::query(
            r#"
            INSERT INTO conversations (user_id, platform, platform_chat_id, title)
            VALUES ($1, $2, $3, NULL)
            ON CONFLICT (platform, platform_chat_id) DO UPDATE
            SET user_id = EXCLUDED.user_id
            RETURNING id, user_id, platform, platform_chat_id, title
            "#,
        )
        .bind(user_id)
        .bind(platform)
        .bind(platform_chat_id)
        .fetch_one(&self.db)
        .await?;

        self.row_to_conversation(&row)
    }

    /// Store a message in a conversation.
    pub async fn create_message(
        &self,
        conversation_id: RecordId,
        message: Message,
    ) -> AppResult<Message> {
        info!("Creating message in conversation {}", conversation_id);

        let row = sqlx::query(
            r#"
            INSERT INTO messages (conversation_id, direction, message_type, original_text,
                                  language, sender_id, sender_name, is_forwarded, comment)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
            RETURNING id, conversation_id, direction, message_type, original_text, language,
                      sender_id, sender_name, is_forwarded, comment
            "#,
        )
        .bind(conversation_id.as_uuid())
        .bind(&message.direction)
        .bind(&message.message_type)
        .bind(&message.original_text)
        .bind(message.language.as_deref().map(|s| s.to_string()))
        .bind(&message.sender_id)
        .bind(&message.sender_name)
        .bind(message.is_forwarded)
        .bind(&message.comment)
        .fetch_one(&self.db)
        .await?;

        self.row_to_message(&row)
    }

    fn row_to_conversation(&self, row: &PgRow) -> AppResult<Conversation> {
        Ok(Conversation {
            id: RecordId::from_uuid(row.try_get("id")?),
            user_id: row.try_get("user_id")?,
            platform: row.try_get("platform")?,
            platform_chat_id: row.try_get("platform_chat_id")?,
            title: row.try_get("title")?,
        })
    }

    fn row_to_message(&self, row: &PgRow) -> AppResult<Message> {
        let language: Option<String> = row.try_get("language")?;
        Ok(Message {
            id: RecordId::from_uuid(row.try_get("id")?),
            conversation_id: RecordId::from_uuid(row.try_get("conversation_id")?),
            direction: row.try_get("direction")?,
            message_type: row.try_get("message_type")?,
            original_text: row.try_get("original_text")?,
            language,
            sender_id: row.try_get("sender_id")?,
            sender_name: row.try_get("sender_name")?,
            is_forwarded: row.try_get("is_forwarded")?,
            comment: row.try_get("comment")?,
        })
    }
}

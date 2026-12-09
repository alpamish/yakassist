//! Per-user language preference.
//!
//! The current message normally decides the reply language; this store is only
//! used for explicit switches ("talk in English") and for messages with no
//! script signal at all (digits/emoji).

use sqlx::PgPool;
use yakassist_core::{AppError, AppResult, Language};

#[derive(Clone)]
pub struct PreferenceStore {
    db: PgPool,
}

impl PreferenceStore {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    pub async fn get(&self, platform: &str, user_id: &str) -> AppResult<Option<Language>> {
        let row: Option<(String,)> = sqlx::query_as(
            "SELECT preferred_language FROM user_preferences WHERE platform = $1 AND platform_user_id = $2",
        )
        .bind(platform)
        .bind(user_id)
        .fetch_optional(&self.db)
        .await
        .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("preference read: {e}")))?;

        Ok(row.and_then(|(code,)| Language::from_code(&code)))
    }

    pub async fn set(&self, platform: &str, user_id: &str, language: Language) -> AppResult<()> {
        sqlx::query(
            r#"
            INSERT INTO user_preferences (platform, platform_user_id, preferred_language, updated_at)
            VALUES ($1, $2, $3, NOW())
            ON CONFLICT (platform, platform_user_id) DO UPDATE
            SET preferred_language = EXCLUDED.preferred_language, updated_at = NOW()
            "#,
        )
        .bind(platform)
        .bind(user_id)
        .bind(language.code())
        .execute(&self.db)
        .await
        .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("preference write: {e}")))?;
        Ok(())
    }
}

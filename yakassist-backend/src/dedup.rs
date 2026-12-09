//! Durable per-message processing state.
//!
//! Telegram retries webhook deliveries when it does not get a timely 200, and
//! the same update can also arrive from more than one worker. Every inbound
//! message is claimed once in `processed_messages` with a unique key of
//! `(platform, chat, message)`. A duplicate claim never re-runs the pipeline,
//! never re-writes the ledger, and never sends a second reply.
//!
//! States: `received` -> `processing` -> `completed` | `failed`.
//! A `completed` response is stored so a crash between generating and sending
//! can be recovered without re-running the business logic.

use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;
use yakassist_core::{AppError, AppResult};

/// Result of trying to claim an inbound message.
#[derive(Debug, Clone)]
pub enum Claim {
    /// This process owns the message and must run the pipeline.
    Claimed(Uuid),
    /// Another worker is currently processing it. Do not send anything.
    InProgress,
    /// Already processed. `delivered` tells the caller whether a reply still
    /// needs to be delivered.
    AlreadyCompleted {
        text: String,
        reply_markup: Option<serde_json::Value>,
        delivered: bool,
    },
}

#[derive(Clone)]
pub struct MessageLedger {
    db: PgPool,
}

impl MessageLedger {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    /// Insert-or-claim. Safe under concurrent duplicate deliveries.
    pub async fn claim(
        &self,
        platform: &str,
        chat_id: &str,
        message_id: &str,
        user_id: &str,
    ) -> AppResult<Claim> {
        let inserted: Option<(Uuid,)> = sqlx::query_as(
            r#"
            INSERT INTO processed_messages
                (platform, platform_chat_id, platform_message_id, platform_user_id,
                 status, attempts, started_at, received_at, updated_at)
            VALUES ($1, $2, $3, $4, 'processing', 1, NOW(), NOW(), NOW())
            ON CONFLICT (platform, platform_chat_id, platform_message_id) DO NOTHING
            RETURNING id
            "#,
        )
        .bind(platform)
        .bind(chat_id)
        .bind(message_id)
        .bind(user_id)
        .fetch_optional(&self.db)
        .await?;

        if let Some((id,)) = inserted {
            return Ok(Claim::Claimed(id));
        }

        let row = sqlx::query(
            r#"
            SELECT id, status, response_text, response_markup, delivered_at, started_at
            FROM processed_messages
            WHERE platform = $1 AND platform_chat_id = $2 AND platform_message_id = $3
            "#,
        )
        .bind(platform)
        .bind(chat_id)
        .bind(message_id)
        .fetch_one(&self.db)
        .await?;

        let id: Uuid = row.try_get("id")?;
        let status: String = row.try_get("status")?;

        match status.as_str() {
            "completed" => {
                let text: Option<String> = row.try_get("response_text").ok();
                let markup: Option<String> = row.try_get("response_markup").ok();
                let delivered_at: Option<DateTime<Utc>> = row.try_get("delivered_at").ok();
                Ok(Claim::AlreadyCompleted {
                    text: text.unwrap_or_default(),
                    reply_markup: markup.and_then(|m| serde_json::from_str(&m).ok()),
                    delivered: delivered_at.is_some(),
                })
            }
            "processing" => {
                let started_at: Option<DateTime<Utc>> = row.try_get("started_at").ok();
                let stale = started_at
                    .map(|t| t < Utc::now() - Duration::minutes(5))
                    .unwrap_or(true);
                if !stale {
                    return Ok(Claim::InProgress);
                }
                let reclaimed: Option<(Uuid,)> = sqlx::query_as(
                    r#"
                    UPDATE processed_messages
                    SET status = 'processing', attempts = attempts + 1,
                        started_at = NOW(), updated_at = NOW(),
                        error_code = NULL, error_message = NULL
                    WHERE id = $1 AND status = 'processing'
                      AND started_at < NOW() - INTERVAL '5 minutes'
                    RETURNING id
                    "#,
                )
                .bind(id)
                .fetch_optional(&self.db)
                .await?;
                match reclaimed {
                    Some((id,)) => Ok(Claim::Claimed(id)),
                    None => Ok(Claim::InProgress),
                }
            }
            "failed" | "received" => {
                let reclaimed: Option<(Uuid,)> = sqlx::query_as(
                    r#"
                    UPDATE processed_messages
                    SET status = 'processing', attempts = attempts + 1,
                        started_at = NOW(), updated_at = NOW(),
                        error_code = NULL, error_message = NULL
                    WHERE id = $1 AND status IN ('failed', 'received')
                    RETURNING id
                    "#,
                )
                .bind(id)
                .fetch_optional(&self.db)
                .await?;
                match reclaimed {
                    Some((id,)) => Ok(Claim::Claimed(id)),
                    None => Ok(Claim::InProgress),
                }
            }
            _ => Ok(Claim::InProgress),
        }
    }

    /// Record the generated response. Does not imply delivery.
    pub async fn complete(
        &self,
        id: Uuid,
        text: &str,
        reply_markup: Option<&serde_json::Value>,
    ) -> AppResult<()> {
        let markup = reply_markup.map(|m| m.to_string());
        sqlx::query(
            r#"
            UPDATE processed_messages
            SET status = 'completed', response_text = $2, response_markup = $3,
                completed_at = NOW(), updated_at = NOW()
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(text)
        .bind(markup)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Record a processing failure so a later retry is allowed.
    pub async fn fail(&self, id: Uuid, code: &str, message: &str) -> AppResult<()> {
        sqlx::query(
            r#"
            UPDATE processed_messages
            SET status = 'failed', error_code = $2, error_message = $3,
                completed_at = NOW(), updated_at = NOW()
            WHERE id = $1
            "#,
        )
        .bind(id)
        .bind(code)
        .bind(message)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Mark the stored reply as successfully delivered to Telegram.
    pub async fn mark_delivered(
        &self,
        platform: &str,
        chat_id: &str,
        message_id: &str,
    ) -> AppResult<()> {
        sqlx::query(
            r#"
            UPDATE processed_messages
            SET delivered_at = NOW(), updated_at = NOW()
            WHERE platform = $1 AND platform_chat_id = $2 AND platform_message_id = $3
            "#,
        )
        .bind(platform)
        .bind(chat_id)
        .bind(message_id)
        .execute(&self.db)
        .await?;
        Ok(())
    }
}

/// Create the runtime tables/indexes if a deployment has not applied the
/// migration yet. Idempotent, so it is safe on every startup. A transaction
/// advisory lock serializes concurrent callers (multiple workers/tests), which
/// `CREATE TABLE IF NOT EXISTS` alone does not guarantee.
pub async fn ensure_schema(db: &PgPool) -> AppResult<()> {
    let mut tx = db
        .begin()
        .await
        .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("schema: {e}")))?;

    sqlx::query("SELECT pg_advisory_xact_lock(727001)")
        .execute(&mut *tx)
        .await
        .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("schema: {e}")))?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS processed_messages (
            id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
            platform VARCHAR(32) NOT NULL,
            platform_chat_id VARCHAR(128) NOT NULL,
            platform_message_id VARCHAR(128) NOT NULL,
            platform_user_id VARCHAR(128) NOT NULL,
            status VARCHAR(32) NOT NULL DEFAULT 'received',
            response_text TEXT,
            response_markup TEXT,
            error_code VARCHAR(64),
            error_message TEXT,
            attempts INTEGER NOT NULL DEFAULT 1,
            received_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            started_at TIMESTAMPTZ,
            completed_at TIMESTAMPTZ,
            delivered_at TIMESTAMPTZ,
            updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            UNIQUE (platform, platform_chat_id, platform_message_id)
        )
        "#,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("schema: {e}")))?;

    sqlx::query(
        r#"
        CREATE TABLE IF NOT EXISTS user_preferences (
            platform VARCHAR(32) NOT NULL,
            platform_user_id VARCHAR(128) NOT NULL,
            preferred_language VARCHAR(8) NOT NULL DEFAULT 'fa-AF',
            updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
            PRIMARY KEY (platform, platform_user_id)
        )
        "#,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("schema: {e}")))?;

    sqlx::query(
        r#"
        CREATE INDEX IF NOT EXISTS idx_transactions_user_type_status_date
        ON transactions(user_id, transaction_type, status, transaction_date DESC)
        "#,
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("schema: {e}")))?;

    tx.commit()
        .await
        .map_err(|e| AppError::new(yakassist_core::ErrorCode::Internal, format!("schema: {e}")))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claim_variants_are_distinct() {
        // Pure enum sanity: delivery state must be explicit.
        let completed = Claim::AlreadyCompleted {
            text: "hi".into(),
            reply_markup: None,
            delivered: true,
        };
        match completed {
            Claim::AlreadyCompleted { delivered, .. } => assert!(delivered),
            _ => panic!("wrong variant"),
        }
    }
}

#[cfg(test)]
mod db_tests {
    use super::*;

    fn test_url() -> Option<String> {
        std::env::var("TEST_DATABASE_URL").ok()
    }

    async fn cleanup(pool: &PgPool, chat: &str) {
        sqlx::query("DELETE FROM processed_messages WHERE platform_chat_id = $1")
            .bind(chat)
            .execute(pool)
            .await
            .expect("cleanup processed_messages");
    }

    #[tokio::test]
    async fn duplicate_delivery_is_claimed_once_and_not_resent() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        ensure_schema(&pool).await.expect("ensure schema");
        let ledger = MessageLedger::new(pool.clone());
        let chat = format!("itest-chat-{}", Uuid::new_v4());
        let user = "itest-user";

        // Two concurrent deliveries of the same Telegram update.
        let (first, second) = tokio::join!(
            ledger.claim("telegram", &chat, "42", user),
            ledger.claim("telegram", &chat, "42", user)
        );
        let first = first.expect("first claim");
        let second = second.expect("second claim");
        let (id, other) = match (first, second) {
            (Claim::Claimed(id), other) => (id, other),
            (other, Claim::Claimed(id)) => (id, other),
            _ => panic!("no delivery claimed the message"),
        };
        assert!(
            matches!(other, Claim::InProgress | Claim::AlreadyCompleted { .. }),
            "the duplicate must not process the message"
        );

        ledger
            .complete(id, "reply text", None)
            .await
            .expect("complete");

        // Redelivery after completion but before delivery: return stored text once.
        let stored = ledger
            .claim("telegram", &chat, "42", user)
            .await
            .expect("claim completed");
        match stored {
            Claim::AlreadyCompleted {
                text, delivered, ..
            } => {
                assert_eq!(text, "reply text");
                assert!(!delivered);
            }
            other => panic!("expected AlreadyCompleted, got {other:?}"),
        }

        ledger
            .mark_delivered("telegram", &chat, "42")
            .await
            .expect("mark delivered");

        // Redelivery after delivery: silent, never a second reply.
        let delivered = ledger
            .claim("telegram", &chat, "42", user)
            .await
            .expect("claim delivered");
        match delivered {
            Claim::AlreadyCompleted { delivered, .. } => assert!(delivered),
            other => panic!("expected AlreadyCompleted, got {other:?}"),
        }

        cleanup(&pool, &chat).await;
    }

    #[tokio::test]
    async fn failed_processing_can_be_retried_without_double_mutation() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        ensure_schema(&pool).await.expect("ensure schema");
        let ledger = MessageLedger::new(pool.clone());
        let chat = format!("itest-chat-{}", Uuid::new_v4());

        let id = match ledger
            .claim("telegram", &chat, "7", "itest-user")
            .await
            .expect("initial claim")
        {
            Claim::Claimed(id) => id,
            other => panic!("expected claim, got {other:?}"),
        };
        ledger.fail(id, "Internal", "boom").await.expect("fail");

        match ledger
            .claim("telegram", &chat, "7", "itest-user")
            .await
            .expect("retry claim")
        {
            Claim::Claimed(retry_id) => assert_eq!(retry_id, id),
            other => panic!("a failed message must be retryable, got {other:?}"),
        }

        let attempts: (i32,) =
            sqlx::query_as("SELECT attempts FROM processed_messages WHERE platform_chat_id = $1")
                .bind(&chat)
                .fetch_one(&pool)
                .await
                .expect("read attempts");
        assert_eq!(attempts.0, 2);

        cleanup(&pool, &chat).await;
    }
}

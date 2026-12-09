//! Session manager for the session-bound AI agent.
//!
//! One persistent `AgentSession` per (channel, chat). Identity is derived
//! server-side from the authenticated channel binding; the AI is never trusted
//! for user/company identity.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Row, postgres::PgRow};
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, Channel, Language, RecordId, SessionStatus};

/// Recent conversation turn stored in session context.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextTurn {
    pub user_text: String,
    pub assistant_text: String,
    pub language: Language,
}

/// One item awaiting a price in a durable pending price prompt.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPriceItemState {
    pub item_id: String,
    pub name: String,
    pub need_cost: bool,
    pub need_sale: bool,
}

/// Durable, chat-scoped pending price prompt. Stored inside the session
/// context JSONB (no schema migration) so it survives a restart and is scoped
/// to one (channel, chat) session rather than the user's whole account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingPriceState {
    pub items: Vec<PendingPriceItemState>,
    pub total: usize,
    pub language: Language,
    /// Unix seconds when the prompt was created.
    pub started_at: i64,
    /// Unix seconds after which the prompt is stale and must be cleared.
    pub expires_at: i64,
}

/// Durable, chat-scoped pending archive suggestion. Created when a permanent
/// delete is refused because the item has movement history, so a follow-up
/// such as "ok archive it" can resolve against the correct item later.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingArchiveState {
    pub item_id: String,
    pub item_name: String,
    pub language: Language,
    /// Unix seconds after which the suggestion is stale and must be cleared.
    pub expires_at: i64,
}

/// Session-scoped context (recent turns + pending references).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SessionContext {
    #[serde(default)]
    pub turns: Vec<ContextTurn>,
    #[serde(default)]
    pub last_item_name: Option<String>,
    #[serde(default)]
    pub last_unit: Option<String>,
    #[serde(default)]
    pub last_quantity: Option<String>,
    #[serde(default)]
    pub language_preference: Option<Language>,
    /// An open, durable price prompt for this chat. `None` means no prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_price: Option<PendingPriceState>,
    /// A pending archive suggestion awaiting confirmation, scoped to this chat.
    /// Populated when a permanent delete is refused due to movement history so
    /// a follow-up such as "ok archive it" can resolve against the right item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_archive_suggestion: Option<PendingArchiveState>,
    /// The chat's selected domain focus (Skill Router). `None` means General.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_focus: Option<crate::router::DomainFocus>,
    /// The chat's persistent interpreter mode: `"nli"` or `"fallback"`.
    /// `None` means the default AI-first behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interpreter_mode: Option<String>,
}

impl SessionContext {
    pub fn add_turn(&mut self, user_text: String, assistant_text: String, language: Language) {
        self.turns.push(ContextTurn {
            user_text,
            assistant_text,
            language,
        });
        if self.turns.len() > 6 {
            self.turns.drain(0..self.turns.len() - 6);
        }
    }

    pub fn recent_text(&self) -> String {
        self.turns
            .iter()
            .rev()
            .take(3)
            .map(|t| format!("User: {} Assistant: {}", t.user_text, t.assistant_text))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Persistent agent session.
#[derive(Debug, Clone)]
pub struct AgentSession {
    pub id: RecordId,
    pub channel: Channel,
    pub channel_chat_id: String,
    pub authenticated_user_id: String,
    pub company_id: Option<RecordId>,
    pub agent_profile: String,
    pub language: Option<Language>,
    pub status: SessionStatus,
    pub context: SessionContext,
    pub pending_command_id: Option<RecordId>,
    pub created_at: DateTime<Utc>,
    pub last_activity_at: DateTime<Utc>,
}

/// Service for resolving and persisting agent sessions.
#[derive(Clone)]
pub struct SessionService {
    pub db: PgPool,
}

impl SessionService {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    /// Resolve or create a session for a (channel, chat). Identity is the
    /// authenticated platform user id (server-derived).
    pub async fn resolve(
        &self,
        channel: Channel,
        chat_id: &str,
        authenticated_user_id: &str,
        language: Option<Language>,
    ) -> AppResult<AgentSession> {
        let row = sqlx::query(
            r#"
            INSERT INTO agent_sessions
                (channel, channel_chat_id, authenticated_user_id, language, status)
            VALUES ($1, $2, $3, $4, 'active')
            ON CONFLICT (channel, channel_chat_id) DO UPDATE
            SET authenticated_user_id = EXCLUDED.authenticated_user_id,
                last_activity_at = NOW(),
                language = COALESCE(EXCLUDED.language, agent_sessions.language)
            RETURNING id, channel, channel_chat_id, authenticated_user_id, company_id,
                      agent_profile, language, status, context, pending_command_id,
                      created_at, last_activity_at
            "#,
        )
        .bind(channel.to_string())
        .bind(chat_id)
        .bind(authenticated_user_id)
        .bind(language.map(|l| l.code().to_string()))
        .fetch_one(&self.db)
        .await?;

        row_to_session(&row)
    }

    pub async fn get(&self, session_id: RecordId) -> AppResult<Option<AgentSession>> {
        let row = sqlx::query(
            r#"
            SELECT id, channel, channel_chat_id, authenticated_user_id, company_id,
                   agent_profile, language, status, context, pending_command_id,
                   created_at, last_activity_at
            FROM agent_sessions WHERE id = $1
            "#,
        )
        .bind(session_id.as_uuid())
        .fetch_optional(&self.db)
        .await?;
        match row {
            Some(r) => Ok(Some(row_to_session(&r)?)),
            None => Ok(None),
        }
    }

    pub async fn update_context(
        &self,
        session_id: RecordId,
        context: &SessionContext,
    ) -> AppResult<()> {
        let json = serde_json::to_value(context).map_err(|e| {
            AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("session ctx serialize: {e}"),
            )
        })?;
        sqlx::query(
            "UPDATE agent_sessions SET context = $2, last_activity_at = NOW() WHERE id = $1",
        )
        .bind(session_id.as_uuid())
        .bind(json)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    pub async fn set_language(&self, session_id: RecordId, language: Language) -> AppResult<()> {
        sqlx::query(
            "UPDATE agent_sessions SET language = $2, last_activity_at = NOW() WHERE id = $1",
        )
        .bind(session_id.as_uuid())
        .bind(language.code())
        .execute(&self.db)
        .await?;
        Ok(())
    }

    pub async fn set_pending_command(
        &self,
        session_id: RecordId,
        pending_command_id: Option<RecordId>,
    ) -> AppResult<()> {
        sqlx::query(
            "UPDATE agent_sessions SET pending_command_id = $2, last_activity_at = NOW() WHERE id = $1",
        )
        .bind(session_id.as_uuid())
        .bind(pending_command_id.map(|r| r.as_uuid()))
        .execute(&self.db)
        .await?;
        Ok(())
    }

    pub async fn set_status(&self, session_id: RecordId, status: SessionStatus) -> AppResult<()> {
        sqlx::query(
            "UPDATE agent_sessions SET status = $2, last_activity_at = NOW() WHERE id = $1",
        )
        .bind(session_id.as_uuid())
        .bind(status.to_string())
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Atomically set (or clear) the durable pending price prompt inside the
    /// session context JSONB. Uses `jsonb_set`/`-` so it never clobbers the
    /// recent-turn history written by the normal pipeline. `None` removes the
    /// key entirely.
    pub async fn set_pending_price(
        &self,
        session_id: RecordId,
        state: Option<&PendingPriceState>,
    ) -> AppResult<()> {
        match state {
            Some(state) => {
                let json = serde_json::to_value(state).map_err(|e| {
                    AppError::new(
                        yakassist_core::ErrorCode::Internal,
                        format!("pending price serialize: {e}"),
                    )
                })?;
                sqlx::query(
                    "UPDATE agent_sessions \
                     SET context = jsonb_set(context, '{pending_price}', $2::jsonb, true), \
                         last_activity_at = NOW() \
                     WHERE id = $1",
                )
                .bind(session_id.as_uuid())
                .bind(json)
                .execute(&self.db)
                .await?;
            }
            None => {
                sqlx::query(
                    "UPDATE agent_sessions \
                     SET context = context - 'pending_price', \
                         last_activity_at = NOW() \
                     WHERE id = $1",
                )
                .bind(session_id.as_uuid())
                .execute(&self.db)
                .await?;
            }
        }
        Ok(())
    }

    /// Set or clear the pending archive suggestion for this chat session.
    pub async fn set_pending_archive_suggestion(
        &self,
        session_id: RecordId,
        state: Option<&PendingArchiveState>,
    ) -> AppResult<()> {
        let val = state
            .map(|s| serde_json::to_value(s))
            .transpose()
            .map_err(|e| {
                AppError::new(
                    yakassist_core::ErrorCode::Internal,
                    format!("pending archive serialize: {e}"),
                )
            })?;
        self.write_context_key(session_id, "pending_archive_suggestion", val)
            .await
    }

    /// Atomically set or clear a single context key. `key` is always an
    /// internal constant (never user input).
    async fn write_context_key(
        &self,
        session_id: RecordId,
        key: &str,
        value: Option<serde_json::Value>,
    ) -> AppResult<()> {
        match value {
            Some(v) => {
                let sql = format!(
                    "UPDATE agent_sessions \
                     SET context = jsonb_set(context, '{{{key}}}', $2::jsonb, true), \
                         last_activity_at = NOW() \
                     WHERE id = $1"
                );
                sqlx::query(&sql)
                    .bind(session_id.as_uuid())
                    .bind(v)
                    .execute(&self.db)
                    .await?;
            }
            None => {
                let sql = format!(
                    "UPDATE agent_sessions \
                     SET context = context - '{key}', \
                         last_activity_at = NOW() \
                     WHERE id = $1"
                );
                sqlx::query(&sql)
                    .bind(session_id.as_uuid())
                    .execute(&self.db)
                    .await?;
            }
        }
        Ok(())
    }

    /// Set (or clear with `None`) the chat's domain focus.
    pub async fn set_domain_focus(
        &self,
        session_id: RecordId,
        focus: Option<crate::router::DomainFocus>,
    ) -> AppResult<()> {
        let value = match focus {
            Some(f) => Some(serde_json::to_value(f).map_err(|e| {
                AppError::new(
                    yakassist_core::ErrorCode::Internal,
                    format!("domain focus serialize: {e}"),
                )
            })?),
            None => None,
        };
        self.write_context_key(session_id, "domain_focus", value)
            .await
    }

    /// Set (or clear with `None`) the chat's persistent interpreter mode.
    pub async fn set_interpreter_mode(
        &self,
        session_id: RecordId,
        mode: Option<&str>,
    ) -> AppResult<()> {
        let value = mode.map(|m| serde_json::Value::String(m.to_string()));
        self.write_context_key(session_id, "interpreter_mode", value)
            .await
    }

    /// Reload just the session context (used before mutating it so pending
    /// fields written mid-turn are preserved).
    pub async fn load_context(&self, session_id: RecordId) -> AppResult<SessionContext> {
        let row = sqlx::query("SELECT context FROM agent_sessions WHERE id = $1")
            .bind(session_id.as_uuid())
            .fetch_optional(&self.db)
            .await?;
        match row {
            Some(r) => {
                let val: Value = r
                    .try_get("context")
                    .unwrap_or(Value::Object(Default::default()));
                Ok(serde_json::from_value(val).unwrap_or_default())
            }
            None => Ok(SessionContext::default()),
        }
    }
}

fn row_to_session(row: &PgRow) -> AppResult<AgentSession> {
    let channel_str: String = row.try_get("channel")?;
    let channel = channel_str.parse().unwrap_or(Channel::Telegram);
    let status_str: String = row.try_get("status")?;
    let status = match status_str.as_str() {
        "idle" => SessionStatus::Idle,
        "closed" => SessionStatus::Closed,
        _ => SessionStatus::Active,
    };
    let lang_str: Option<String> = row.try_get("language").ok();
    let language = lang_str.as_deref().and_then(Language::from_code);
    let ctx_val: Value = row
        .try_get("context")
        .unwrap_or(Value::Object(Default::default()));
    let context: SessionContext = serde_json::from_value(ctx_val).unwrap_or_default();
    let pending: Option<Uuid> = row.try_get("pending_command_id").ok();
    let company: Option<Uuid> = row.try_get("company_id").ok();
    Ok(AgentSession {
        id: RecordId::from_uuid(row.try_get("id")?),
        channel,
        channel_chat_id: row.try_get("channel_chat_id")?,
        authenticated_user_id: row.try_get("authenticated_user_id")?,
        company_id: company.map(RecordId::from_uuid),
        agent_profile: row
            .try_get("agent_profile")
            .unwrap_or_else(|_| "default".to_string()),
        language,
        status,
        context,
        pending_command_id: pending.map(RecordId::from_uuid),
        created_at: row.try_get("created_at")?,
        last_activity_at: row.try_get("last_activity_at")?,
    })
}

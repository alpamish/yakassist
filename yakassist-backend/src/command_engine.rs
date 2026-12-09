//! Command engine: durable lifecycle for normalized commands.
//!
//! A `NormalizedCommand` is persisted into `pending_commands` with a status
//! that advances received -> processing -> completed | failed | clarification |
//! confirmation. Replaying the same idempotency key returns the stored result
//! without re-executing, so duplicate deliveries/retries cannot re-run
//! financial or inventory mutations.
//!
//! The engine never trusts the command payload for identity: the trusted
//! `actor_user_id` is always taken from the `AgentSession`.

use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, ErrorCode, Language, RecordId};
use yakassist_finance::FinanceService;
use yakassist_memory::MemoryService;

use crate::command::{self, NormalizedCommand, fingerprint, make_idempotency_key};
use crate::dates::DateRangeSpec;
use crate::intent::{IntentParameters, UserIntent};
use crate::session::AgentSession;

/// Result of a dispatched command.
#[derive(Debug, Clone)]
pub struct StructuredResult {
    pub status: String,
    pub operation: String,
    pub message: Option<String>,
    pub data: Value,
    pub transaction_id: Option<String>,
    pub execution_mode: yakassist_core::ExecutionMode,
    pub requires_confirmation: bool,
    pub confirmation_prompt: Option<String>,
    pub clarification_question: Option<String>,
    /// Optional Telegram reply_markup (inline buttons) produced by the engine.
    pub reply_markup: Option<Value>,
}

impl StructuredResult {
    pub fn success(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status: "success".to_string(),
            operation: operation.into(),
            message: Some(message.into()),
            data: Value::Null,
            transaction_id: None,
            execution_mode: yakassist_core::ExecutionMode::DirectRust,
            requires_confirmation: false,
            confirmation_prompt: None,
            clarification_question: None,
            reply_markup: None,
        }
    }

    pub fn failure(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status: "failure".to_string(),
            operation: operation.into(),
            message: Some(message.into()),
            data: Value::Null,
            transaction_id: None,
            execution_mode: yakassist_core::ExecutionMode::DirectRust,
            requires_confirmation: false,
            confirmation_prompt: None,
            clarification_question: None,
            reply_markup: None,
        }
    }

    pub fn clarification(question: impl Into<String>) -> Self {
        Self {
            status: "clarification".to_string(),
            operation: "clarification".to_string(),
            message: None,
            data: Value::Null,
            transaction_id: None,
            execution_mode: yakassist_core::ExecutionMode::DirectRust,
            requires_confirmation: false,
            confirmation_prompt: None,
            clarification_question: Some(question.into()),
            reply_markup: None,
        }
    }

    pub fn confirmation(prompt: impl Into<String>) -> Self {
        Self {
            status: "confirmation".to_string(),
            operation: "confirmation".to_string(),
            message: None,
            data: Value::Null,
            transaction_id: None,
            execution_mode: yakassist_core::ExecutionMode::DirectRust,
            requires_confirmation: true,
            confirmation_prompt: Some(prompt.into()),
            clarification_question: None,
            reply_markup: None,
        }
    }
}

/// Engine that persists and drives normalized commands.
#[derive(Clone)]
pub struct CommandEngine {
    pub db: PgPool,
    pub finance: FinanceService,
    pub memory: MemoryService,
}

impl CommandEngine {
    pub fn new(db: PgPool) -> Self {
        Self {
            finance: FinanceService::new(db.clone()),
            memory: MemoryService::new(db.clone()),
            db,
        }
    }

    /// Compute the idempotency key for a command given session + message id.
    pub fn idempotency_key(
        &self,
        cmd: &NormalizedCommand,
        session: &AgentSession,
        message_id: Option<&str>,
    ) -> String {
        let fp = fingerprint(cmd);
        make_idempotency_key(
            &session.authenticated_user_id,
            "telegram",
            &session.channel_chat_id,
            message_id,
            &fp,
        )
    }

    /// Validate a command against the catalog (required fields).
    pub fn validate(&self, cmd: &NormalizedCommand) -> AppResult<()> {
        command::validate(cmd)
    }

    /// Create a pending_commands row for a newly received command.
    pub async fn create_pending(
        &self,
        cmd: &NormalizedCommand,
        session: &AgentSession,
        idempotency_key: &str,
    ) -> AppResult<RecordId> {
        let row = sqlx::query(
            r#"
            INSERT INTO pending_commands
                (session_id, request_id, idempotency_key, domain, action, payload, status, execution_mode)
            VALUES ($1, $2, $3, $4, $5, $6, 'received', $7)
            ON CONFLICT (idempotency_key) DO NOTHING
            RETURNING id
            "#,
        )
        .bind(session.id.as_uuid())
        .bind(cmd.request_id.as_uuid())
        .bind(idempotency_key)
        .bind(cmd.domain.to_string())
        .bind(cmd.action.to_string())
        .bind(&cmd.payload)
        .bind(cmd.execution_mode.to_string())
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(r) => {
                let id: Uuid = r.try_get("id")?;
                Ok(RecordId::from_uuid(id))
            }
            None => {
                // Already exists — load its id.
                let existing: Option<(Uuid,)> =
                    sqlx::query_as("SELECT id FROM pending_commands WHERE idempotency_key = $1")
                        .bind(idempotency_key)
                        .fetch_optional(&self.db)
                        .await?;
                match existing {
                    Some((id,)) => Ok(RecordId::from_uuid(id)),
                    None => Err(AppError::new(
                        ErrorCode::Internal,
                        "pending command disappeared",
                    )),
                }
            }
        }
    }

    /// Look up a pending command by idempotency key.
    pub async fn find_pending_by_key(
        &self,
        idempotency_key: &str,
    ) -> AppResult<Option<(RecordId, String, Option<Value>)>> {
        let row = sqlx::query(
            "SELECT id, status, result FROM pending_commands WHERE idempotency_key = $1",
        )
        .bind(idempotency_key)
        .fetch_optional(&self.db)
        .await?;
        match row {
            Some(r) => {
                let id: Uuid = r.try_get("id")?;
                let status: String = r.try_get("status")?;
                let result: Option<Value> = r.try_get("result").ok();
                Ok(Some((RecordId::from_uuid(id), status, result)))
            }
            None => Ok(None),
        }
    }

    /// Mark a pending command as processing.
    pub async fn mark_processing(&self, id: RecordId) -> AppResult<()> {
        sqlx::query(
            "UPDATE pending_commands SET status = 'processing', updated_at = NOW() WHERE id = $1",
        )
        .bind(id.as_uuid())
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Mark a pending command as completed with a result.
    pub async fn mark_completed(&self, id: RecordId, result: &Value) -> AppResult<()> {
        sqlx::query(
            "UPDATE pending_commands SET status = 'completed', result = $2, updated_at = NOW() WHERE id = $1",
        )
        .bind(id.as_uuid())
        .bind(result)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Mark a pending command as failed.
    pub async fn mark_failed(&self, id: RecordId, code: &str, message: &str) -> AppResult<()> {
        let result = serde_json::json!({"error_code": code, "error_message": message});
        sqlx::query(
            "UPDATE pending_commands SET status = 'failed', result = $2, updated_at = NOW() WHERE id = $1",
        )
        .bind(id.as_uuid())
        .bind(result)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Release stale `processing` rows so a crashed claim cannot block retries forever.
    /// Rows stuck in `processing` older than `older_than` are marked `failed` with a
    /// retryable code, allowing the next dispatch of the same key to re-execute.
    pub async fn release_stale_processing(
        &self,
        idempotency_key: &str,
        older_than: chrono::Duration,
    ) -> AppResult<bool> {
        let cutoff = chrono::Utc::now() - older_than;
        let result = sqlx::query(
            "UPDATE pending_commands
             SET status = 'failed',
                 result = $2,
                 updated_at = NOW()
             WHERE idempotency_key = $1
               AND status = 'processing'
               AND updated_at < $3",
        )
        .bind(idempotency_key)
        .bind(serde_json::json!({"error_code": "stale_processing", "error_message": "crashed claim released for retry"}))
        .bind(cutoff)
        .execute(&self.db)
        .await?;
        Ok(result.rows_affected() > 0)
    }

    /// Mark a pending command as clarification/confirmation (waiting for user).
    pub async fn mark_waiting(
        &self,
        id: RecordId,
        status: &str,
        question: Option<&str>,
    ) -> AppResult<()> {
        sqlx::query(
            "UPDATE pending_commands SET status = $2, clarification_question = $3, confirmation_expires_at = NOW() + INTERVAL '5 minutes', updated_at = NOW() WHERE id = $1",
        )
        .bind(id.as_uuid())
        .bind(status)
        .bind(question)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Find a pending command by its ID.
    pub async fn find_pending_by_id(
        &self,
        id: RecordId,
    ) -> AppResult<Option<(RecordId, String, String, Option<Value>, Option<chrono::DateTime<chrono::Utc>>)>> {
        let row = sqlx::query(
            "SELECT id, idempotency_key, status, result, confirmation_expires_at FROM pending_commands WHERE id = $1",
        )
        .bind(id.as_uuid())
        .fetch_optional(&self.db)
        .await?;
        match row {
            Some(r) => {
                let id: Uuid = r.try_get("id")?;
                let key: String = r.try_get("idempotency_key")?;
                let status: String = r.try_get("status")?;
                let result: Option<Value> = r.try_get("result").ok();
                let expires: Option<chrono::DateTime<chrono::Utc>> = r.try_get("confirmation_expires_at").ok();
                Ok(Some((RecordId::from_uuid(id), key, status, result, expires)))
            }
            None => Ok(None),
        }
    }

    /// Check if a pending command has expired.
    pub fn is_expired(expires: Option<chrono::DateTime<chrono::Utc>>) -> bool {
        match expires {
            Some(e) => chrono::Utc::now() > e,
            None => false, // no expiry set = not expired
        }
    }

    /// Dispatch a normalized command. Returns a structured result.
    ///
    /// This is the skeleton: it persists the pending command, handles replay,
    /// and routes by (domain, action). Domain handlers are filled in by later
    /// tasks (T3+). For now, unimplemented actions return a clarification
    /// result without mutating anything.
    pub async fn dispatch(
        &self,
        cmd: &NormalizedCommand,
        session: &AgentSession,
        message_id: Option<&str>,
        lang: Language,
        params: &IntentParameters,
        intent: UserIntent,
    ) -> AppResult<StructuredResult> {
        // 1. Validate against catalog.
        if let Err(err) = self.validate(cmd) {
            return Ok(StructuredResult::failure("validate", err.message));
        }

        // 2. Compute idempotency key (trusted identity from session).
        let key = self.idempotency_key(cmd, session, message_id);

        // 3. Replay check. Idempotency exists to stop a side effect from
        //    running twice; a data query has no side effect to protect, so a
        //    cached answer is only stale data. The key deliberately ignores the
        //    message and a range like "today" never changes in the payload, so
        //    every such request used to collapse onto the first reply (even on
        //    a later day). Always execute queries against current data.
        let replay = if crate::command::is_data_query(cmd.action) {
            None
        } else {
            self.find_pending_by_key(&key).await?
        };
        if let Some((id, status, result)) = replay {
            match status.as_str() {
                "completed" => {
                    let msg = result
                        .as_ref()
                        .and_then(|r| r.get("message"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());

                    let stored_status = result
                        .as_ref()
                        .and_then(|r| r.get("status"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");

                    // A stored clarification is still waiting for the user.
                    // Replaying it must re-offer the same question and buttons
                    // (e.g. "add to existing / create new"), never a silent
                    // success.
                    if stored_status == "clarification" {
                        let question = result
                            .as_ref()
                            .and_then(|r| r.get("question"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                            .or_else(|| msg.clone())
                            .unwrap_or_else(|| "clarification required".to_string());
                        let reply_markup = result
                            .as_ref()
                            .and_then(|r| r.get("reply_markup"))
                            .filter(|v| !v.is_null())
                            .cloned();
                        let mut r = StructuredResult::clarification(question);
                        r.reply_markup = reply_markup;
                        return Ok(r);
                    }

                    // Only a genuine confirmation keeps its pending UI. Any
                    // other completed result keeps the original replay
                    // contract: a plain success with no confirmation state.
                    let is_confirmation = stored_status == "confirmation";

                    if !is_confirmation {
                        return Ok(StructuredResult {
                            status: "success".to_string(),
                            operation: cmd.action.to_string(),
                            message: msg,
                            data: result.unwrap_or(Value::Null),
                            transaction_id: None,
                            execution_mode: cmd.execution_mode,
                            requires_confirmation: false,
                            confirmation_prompt: None,
                            clarification_question: None,
                            reply_markup: None,
                        });
                    }

                    // Confirmation prompts (e.g. a reversal request) must keep
                    // their inline buttons and target transaction, otherwise a
                    // repeated request leaves the user with a prompt they
                    // cannot act on.
                    let reply_markup = result
                        .as_ref()
                        .and_then(|r| r.get("reply_markup"))
                        .filter(|v| !v.is_null())
                        .cloned();
                    let transaction_id = result
                        .as_ref()
                        .and_then(|r| r.get("transaction_id"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    return Ok(StructuredResult {
                        status: "confirmation".to_string(),
                        operation: cmd.action.to_string(),
                        message: msg.clone(),
                        data: result.unwrap_or(Value::Null),
                        transaction_id,
                        execution_mode: cmd.execution_mode,
                        requires_confirmation: true,
                        confirmation_prompt: msg,
                        clarification_question: None,
                        reply_markup,
                    });
                }
                "failed" => {
                    let msg = result
                        .as_ref()
                        .and_then(|r| r.get("error_message"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                        .unwrap_or_else(|| "previous attempt failed".to_string());
                    return Ok(StructuredResult::failure(cmd.action.to_string(), msg));
                }
                "clarification" | "confirmation" => {
                    // Still waiting for user; return stored question if any.
                    let q = result
                        .as_ref()
                        .and_then(|r| r.get("question"))
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let reply_markup = result
                        .as_ref()
                        .and_then(|r| r.get("reply_markup"))
                        .filter(|v| !v.is_null())
                        .cloned();
                    if status == "clarification" {
                        let stored_q = q.unwrap_or_else(|| "clarification required".to_string());
                        let mut r = StructuredResult::clarification(stored_q);
                        r.reply_markup = reply_markup;
                        return Ok(r);
                    }
                    let mut r = StructuredResult::confirmation(
                        q.unwrap_or_else(|| "confirmation required".to_string()),
                    );
                    r.reply_markup = reply_markup;
                    return Ok(r);
                }
                "processing" => {
                    // Another worker is processing. Block instead of retrying:
                    // automatically releasing a stale claim is unsafe because the
                    // original worker may still be mid-execution and could commit
                    // a financial side effect after recovery (duplicate).
                    // Safe retry requires a lease/fencing token (worker_id column
                    // or claim generation) checked before committing side effects;
                    // no such column exists and migrations are not authorized here.
                    return Ok(StructuredResult::failure(
                        cmd.action.to_string(),
                        "operation in progress",
                    ));
                }
                _ => {}
            }
            let _ = id;
        }

        // 4. Persist pending command.
        let pending_id = self.create_pending(cmd, session, &key).await?;

        // 5. Clarification gate.
        if cmd.clarification_required {
            let q = cmd
                .clarification_question
                .clone()
                .unwrap_or_else(|| "Please provide more details.".to_string());
            self.mark_waiting(pending_id, "clarification", Some(&q))
                .await?;
            return Ok(StructuredResult::clarification(q));
        }

        // 6. Route by (domain, action). Unimplemented actions are a no-op
        //    clarification so nothing mutates until later slices land.
        self.mark_processing(pending_id).await?;
        let result = self.route(cmd, session, lang, params, intent, &key).await;
        match result {
            Ok(r) => {
                // Persist the message and status for replay. A confirmation
                // additionally persists its pending UI and target so a repeated
                // request can re-offer the same buttons; every other result
                // keeps the original stored shape.
                let mut stored = serde_json::json!({
                    "message": r.message,
                    "status": r.status,
                });
                if r.status == "confirmation" || r.status == "clarification" {
                    if let Some(obj) = stored.as_object_mut() {
                        obj.insert(
                            "transaction_id".to_string(),
                            serde_json::json!(r.transaction_id),
                        );
                        obj.insert(
                            "reply_markup".to_string(),
                            serde_json::json!(r.reply_markup),
                        );
                        if let Some(q) = &r.clarification_question {
                            obj.insert("question".to_string(), serde_json::json!(q));
                        }
                    }
                }
                let _ = self.mark_completed(pending_id, &stored).await;
                Ok(r)
            }
            Err(err) => {
                let _ = self
                    .mark_failed(pending_id, &format!("{:?}", err.code), &err.message)
                    .await;
                Ok(StructuredResult::failure(
                    cmd.action.to_string(),
                    err.message,
                ))
            }
        }
    }

    /// Route a validated, non-clarifying command to its handler.
    /// Resolve a lifecycle target from a positional reference or a name.
    ///
    /// A position refers to the live listing (name ASC) and is resolved here,
    /// once, at request time. The returned item carries its stable database id,
    /// which is what the confirmation buttons embed.
    async fn resolve_lifecycle_item(
        &self,
        user_id: &str,
        position: Option<i64>,
        item_name: Option<&str>,
        archived: bool,
        lang: Language,
    ) -> AppResult<Result<yakassist_finance::models::InventoryItem, StructuredResult>> {
        let items = if archived {
            self.finance.list_archived_inventory(user_id, 100).await?
        } else {
            let filter = yakassist_finance::models::InventoryFilter {
                search: None,
                category: None,
                low_stock_only: false,
                limit: 100,
                offset: 0,
            };
            self.finance.list_inventory(user_id, &filter).await?
        };

        if let Some(pos) = position {
            if pos < 1 || pos as usize > items.len() {
                return Ok(Err(StructuredResult::clarification(
                    crate::formatting::format_inventory_position_unknown(
                        pos,
                        items.len() as i64,
                        lang,
                    ),
                )));
            }
            return Ok(Ok(items[pos as usize - 1].clone()));
        }

        if let Some(name) = item_name.filter(|n| !n.trim().is_empty()) {
            let needle = name.to_lowercase();
            if let Some(found) = items.iter().find(|it| {
                it.name.to_lowercase().contains(&needle)
                    || needle.contains(&it.name.to_lowercase())
                    || it
                        .name_dari
                        .as_deref()
                        .map(|d| d.to_lowercase().contains(&needle))
                        .unwrap_or(false)
            }) {
                return Ok(Ok(found.clone()));
            }
            let msg = if matches!(lang, Language::English) {
                format!("Item '{name}' was not found.")
            } else {
                format!("قلم «{name}» یافت نشد.")
            };
            return Ok(Err(StructuredResult::clarification(msg)));
        }

        Ok(Err(StructuredResult::clarification(
            crate::formatting::format_inventory_lifecycle_needs_target(lang),
        )))
    }

    async fn route(
        &self,
        cmd: &NormalizedCommand,
        session: &AgentSession,
        lang: Language,
        params: &IntentParameters,
        intent: UserIntent,
        idempotency_key: &str,
    ) -> AppResult<StructuredResult> {
        use yakassist_core::{Action, Domain};
        let user_id = session.authenticated_user_id.clone();
        match (cmd.domain, cmd.action) {
            (Domain::Inventory, Action::CreateItem) => {
                // Migrated inventory add (T14): create items with duplicate detection.
                //
                // Amounts are Decimals and the payload stores them as JSON
                // strings (`rust_decimal` serializes with `serialize_str`), so
                // every numeric read goes through `payload_decimal`. Reading
                // them with `as_f64` silently produced zero and answered
                // "Created 0 item(s). Errors: X: invalid".
                use crate::command::payload_decimal;

                let item_name = cmd
                    .payload
                    .get("item_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let quantity = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();
                let unit = normalize_unit(
                    cmd.payload.get("unit").and_then(|v| v.as_str()).unwrap_or("piece"),
                );
                let default_currency = cmd
                    .payload
                    .get("currency")
                    .and_then(|v| v.as_str())
                    .unwrap_or("AFN")
                    .parse::<yakassist_core::Currency>()
                    .unwrap_or(yakassist_core::Currency::AFN);
                let unit_cost = payload_decimal(cmd.payload.get("unit_cost"));
                let selling_price = payload_decimal(cmd.payload.get("selling_price"));
                let total_cost = payload_decimal(cmd.payload.get("total_cost"));
                let min_stock = payload_decimal(cmd.payload.get("min_stock")).unwrap_or_default();

                // A lot total without a per-unit price is ambiguous: never
                // invent a unit cost by dividing. Ask the user to clarify.
                if total_cost.is_some() && unit_cost.is_none() && selling_price.is_none() {
                    let question = if matches!(lang, Language::Dari) {
                        "مبلغ مجموعی ذکر شده است. آیا این مبلغ برای کل مقدار است یا قیمت هر واحد؟ لطفاً با «قیمت هر واحد …» یا «قیمت مجموعی …» واضح کنید."
                    } else {
                        "You stated a total amount without a per-unit price. Is it the total for the whole quantity, or the price per unit?"
                    };
                    return Ok(StructuredResult::clarification(question.to_string()));
                }

                // Check for items array (multi-item)
                let items_arr = cmd
                    .payload
                    .get("items")
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();

                let mut created_items: Vec<yakassist_finance::models::InventoryItem> = Vec::new();
                let mut errors: Vec<String> = Vec::new();

                if items_arr.len() <= 1 {
                    // Single item
                    if item_name.trim().is_empty() || quantity <= rust_decimal::Decimal::ZERO {
                        return Ok(StructuredResult::clarification(
                            "Please include the item name and quantity.".to_string(),
                        ));
                    }

                    // Duplicate detection
                    if let Some(existing) = self
                        .finance
                        .find_inventory_by_name(&user_id, &item_name)
                        .await?
                    {
                        // Never silently merge or duplicate: offer the two
                        // existing, tested callback actions instead.
                        let item_id = existing.id.to_string();
                        let markup = serde_json::json!({
                            "inline_keyboard": [[
                                {"text": if matches!(lang, Language::Dari) { "➕ افزودن به موجودی" } else { "➕ Add to existing" },
                                "callback_data": format!("inv_merge:{item_id}:{quantity}")},
                                {"text": if matches!(lang, Language::Dari) { "🆕 قلم جدید" } else { "🆕 Create new" },
                                "callback_data": format!("inv_new:{item_id}:{quantity}")}
                            ]]
                        });
                        let existing_name = existing.name_dari.as_deref().unwrap_or(&existing.name);
                        let text = if matches!(lang, Language::Dari) {
                            format!(
                                "قلم «{}» قبلاً ثبت شده است ({} {}). آیا {} {} به موجودی آن اضافه شود یا قلم جداگانه ساخته شود؟",
                                existing_name,
                                crate::formatting::decimal(existing.current_stock, lang),
                                crate::formatting::unit_label(&existing.unit, lang),
                                crate::formatting::decimal(quantity, lang),
                                crate::formatting::unit_label(&unit, lang)
                            )
                        } else {
                            format!(
                                "\"{}\" already exists ({} {}). Add {} {} to it, or create a separate item?",
                                existing_name,
                                crate::formatting::decimal(existing.current_stock, lang),
                                crate::formatting::unit_label(&existing.unit, lang),
                                crate::formatting::decimal(quantity, lang),
                                crate::formatting::unit_label(&unit, lang)
                            )
                        };
                        let mut result = StructuredResult::clarification(text);
                        result.reply_markup = Some(markup);
                        return Ok(result);
                    }

                    let input = yakassist_finance::models::CreateInventoryItem {
                        user_id: user_id.clone(),
                        name: item_name.clone(),
                        name_dari: None,
                        category: params.category.clone(),
                        unit: unit.clone(),
                        initial_stock: quantity,
                        min_stock_level: min_stock,
                        unit_cost,
                        selling_price,
                        currency: default_currency.clone(),
                        total_cost: payload_decimal(cmd.payload.get("total_cost"))
                            .or_else(|| {
                                items_arr
                                    .first()
                                    .and_then(|s| payload_decimal(s.get("total_cost")))
                            }),
                    };

                    let item = self.finance.create_inventory_item(&user_id, input).await?;
                    created_items.push(item);
                } else {
                    // Multi-item
                    for spec in &items_arr {
                        let name = spec
                            .get("item_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let qty = payload_decimal(spec.get("quantity")).unwrap_or_default();
                        let u = normalize_unit(
                            spec.get("unit").and_then(|v| v.as_str()).unwrap_or("piece"),
                        );
                        if name.trim().is_empty() || qty <= rust_decimal::Decimal::ZERO {
                            errors.push(format!("{}: invalid", name));
                            continue;
                        }
                        // Each item may carry its own currency; only fall back
                        // to the request-level one when it does not.
                        let item_currency = spec
                            .get("currency")
                            .and_then(|v| v.as_str())
                            .filter(|c| !c.trim().is_empty())
                            .and_then(|c| c.parse::<yakassist_core::Currency>().ok())
                            .unwrap_or(default_currency.clone());
                        // Check existing
                        if self
                            .finance
                            .find_inventory_by_name(&user_id, &name)
                            .await?
                            .is_some()
                        {
                            errors.push(if matches!(lang, Language::Dari) {
                                format!(
                                    "{}: قبلاً موجود است؛ برای افزودن موجودی از «دریافت» استفاده کنید",
                                    name
                                )
                            } else {
                                format!(
                                    "{}: already exists; use receive to add stock",
                                    name
                                )
                            });
                            continue;
                        }
                        let input = yakassist_finance::models::CreateInventoryItem {
                            user_id: user_id.clone(),
                            name: name.clone(),
                            name_dari: None,
                            category: params.category.clone(),
                            unit: u.clone(),
                            initial_stock: qty,
                            min_stock_level: payload_decimal(spec.get("min_stock"))
                                .unwrap_or_default(),
                            unit_cost: payload_decimal(spec.get("unit_cost")),
                            selling_price: payload_decimal(spec.get("selling_price")),
                            currency: item_currency,
                            total_cost: payload_decimal(spec.get("total_cost")),
                        };
                        match self.finance.create_inventory_item(&user_id, input).await {
                            Ok(item) => created_items.push(item),
                            Err(e) => errors.push(format!("{}: {}", name, e)),
                        }
                    }
                }

                let mut text = created_items
                    .iter()
                    .map(|item| crate::formatting::format_inventory_added(item, lang))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if text.is_empty() {
                    text = if matches!(lang, Language::Dari) {
                        "هیچ قلمی ساخته نشد.".to_string()
                    } else {
                        "No items were created.".to_string()
                    };
                }
                if !errors.is_empty() {
                    text.push_str(&format!("\n\n{}", errors.join("; ")));
                }

                let data = serde_json::json!({
                    "items": created_items
                        .iter()
                        .map(|item| serde_json::json!({
                            "id": item.id.to_string(),
                            "name": item.name,
                            "unit": item.unit,
                            "current_stock": item.current_stock.to_string(),
                            "unit_cost": item.unit_cost.map(|v| v.to_string()),
                            "selling_price": item.selling_price.map(|v| v.to_string()),
                            "currency": item.currency.to_string(),
                        }))
                        .collect::<Vec<_>>(),
                });

                let mut result =
                    StructuredResult::success("inventory_create_item", text);
                result.data = data;
                Ok(result)
            }
            (Domain::Inventory, Action::Adjust) => {
                // Migrated stock adjustment (T14)
                use crate::command::payload_decimal;

                let item_name = cmd.payload.get("item_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let quantity = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();

                if item_name.trim().is_empty() || quantity <= rust_decimal::Decimal::ZERO {
                    let msg = if matches!(lang, Language::Dari) {
                        "لطفاً نام قلم و مقدار را بنویسید.".to_string()
                    } else {
                        "Please include item name and quantity.".to_string()
                    };
                    return Ok(StructuredResult::clarification(msg));
                }

                let item = self.finance.find_inventory_by_name(&user_id, &item_name).await?
                    .ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::NotFound, if matches!(lang, Language::Dari) { format!("قلم «{}» یافت نشد.", item_name) } else { format!("Item '{}' not found.", item_name) }))?;

                let is_dec = {
                    let original = cmd
                        .payload
                        .get("original_text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if original.trim().is_empty() {
                        crate::message_processor::is_decrease(&cmd.payload.to_string())
                    } else {
                        crate::message_processor::is_decrease(original)
                    }
                };
                let delta = if is_dec { -quantity } else { quantity };
                let ttype = if is_dec {
                    yakassist_finance::models::StockTransactionType::Issue
                } else {
                    yakassist_finance::models::StockTransactionType::Adjustment
                };

                let notes = cmd
                    .payload
                    .get("original_text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                let updated = match self.finance.record_inventory_transaction(&user_id, yakassist_finance::models::StockTransaction {
                    user_id: user_id.clone(),
                    item_id: item.id,
                    transaction_type: ttype,
                    quantity: delta,
                    unit_cost: None,
                    currency: Some(item.currency.clone()),
                    reference: None,
                    notes,
                    occurred_at: occurred_at_from(&params.date_range),
                    allow_negative: false,
                }).await {
                    Ok(u) => u,
                    Err(e) => {
                        if matches!(e.code, yakassist_core::ErrorCode::ValidationError) {
                            let msg = if matches!(lang, Language::Dari) {
                                format!(
                                    "موجودی کافی نیست: فقط {} {} موجود است.",
                                    crate::formatting::decimal(item.current_stock, lang),
                                    crate::formatting::unit_label(&item.unit, lang)
                                )
                            } else {
                                format!(
                                    "Insufficient stock: only {} {} available.",
                                    crate::formatting::decimal(item.current_stock, lang),
                                    crate::formatting::unit_label(&item.unit, lang)
                                )
                            };
                            return Ok(StructuredResult::failure("inventory_adjust", msg));
                        }
                        return Err(e);
                    }
                };

                let text = if matches!(lang, Language::Dari) {
                    format!(
                        "موجودی تنظیم شد: {} اکنون {} {} دارد.",
                        updated.name,
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&updated.unit, lang)
                    )
                } else {
                    format!(
                        "Stock adjusted: {} now has {} {}.",
                        updated.name,
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&updated.unit, lang)
                    )
                };
                Ok(StructuredResult::success("inventory_adjust", text))
            }
            (Domain::Inventory, Action::SetQuantity) => {
                // Set stock to an absolute target quantity (not a delta).
                // The Rust service computes and validates the balance; the AI
                // never determines the final stock.
                use crate::command::payload_decimal;

                let item_name = cmd.payload.get("item_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let target = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();

                if item_name.trim().is_empty() || target < rust_decimal::Decimal::ZERO {
                    let msg = if matches!(lang, Language::Dari) {
                        "لطفاً نام قلم و مقدار هدف (غير منفی) را بنویسید.".to_string()
                    } else {
                        "Please include item name and a non-negative target quantity.".to_string()
                    };
                    return Ok(StructuredResult::clarification(msg));
                }

                let item = self.finance.find_inventory_by_name(&user_id, &item_name).await?
                    .ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::NotFound, if matches!(lang, Language::Dari) { format!("قلم «{}» یافت نشد.", item_name) } else { format!("Item '{}' not found.", item_name) }))?;

                // Absolute SET: compute the signed delta the service must apply,
                // then validate through the same record_inventory_transaction path.
                let delta = target - item.current_stock;
                let ttype = if delta < rust_decimal::Decimal::ZERO {
                    yakassist_finance::models::StockTransactionType::Issue
                } else if delta > rust_decimal::Decimal::ZERO {
                    yakassist_finance::models::StockTransactionType::Adjustment
                } else {
                    yakassist_finance::models::StockTransactionType::Adjustment
                };

                let notes = cmd
                    .payload
                    .get("original_text")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());

                let updated = match self.finance.record_inventory_transaction(&user_id, yakassist_finance::models::StockTransaction {
                    user_id: user_id.clone(),
                    item_id: item.id,
                    transaction_type: ttype,
                    quantity: delta,
                    unit_cost: None,
                    currency: Some(item.currency.clone()),
                    reference: None,
                    notes,
                    occurred_at: occurred_at_from(&params.date_range),
                    allow_negative: false,
                }).await {
                    Ok(u) => u,
                    Err(e) => {
                        if matches!(e.code, yakassist_core::ErrorCode::ValidationError) {
                            let msg = if matches!(lang, Language::Dari) {
                                format!(
                                    "موجودی کافی نیست: فقط {} {} موجود است.",
                                    crate::formatting::decimal(item.current_stock, lang),
                                    crate::formatting::unit_label(&item.unit, lang)
                                )
                            } else {
                                format!(
                                    "Insufficient stock: only {} {} available.",
                                    crate::formatting::decimal(item.current_stock, lang),
                                    crate::formatting::unit_label(&item.unit, lang)
                                )
                            };
                            return Ok(StructuredResult::failure("inventory_set_quantity", msg));
                        }
                        return Err(e);
                    }
                };

                let text = if matches!(lang, Language::Dari) {
                    format!(
                        "موجودی تنظیم شد: {} اکنون {} {} دارد.",
                        updated.name,
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&updated.unit, lang)
                    )
                } else {
                    format!(
                        "Stock set: {} now has {} {}.",
                        updated.name,
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&updated.unit, lang)
                    )
                };
                Ok(StructuredResult::success("inventory_set_quantity", text))
            }
            (Domain::Inventory, Action::Sale) => {
                // Migrated inventory sale (T15)
                use crate::command::payload_decimal;

                let name = cmd.payload.get("item_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let quantity = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();
                let customer = cmd.payload.get("customer").and_then(|v| v.as_str()).map(|s| s.to_string());

                if name.trim().is_empty() || quantity <= rust_decimal::Decimal::ZERO {
                    return Ok(StructuredResult::clarification("Please include item name and quantity.".to_string()));
                }

                let item = self.finance.find_inventory_by_name(&user_id, &name).await?
                    .ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::NotFound, format!("'{}' not found in inventory.", name)))?;

                if quantity > item.current_stock {
                    return Ok(StructuredResult::failure("inventory_sale", format!("Insufficient stock: only {} {} available.", item.current_stock, item.unit)));
                }

                let unit_price = item.selling_price.ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::ValidationError, format!("No selling price for '{}'.", item.name)))?;

                let updated = self.finance.record_inventory_transaction(&user_id, yakassist_finance::models::StockTransaction {
                    user_id: user_id.clone(),
                    item_id: item.id,
                    transaction_type: yakassist_finance::models::StockTransactionType::Sale,
                    quantity: -quantity,
                    unit_cost: Some(unit_price),
                    currency: Some(item.currency.clone()),
                    reference: customer.clone(),
                    notes: cmd
                        .payload
                        .get("original_text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    occurred_at: occurred_at_from(&params.date_range),
                    allow_negative: false,
                }).await?;

                let total = unit_price * quantity;
                let text = if matches!(lang, Language::Dari) {
                    format!(
                        "فروش ثبت شد: {} {} از {} به {} (مجموع: {}). باقی‌مانده: {} {}.",
                        crate::formatting::decimal(quantity, lang),
                        crate::formatting::unit_label(&item.unit, lang),
                        item.name,
                        customer.as_deref().unwrap_or("مشتری"),
                        crate::formatting::money(total, &item.currency, lang),
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&item.unit, lang)
                    )
                } else {
                    format!(
                        "Sale recorded: {} {} of {} for {} (total: {}). Remaining: {} {}.",
                        crate::formatting::decimal(quantity, lang),
                        crate::formatting::unit_label(&item.unit, lang),
                        item.name,
                        customer.as_deref().unwrap_or("customer"),
                        crate::formatting::money(total, &item.currency, lang),
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&item.unit, lang)
                    )
                };
                Ok(StructuredResult::success("inventory_sale", text))
            }
            (Domain::Inventory, Action::Purchase) => {
                // Migrated inventory purchase (T15)
                use crate::command::payload_decimal;

                let name = cmd.payload.get("item_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let quantity = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();
                let unit_cost = payload_decimal(cmd.payload.get("unit_cost")).unwrap_or_default();

                if name.trim().is_empty()
                    || quantity <= rust_decimal::Decimal::ZERO
                    || unit_cost <= rust_decimal::Decimal::ZERO
                {
                    return Ok(StructuredResult::clarification("Please include item name, quantity, and unit cost.".to_string()));
                }

                let item = self.finance.find_inventory_by_name(&user_id, &name).await?
                    .ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::NotFound, if matches!(lang, Language::Dari) { format!("قلم «{}» در گدام یافت نشد.", name) } else { format!("'{}' not found in inventory.", name) }))?;

                let updated = self.finance.record_inventory_transaction(&user_id, yakassist_finance::models::StockTransaction {
                    user_id: user_id.clone(),
                    item_id: item.id,
                    transaction_type: yakassist_finance::models::StockTransactionType::Purchase,
                    quantity,
                    unit_cost: Some(unit_cost),
                    currency: Some(item.currency.clone()),
                    reference: None,
                    notes: cmd
                        .payload
                        .get("original_text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    occurred_at: occurred_at_from(&params.date_range),
                    allow_negative: false,
                }).await?;

                let text = if matches!(lang, Language::Dari) {
                    format!(
                        "خرید ثبت شد: {} {} از {} به قیمت {} هر واحد. موجودی جدید: {} {}.",
                        crate::formatting::decimal(quantity, lang),
                        crate::formatting::unit_label(&item.unit, lang),
                        item.name,
                        crate::formatting::money(unit_cost, &item.currency, lang),
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&item.unit, lang)
                    )
                } else {
                    format!(
                        "Purchase recorded: {} {} of {} at {} each. New stock: {} {}.",
                        crate::formatting::decimal(quantity, lang),
                        crate::formatting::unit_label(&item.unit, lang),
                        item.name,
                        crate::formatting::money(unit_cost, &item.currency, lang),
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&item.unit, lang)
                    )
                };
                Ok(StructuredResult::success("inventory_purchase", text))
            }
            (Domain::Inventory, Action::StockIn) => {
                // Migrated inventory receive (INVENTORY_RECEIVE_STOCK): add stock
                // to an existing item, optionally updating unit cost.
                use crate::command::payload_decimal;

                let name = cmd.payload.get("item_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let quantity = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();
                let unit_cost = payload_decimal(cmd.payload.get("unit_cost"));

                if name.trim().is_empty() || quantity <= rust_decimal::Decimal::ZERO {
                    let msg = if matches!(lang, Language::Dari) {
                        "لطفاً نام قلم و مقدار را بنویسید.".to_string()
                    } else {
                        "Please include item name and quantity.".to_string()
                    };
                    return Ok(StructuredResult::clarification(msg));
                }

                let item = self.finance.find_inventory_by_name(&user_id, &name).await?
                    .ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::NotFound, if matches!(lang, Language::Dari) { format!("قلم «{}» در گدام یافت نشد.", name) } else { format!("'{}' not found in inventory.", name) }))?;

                // Pass the cost as an Option: an unset cost must stay unset,
                // never be forced to zero.
                let updated = self.finance.record_inventory_transaction(&user_id, yakassist_finance::models::StockTransaction {
                    user_id: user_id.clone(),
                    item_id: item.id,
                    transaction_type: yakassist_finance::models::StockTransactionType::Purchase,
                    quantity,
                    unit_cost,
                    currency: Some(item.currency.clone()),
                    reference: None,
                    notes: cmd
                        .payload
                        .get("original_text")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string()),
                    occurred_at: occurred_at_from(&params.date_range),
                    allow_negative: false,
                }).await?;

                let text = if matches!(lang, Language::Dari) {
                    format!(
                        "دریافت ثبت شد: {} {} از {}. موجودی جدید: {} {}.",
                        crate::formatting::decimal(quantity, lang),
                        crate::formatting::unit_label(&item.unit, lang),
                        item.name,
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&item.unit, lang)
                    )
                } else {
                    format!(
                        "Received {} {} of {}. New stock: {} {}.",
                        crate::formatting::decimal(quantity, lang),
                        crate::formatting::unit_label(&item.unit, lang),
                        item.name,
                        crate::formatting::decimal(updated.current_stock, lang),
                        crate::formatting::unit_label(&item.unit, lang)
                    )
                };
                Ok(StructuredResult::success("inventory_receive", text))
            }
            (Domain::Inventory, Action::Issue) => {
                // Migrated inventory issue (INVENTORY_ISSUE_STOCK): remove stock
                // from an existing item. Never goes below zero.
                use crate::command::payload_decimal;

                let name = cmd.payload.get("item_name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let quantity = payload_decimal(cmd.payload.get("quantity")).unwrap_or_default();
                let destination = cmd
                    .payload
                    .get("reference")
                    .and_then(|v| v.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());

                if name.trim().is_empty() || quantity <= rust_decimal::Decimal::ZERO {
                    let msg = if matches!(lang, Language::Dari) {
                        "لطفاً نام قلم و مقدار را بنویسید.".to_string()
                    } else {
                        "Please include item name and quantity.".to_string()
                    };
                    return Ok(StructuredResult::clarification(msg));
                }

                let item = self.finance.find_inventory_by_name(&user_id, &name).await?
                    .ok_or_else(|| yakassist_core::AppError::new(yakassist_core::ErrorCode::NotFound, if matches!(lang, Language::Dari) { format!("قلم «{}» در گدام یافت نشد.", name) } else { format!("'{}' not found in inventory.", name) }))?;

                // Keep the destination as a searchable reference and the whole
                // message as notes. Never let a too-long destination fail the
                // movement: the column is VARCHAR(128).
                let mut reference = destination.clone();
                if let Some(r) = reference.as_mut() {
                    if r.chars().count() > 128 {
                        *r = r.chars().take(128).collect();
                    }
                }
                let notes = match (destination.as_deref(), cmd.payload.get("original_text").and_then(|v| v.as_str())) {
                    (Some(dest), Some(text)) => Some(format!("issue to {}: {}", dest, text)),
                    (Some(dest), None) => Some(format!("issue to {}", dest)),
                    (None, Some(text)) => Some(text.to_string()),
                    (None, None) => None,
                };

                let updated = match self.finance.record_inventory_transaction(&user_id, yakassist_finance::models::StockTransaction {
                    user_id: user_id.clone(),
                    item_id: item.id,
                    transaction_type: yakassist_finance::models::StockTransactionType::Issue,
                    quantity: -quantity,
                    unit_cost: None,
                    currency: Some(item.currency.clone()),
                    reference,
                    notes,
                    occurred_at: occurred_at_from(&params.date_range),
                    allow_negative: false,
                }).await {
                    Ok(u) => u,
                    Err(e) => {
                        if matches!(e.code, yakassist_core::ErrorCode::ValidationError) {
                            let msg = if matches!(lang, Language::Dari) {
                                format!(
                                    "موجودی کافی نیست: فقط {} {} موجود است.",
                                    crate::formatting::decimal(item.current_stock, lang),
                                    crate::formatting::unit_label(&item.unit, lang)
                                )
                            } else {
                                format!(
                                    "Insufficient stock: only {} {} available.",
                                    crate::formatting::decimal(item.current_stock, lang),
                                    crate::formatting::unit_label(&item.unit, lang)
                                )
                            };
                            return Ok(StructuredResult::failure("inventory_issue", msg));
                        }
                        return Err(e);
                    }
                };

                let text = if matches!(lang, Language::Dari) {
                    match destination.as_deref() {
                        Some(dest) => format!(
                            "اخراج ثبت شد: {} {} از {} به {}. موجودی جدید: {} {}.",
                            crate::formatting::decimal(quantity, lang),
                            crate::formatting::unit_label(&item.unit, lang),
                            item.name,
                            dest,
                            crate::formatting::decimal(updated.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        ),
                        None => format!(
                            "اخراج ثبت شد: {} {} از {}. موجودی جدید: {} {}.",
                            crate::formatting::decimal(quantity, lang),
                            crate::formatting::unit_label(&item.unit, lang),
                            item.name,
                            crate::formatting::decimal(updated.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        ),
                    }
                } else {
                    match destination.as_deref() {
                        Some(dest) => format!(
                            "Issued {} {} of {} to {}. New stock: {} {}.",
                            crate::formatting::decimal(quantity, lang),
                            crate::formatting::unit_label(&item.unit, lang),
                            item.name,
                            dest,
                            crate::formatting::decimal(updated.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        ),
                        None => format!(
                            "Issued {} {} of {}. New stock: {} {}.",
                            crate::formatting::decimal(quantity, lang),
                            crate::formatting::unit_label(&item.unit, lang),
                            item.name,
                            crate::formatting::decimal(updated.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        ),
                    }
                };
                Ok(StructuredResult::success("inventory_issue", text))
            }
            (Domain::Inventory, Action::Valuation) => {
                // Migrated inventory valuation (INVENTORY_VALUATION): total
                // current stock value grouped by currency.
                use yakassist_finance::models::InventoryFilter;

                let filter = InventoryFilter {
                    search: None,
                    category: params.category.clone(),
                    low_stock_only: false,
                    limit: 100,
                    offset: 0,
                };
                let summary = self.finance.inventory_summary(&user_id, &filter).await?;

                let text = crate::formatting::format_inventory_valuation(&summary, lang);
                Ok(StructuredResult::success("inventory_valuation", text))
            }
            (Domain::Inventory, Action::Search) => {
                // Migrated inventory search (INVENTORY_SEARCH): substring match
                // against name, Dari name, or category.
                use yakassist_finance::models::InventoryFilter;

                let search = params.query_text.clone();
                let filter = InventoryFilter {
                    search,
                    category: params.category.clone(),
                    low_stock_only: params.low_stock,
                    limit: params.limit.unwrap_or(100).clamp(1, 100),
                    offset: 0,
                };
                let items = self.finance.list_inventory(&user_id, &filter).await?;
                let summary = self.finance.inventory_summary(&user_id, &filter).await?;

                if items.is_empty() {
                    let text = if matches!(lang, Language::Dari) {
                        format!("هیچ قلمی با این جستجو یافت نشد.")
                    } else {
                        format!("No items matched that search.")
                    };
                    return Ok(StructuredResult::success("inventory_search", text));
                }

                let text = crate::formatting::format_inventory_list(&items, &summary, params.low_stock, lang);
                Ok(StructuredResult::success("inventory_search", text))
            }
            (Domain::Expense, Action::Reverse) => {
                // Migrated reversal (T16): find target, validate status, return confirmation prompt
                let target = if let Some(reference) = cmd.payload.get("reference").and_then(|v| v.as_str()) {
                    self.finance.find_by_reference(&user_id, reference).await?
                } else {
                    self.finance.find_latest_posted(&user_id).await?
                };

                let Some(target) = target else {
                    return Ok(StructuredResult::failure("reverse", "No posted transaction found to reverse."));
                };

                if target.status != "posted" && target.status != "confirmed" {
                    return Ok(StructuredResult::failure("reverse", format!("{} cannot be reversed; status is '{}'.", target.reference, target.status)));
                }

                let txn_id = target.id.to_string();
                let detail = format!("{} | {} {} | {}", target.reference, target.amount, target.currency, target.transaction_type);
                let reply_markup = serde_json::json!({
                    "inline_keyboard": [
                        [{"text": "✅ تایید لغو", "callback_data": format!("reverse_txn:{}", txn_id)}],
                        [{"text": "❌ انصراف", "callback_data": format!("cancel_reverse:{}", txn_id)}]
                    ]
                });
                let text = format!("Are you sure you want to reverse this transaction?\n{}\n\nReversing creates a compensating entry; the original is kept.", detail);
                Ok(StructuredResult {
                    status: "confirmation".to_string(),
                    operation: "reverse".to_string(),
                    message: Some(text),
                    data: Value::Null,
                    transaction_id: Some(txn_id),
                    execution_mode: cmd.execution_mode,
                    requires_confirmation: true,
                    confirmation_prompt: None,
                    clarification_question: None,
                    reply_markup: Some(reply_markup),
                })
            }
            (Domain::Expense, Action::Create) => {
                // Migrated EXPENSE_CREATE: draft transaction with idempotency.
                let currency = params
                    .currency
                    .as_deref()
                    .and_then(|s| s.to_uppercase().parse::<yakassist_core::Currency>().ok())
                    .unwrap_or(yakassist_core::Currency::AFN);
                let txn_type = params
                    .transaction_type
                    .as_deref()
                    .or_else(|| cmd.payload.get("transaction_type").and_then(|v| v.as_str()))
                    .filter(|t| !t.starts_with("__"))
                    .unwrap_or("expense")
                    .to_string();
                let source_text = cmd
                    .payload
                    .get("original_text")
                    .and_then(|v| v.as_str())
                    .or(params.source_text.as_deref())
                    .unwrap_or("");
                let explicit_description = params
                    .description
                    .as_deref()
                    .filter(|description| {
                        !description.trim().is_empty()
                            && description.trim() != source_text.trim()
                    })
                    .or_else(|| {
                        cmd.payload
                            .get("description")
                            .and_then(|value| value.as_str())
                            .filter(|description| {
                                !description.trim().is_empty()
                                    && description.trim() != source_text.trim()
                            })
                    });
                let description =
                    crate::intent::transaction_description(explicit_description, source_text);
                let paid_to = params.paid_to.as_deref().or_else(|| cmd.payload.get("paid_to").and_then(|v| v.as_str()));
                let paid_by = params.paid_by.as_deref().or_else(|| cmd.payload.get("paid_by").and_then(|v| v.as_str()));
                let project = params.project.as_deref().or_else(|| cmd.payload.get("project").and_then(|v| v.as_str()));
                let contact_name = paid_to.or(paid_by);
                let contact_id = if let Some(name) = contact_name {
                    sqlx::query_scalar::<_, uuid::Uuid>(
                        "SELECT id FROM contacts WHERE LOWER(name) = LOWER($1) OR LOWER(name_dari) = LOWER($1) ORDER BY name LIMIT 1",
                    )
                    .bind(name)
                    .fetch_optional(&self.db)
                    .await?
                    .map(RecordId::from_uuid)
                } else {
                    None
                };
                let project_id = if let Some(name) = project {
                    sqlx::query_scalar::<_, uuid::Uuid>(
                        "SELECT id FROM projects WHERE LOWER(name) = LOWER($1) OR LOWER(name_dari) = LOWER($1) ORDER BY name LIMIT 1",
                    )
                    .bind(name)
                    .fetch_optional(&self.db)
                    .await?
                    .map(RecordId::from_uuid)
                } else {
                    None
                };
                let txn_date = match &params.date_range {
                    crate::dates::DateRangeSpec::Absolute { from, .. } => *from,
                    _ => crate::dates::today_in_kabul(),
                };
                tracing::info!(
                    txn_date = %txn_date,
                    spec = ?params.date_range,
                    "transaction draft date resolved"
                );
                let amount = match params.amount {
                    Some(a) if !a.is_zero() => a,
                    _ => {
                        let text = if matches!(lang, Language::Dari) {
                            "مبلغ معامله را مشخص کنید، مثلاً '۱۰٬۰۰۰ افغانی پرداخت شد'."
                        } else {
                            "Please specify the amount, for example 'paid 10,000 AFN'."
                        };
                        return Ok(StructuredResult::clarification(text.to_string()));
                    }
                };
                let account = self
                    .finance
                    .find_account_by_currency(currency.clone())
                    .await?
                    .ok_or_else(|| {
                        yakassist_core::AppError::new(
                            yakassist_core::ErrorCode::ValidationError,
                            format!("No active financial account in currency {}", currency),
                        )
                    })?;
                let input = yakassist_finance::models::CreateTransaction {
                    user_id: user_id.clone(),
                    financial_account_id: Some(account.id),
                    contact_id,
                    project_id,
                    transaction_type: txn_type.clone(),
                    amount,
                    currency: currency.clone(),
                    description: description.clone().filter(|s| !s.trim().is_empty()),
                    description_dari: if matches!(lang, Language::Dari) {
                        description.clone().filter(|s| !s.trim().is_empty())
                    } else {
                        None
                    },
                    original_message_id: None,
                    original_text: if source_text.trim().is_empty() {
                        params.source_text.clone()
                    } else {
                        Some(source_text.to_string())
                    },
                    transaction_date: txn_date,
                    shamsi_date_text: None,
                };
                let transaction = self
                    .finance
                    .create_transaction(&user_id, input, Some(idempotency_key))
                    .await?;
                let summary = crate::formatting::format_transaction_draft_confirmation(
                    amount,
                    &currency,
                    &txn_type,
                    description.as_deref(),
                    paid_to,
                    paid_by,
                    project,
                    txn_date,
                    lang,
                );
                let txn_id = transaction.id.to_string();
                let reply_markup = serde_json::json!({
                    "inline_keyboard": [
                        [{"text": "✅ تایید", "callback_data": format!("confirm_txn:{}", txn_id)}],
                        [{"text": "❌ لغو", "callback_data": format!("cancel_txn:{}", txn_id)}],
                        [{"text": "📋 بررسی", "callback_data": format!("review_txn:{}", txn_id)}]
                    ]
                });
                let text = if matches!(lang, Language::Dari) {
                    format!("پیش‌نویس معامله ایجاد شد:\n{}\n\nآیا تایید می‌کنید؟", summary)
                } else {
                    format!("Draft transaction created:\n{}\n\nConfirm it?", summary)
                };
                Ok(StructuredResult {
                    status: "success".to_string(),
                    operation: "expense_create".to_string(),
                    message: Some(text),
                    data: Value::Null,
                    transaction_id: Some(txn_id),
                    execution_mode: cmd.execution_mode,
                    requires_confirmation: true,
                    confirmation_prompt: None,
                    clarification_question: None,
                    reply_markup: Some(reply_markup),
                })
            }
            (Domain::Inventory, Action::List) => {
                if intent == UserIntent::InventoryList {
                    // handle_inventory_list logic
                    let filter = yakassist_finance::models::InventoryFilter {
                        search: None,
                        category: params.category.clone(),
                        low_stock_only: params.low_stock,
                        limit: params.limit.unwrap_or(100).clamp(1, 100),
                        offset: 0,
                    };
                    let items = match self.finance.list_inventory(&user_id, &filter).await {
                        Ok(v) => v,
                        Err(err) => {
                            tracing::error!(error = %err, "inventory list query failed");
                            let text = if matches!(lang, Language::Dari) {
                                "جستجوی موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                            } else {
                                "The inventory lookup failed. Please try again."
                            };
                            return Ok(StructuredResult::success(
                                "inventory_list",
                                text.to_string(),
                            ));
                        }
                    };
                    let summary = match self.finance.inventory_summary(&user_id, &filter).await {
                        Ok(s) => s,
                        Err(err) => {
                            tracing::error!(error = %err, "inventory summary query failed");
                            let text = if matches!(lang, Language::Dari) {
                                "محاسبه موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                            } else {
                                "The inventory summary failed. Please try again."
                            };
                            return Ok(StructuredResult::success(
                                "inventory_list",
                                text.to_string(),
                            ));
                        }
                    };
                    if summary.item_count == 0 {
                        let text = if matches!(lang, Language::Dari) {
                            "هیچ قلمی در انبار ثبت نشده است. برای افزودن بگویید: «۵۰ کانتینر روغن موتور ۲۵ لیتری را به انبار اضافه کن»."
                        } else {
                            "No inventory items are registered yet. To add some, say: \"add 50 containers of Engine Oil 25L to inventory\"."
                        };
                        return Ok(StructuredResult::success(
                            "inventory_list",
                            text.to_string(),
                        ));
                    }
                    let text = crate::formatting::format_inventory_list(
                        &items,
                        &summary,
                        params.low_stock,
                        lang,
                    );
                    Ok(StructuredResult::success("inventory_list", text))
                } else {
                    // handle_inventory_query logic
                    let filter = crate::message_processor::inventory_filter(params);
                    let items = match self.finance.list_inventory(&user_id, &filter).await {
                        Ok(items) => items,
                        Err(err) => {
                            tracing::error!(error = %err, "inventory list query failed");
                            let text = if matches!(lang, Language::Dari) {
                                "جستجوی موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                            } else {
                                "The inventory lookup failed. Please try again."
                            };
                            return Ok(StructuredResult::success(
                                "inventory_query",
                                text.to_string(),
                            ));
                        }
                    };
                    let summary = match self.finance.inventory_summary(&user_id, &filter).await {
                        Ok(summary) => summary,
                        Err(err) => {
                            tracing::error!(error = %err, "inventory summary query failed");
                            let text = if matches!(lang, Language::Dari) {
                                "محاسبه موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                            } else {
                                "The inventory summary failed. Please try again."
                            };
                            return Ok(StructuredResult::success(
                                "inventory_query",
                                text.to_string(),
                            ));
                        }
                    };
                    let wants_summary = params.low_stock && params.item_name.is_none();
                    let text = if wants_summary {
                        crate::formatting::format_inventory_summary(&summary, lang)
                    } else if items.is_empty() {
                        let total_registered =
                            if filter.search.is_some() || filter.category.is_some() {
                                self.finance
                                    .inventory_summary(
                                        &user_id,
                                        &yakassist_finance::models::InventoryFilter::default(),
                                    )
                                    .await
                                    .map(|s| s.item_count)
                                    .unwrap_or(0)
                            } else {
                                summary.item_count
                            };
                        if total_registered == 0 {
                            if matches!(lang, Language::Dari) {
                                "هیچ قلمی در انبار ثبت نشده است. برای افزودن بگویید: «۵۰ کانتینر روغن موتور ۲۵ لیتری را به انبار اضافه کن».".to_string()
                            } else {
                                "No inventory items are registered yet. To add some, say: \"add 50 containers of Engine Oil 25L to inventory\".".to_string()
                            }
                        } else {
                            if matches!(lang, Language::Dari) {
                                format!(
                                    "هیچ قلمی با این جستجو مطابقت نداشت ({} قلم ثبت شده است).",
                                    total_registered
                                )
                            } else {
                                format!(
                                    "No items matched that query ({} registered in total).",
                                    total_registered
                                )
                            }
                        }
                    } else {
                        crate::formatting::format_inventory_list(
                            &items,
                            &summary,
                            params.low_stock,
                            lang,
                        )
                    };
                    // fix placeholder above by not using decimal? Use total_registered directly.
                    let _ = text;
                    // Recompute cleanly to avoid broken placeholder:
                    let text = if wants_summary {
                        crate::formatting::format_inventory_summary(&summary, lang)
                    } else if items.is_empty() {
                        let total_registered =
                            if filter.search.is_some() || filter.category.is_some() {
                                self.finance
                                    .inventory_summary(
                                        &user_id,
                                        &yakassist_finance::models::InventoryFilter::default(),
                                    )
                                    .await
                                    .map(|s| s.item_count)
                                    .unwrap_or(0)
                            } else {
                                summary.item_count
                            };
                        if total_registered == 0 {
                            if matches!(lang, Language::Dari) {
                                "هیچ قلمی در انبار ثبت نشده است. برای افزودن بگویید: «۵۰ کانتینر روغن موتور ۲۵ لیتری را به انبار اضافه کن».".to_string()
                            } else {
                                "No inventory items are registered yet. To add some, say: \"add 50 containers of Engine Oil 25L to inventory\".".to_string()
                            }
                        } else if matches!(lang, Language::Dari) {
                            format!(
                                "هیچ قلمی با این جستجو مطابقت نداشت ({} قلم ثبت شده است).",
                                total_registered
                            )
                        } else {
                            format!(
                                "No items matched that query ({} registered in total).",
                                total_registered
                            )
                        }
                    } else {
                        crate::formatting::format_inventory_list(
                            &items,
                            &summary,
                            params.low_stock,
                            lang,
                        )
                    };
                    Ok(StructuredResult::success("inventory_query", text))
                }
            }
            (Domain::Inventory, Action::SalesReport) => {
                // Read-only sales report: quantities sold and revenue, never a
                // stock movement. Issues are excluded by the service query.
                let today = crate::dates::today_in_kabul();
                let range = params.date_range.resolve(today);
                let item_name = params
                    .item_name
                    .as_deref()
                    .or_else(|| {
                        cmd.payload
                            .get("item_name")
                            .and_then(|v| v.as_str())
                    })
                    .filter(|s| !s.trim().is_empty());
                let report = self
                    .finance
                    .inventory_sales_report(&user_id, item_name, range.from, range.to)
                    .await?;
                let metric = params
                    .report_metric
                    .as_deref()
                    .or_else(|| {
                        cmd.payload
                            .get("report_metric")
                            .and_then(|v| v.as_str())
                    })
                    .unwrap_or("summary");
                let text = crate::formatting::format_inventory_sales_report(
                    &report,
                    metric,
                    &params.date_range,
                    today,
                    lang,
                );
                Ok(StructuredResult::success("inventory_sales_report", text))
            }
            (Domain::Inventory, Action::Movements) => {
                // Read-only movement report. Issues stay issues; they are
                // never reported as sales. An explicit movement type (e.g.
                // "how much did we issue?") produces a single-type report;
                // otherwise every movement kind is aggregated and shown
                // side by side with its transaction count.
                let today = crate::dates::today_in_kabul();
                let range = params.date_range.resolve(today);
                let item_name = params
                    .item_name
                    .as_deref()
                    .or_else(|| {
                        cmd.payload
                            .get("item_name")
                            .and_then(|v| v.as_str())
                    })
                    .filter(|s| !s.trim().is_empty());
                let explicit_type = params
                    .transaction_type
                    .as_deref()
                    .or_else(|| {
                        cmd.payload
                            .get("transaction_type")
                            .and_then(|v| v.as_str())
                    })
                    .filter(|t| !t.is_empty() && !t.starts_with("__") && *t != "all");
                match explicit_type {
                    Some(movement_type) => {
                        let totals = self
                            .finance
                            .inventory_movement_totals(
                                &user_id,
                                item_name,
                                movement_type,
                                range.from,
                                range.to,
                            )
                            .await?;
                        let text = crate::formatting::format_inventory_movement_report(
                            &totals,
                            movement_type,
                            item_name,
                            &params.date_range,
                            today,
                            lang,
                        );
                        Ok(StructuredResult::success("inventory_movement_report", text))
                    }
                    None => {
                        let lines = self
                            .finance
                            .inventory_movement_report(
                                &user_id,
                                item_name,
                                None,
                                range.from,
                                range.to,
                            )
                            .await?;
                        let text = crate::formatting::format_inventory_movements(
                            &lines,
                            item_name,
                            &params.date_range,
                            today,
                            lang,
                        );
                        Ok(StructuredResult::success("inventory_movement_report", text))
                    }
                }
            }
            (Domain::Inventory, Action::UpdatePrices) => {
                // Controlled price update. The service re-checks the
                // inventory/adjust permission and refuses negative values.
                use crate::command::payload_decimal;

                let name = cmd
                    .payload
                    .get("item_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let unit_cost = payload_decimal(cmd.payload.get("unit_cost"));
                let selling_price = payload_decimal(cmd.payload.get("selling_price"));

                if name.is_empty() {
                    let msg = if matches!(lang, Language::Dari) {
                        "لطفاً نام قلم را بنویسید.".to_string()
                    } else {
                        "Please include the item name.".to_string()
                    };
                    return Ok(StructuredResult::clarification(msg));
                }
                if unit_cost.is_none() && selling_price.is_none() {
                    let msg = if matches!(lang, Language::Dari) {
                        "لطفاً قیمت خرید یا قیمت فروش را بنویسید.".to_string()
                    } else {
                        "Please include a cost price or a selling price.".to_string()
                    };
                    return Ok(StructuredResult::clarification(msg));
                }

                let item = self
                    .finance
                    .find_inventory_by_name(&user_id, &name)
                    .await?
                    .ok_or_else(|| {
                        yakassist_core::AppError::new(
                            yakassist_core::ErrorCode::NotFound,
                            if matches!(lang, Language::Dari) {
                                format!("قلم «{}» یافت نشد.", name)
                            } else {
                                format!("Item '{}' not found.", name)
                            },
                        )
                    })?;

                let updated = self
                    .finance
                    .update_inventory_prices(&user_id, item.id, unit_cost, selling_price)
                    .await?;
                let text =
                    crate::formatting::format_inventory_price_updated(&updated, lang);
                Ok(StructuredResult::success("inventory_price_update", text))
            }
            (Domain::Inventory, Action::ArchiveItem) => {
                let position = cmd.payload.get("position").and_then(|v| v.as_i64());
                let item_name = cmd.payload.get("item_name").and_then(|v| v.as_str());
                let item = match self
                    .resolve_lifecycle_item(&user_id, position, item_name, false, lang)
                    .await?
                {
                    Ok(item) => item,
                    Err(r) => return Ok(r),
                };
                if item.status == "archived" {
                    let text = if matches!(lang, Language::English) {
                        format!("'{}' is already archived.", item.name)
                    } else {
                        format!("«{}» قبلاً بایگانی شده است.", item.name)
                    };
                    return Ok(StructuredResult::success("inventory_archive", text));
                }
                if item.current_stock > rust_decimal::Decimal::ZERO {
                    let text = if matches!(lang, Language::English) {
                        format!(
                            "Cannot archive '{}': it still has {} {} in stock. Issue, sell or adjust the stock to zero first.",
                            item.name,
                            crate::formatting::decimal(item.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        )
                    } else {
                        format!(
                            "بایگانی «{}» ممکن نیست: هنوز {} {} در موجودی است. ابتدا موجودی را اخراج، فروش یا صفر کنید.",
                            item.name,
                            crate::formatting::decimal(item.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        )
                    };
                    return Ok(StructuredResult::failure("inventory_archive", text));
                }
                let item_id = item.id.to_string();
                let prompt = crate::formatting::format_inventory_lifecycle_confirm(&item, "archive", lang);
                let mut r = StructuredResult::confirmation(prompt.clone());
                r.message = Some(prompt);
                r.data = serde_json::json!({"item_id": item_id, "action": "archive"});
                r.reply_markup = Some(serde_json::json!({
                    "inline_keyboard": [[
                        {"text": if matches!(lang, Language::Dari) { "✅ تایید بایگانی" } else { "✅ Confirm archive" },
                         "callback_data": format!("confirm_archive:{item_id}")},
                        {"text": if matches!(lang, Language::Dari) { "❌ لغو" } else { "❌ Cancel" },
                         "callback_data": format!("cancel_archive:{item_id}")}
                    ]]
                }));
                Ok(r)
            }
            (Domain::Inventory, Action::DeleteItem) => {
                let position = cmd.payload.get("position").and_then(|v| v.as_i64());
                let item_name = cmd.payload.get("item_name").and_then(|v| v.as_str());
                let item = match self
                    .resolve_lifecycle_item(&user_id, position, item_name, false, lang)
                    .await?
                {
                    Ok(item) => item,
                    Err(r) => return Ok(r),
                };
                if item.current_stock > rust_decimal::Decimal::ZERO {
                    let text = if matches!(lang, Language::English) {
                        format!(
                            "Cannot delete '{}': it still has {} {} in stock.",
                            item.name,
                            crate::formatting::decimal(item.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        )
                    } else {
                        format!(
                            "حذف «{}» ممکن نیست: هنوز {} {} در موجودی است.",
                            item.name,
                            crate::formatting::decimal(item.current_stock, lang),
                            crate::formatting::unit_label(&item.unit, lang)
                        )
                    };
                    return Ok(StructuredResult::failure("inventory_delete", text));
                }
                let history = self.finance.inventory_movement_count(item.id).await?;
                if history > 0 {
                    let text = if matches!(lang, Language::English) {
                        format!(
                            "Cannot permanently delete '{}': it has {history} movement record(s). Archive it instead so its history is preserved.",
                            item.name
                        )
                    } else {
                        format!(
                            "حذف دائمی «{}» ممکن نیست: {history} سابقهٔ حرکت دارد. به‌جای حذف، آن را بایگانی کنید تا تاریخچه حفظ شود.",
                            item.name
                        )
                    };
                    let mut r = StructuredResult::failure("inventory_delete", text);
                    // Flag the archive suggestion so the message processor can
                    // store a chat-scoped pending suggestion. A follow-up like
                    // "ok archive it" then resolves against this exact item.
                    r.data = serde_json::json!({
                        "suggest_archive": true,
                        "item_id": item.id.to_string(),
                        "item_name": item.name.clone(),
                    });
                    return Ok(r);
                }
                let item_id = item.id.to_string();
                let prompt = crate::formatting::format_inventory_lifecycle_confirm(&item, "delete", lang);
                let mut r = StructuredResult::confirmation(prompt.clone());
                r.message = Some(prompt);
                r.data = serde_json::json!({"item_id": item_id, "action": "delete"});
                r.reply_markup = Some(serde_json::json!({
                    "inline_keyboard": [[
                        {"text": if matches!(lang, Language::Dari) { "✅ تایید حذف" } else { "✅ Confirm delete" },
                         "callback_data": format!("confirm_delete:{item_id}")},
                        {"text": if matches!(lang, Language::Dari) { "❌ لغو" } else { "❌ Cancel" },
                         "callback_data": format!("cancel_delete:{item_id}")}
                    ]]
                }));
                Ok(r)
            }
            (Domain::Inventory, Action::RestoreItem) => {
                let position = cmd.payload.get("position").and_then(|v| v.as_i64());
                let item_name = cmd.payload.get("item_name").and_then(|v| v.as_str());
                let item = match self
                    .resolve_lifecycle_item(&user_id, position, item_name, true, lang)
                    .await?
                {
                    Ok(item) => item,
                    Err(r) => return Ok(r),
                };
                if item.status == "active" {
                    let text = if matches!(lang, Language::English) {
                        format!("'{}' is already active.", item.name)
                    } else {
                        format!("«{}» قبلاً فعال است.", item.name)
                    };
                    return Ok(StructuredResult::success("inventory_restore", text));
                }
                let item_id = item.id.to_string();
                let prompt = crate::formatting::format_inventory_lifecycle_confirm(&item, "restore", lang);
                let mut r = StructuredResult::confirmation(prompt.clone());
                r.message = Some(prompt);
                r.data = serde_json::json!({"item_id": item_id, "action": "restore"});
                r.reply_markup = Some(serde_json::json!({
                    "inline_keyboard": [[
                        {"text": if matches!(lang, Language::Dari) { "✅ تایید بازگردانی" } else { "✅ Confirm restore" },
                         "callback_data": format!("confirm_restore:{item_id}")},
                        {"text": if matches!(lang, Language::Dari) { "❌ لغو" } else { "❌ Cancel" },
                         "callback_data": format!("cancel_restore:{item_id}")}
                    ]]
                }));
                Ok(r)
            }
            (Domain::Expense, Action::ListExpenses) => {
                let today = crate::dates::today_in_kabul();
                let range = params.date_range.resolve(today);
                let filter = crate::message_processor::expense_filter(params, range);
                let summary = self.finance.summarize_expenses(&user_id, &filter).await?;
                tracing::info!(
                    today = %today,
                    spec = ?params.date_range,
                    from = ?range.from,
                    to = ?range.to,
                    count = summary.count,
                    lang = ?lang,
                    "expense list date range resolved"
                );
                if intent == UserIntent::CombinedSummary {
                    let income = self.finance.summarize_income(&user_id, &filter).await?;
                    let text = crate::formatting::format_combined_summary(
                        &income, &summary, &params.date_range, range, today, lang,
                    );
                    Ok(StructuredResult::success("combined_summary", text))
                } else if intent == UserIntent::ExpenseSummary {
                    let text = crate::formatting::format_expense_summary(
                        &summary, &params.date_range, range, today, lang,
                    );
                    Ok(StructuredResult::success("expense_summary", text))
                } else {
                    let records = self.finance.list_expenses(&user_id, &filter).await?;
                    let text = crate::formatting::format_expense_list(
                        &records, &summary, &params.date_range, range, today, lang,
                    );
                    Ok(StructuredResult::success("expense_list", text))
                }
            }
            (Domain::Expense, Action::ListIncome) => {
                let today = crate::dates::today_in_kabul();
                let range = params.date_range.resolve(today);
                let filter = crate::message_processor::expense_filter(params, range);
                let summary = self.finance.summarize_income(&user_id, &filter).await?;
                if intent == UserIntent::IncomeSummary {
                    let text = crate::formatting::format_income_summary(
                        &summary, &params.date_range, range, today, lang,
                    );
                    Ok(StructuredResult::success("income_summary", text))
                } else {
                    let records = self.finance.list_income(&user_id, &filter).await?;
                    let text = crate::formatting::format_expense_list(
                        &records, &summary, &params.date_range, range, today, lang,
                    );
                    Ok(StructuredResult::success("income_list", text))
                }
            }
            (Domain::Expense, Action::SummarizeIncome) => {
                let today = crate::dates::today_in_kabul();
                let range = params.date_range.resolve(today);
                let filter = crate::message_processor::expense_filter(params, range);
                let summary = self.finance.summarize_income(&user_id, &filter).await?;
                let text = crate::formatting::format_income_summary(
                    &summary, &params.date_range, range, today, lang,
                );
                Ok(StructuredResult::success("income_summary", text))
            }
            (Domain::Memory, Action::SearchMemory) => {
                let query = params.query_text.as_deref().unwrap_or("");
                let results = self.memory.search(&user_id, query, Some(5)).await?;
                if results.is_empty() {
                    let text = if matches!(lang, Language::Dari) {
                        "یادآوری مطابق با این متن پیدا نشد."
                    } else {
                        "No matching memories found."
                    };
                    return Ok(StructuredResult::success("memory_search", text.to_string()));
                }
                let body = results.iter()
                    .map(|r| format!("• {} (record {})", r.original_text, r.id))
                    .collect::<Vec<_>>().join("\n");
                let text = if matches!(lang, Language::Dari) {
                    format!("یادآورهای پیدا شده:\n{}", body)
                } else {
                    format!("Found memories:\n{}", body)
                };
                Ok(StructuredResult::success("memory_search", text))
            }

            (Domain::Memory, Action::Store) => {
                let text_to_store = cmd
                    .payload
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if text_to_store.trim().is_empty() {
                    return Ok(StructuredResult::clarification(
                        "Please include what to remember.".to_string(),
                    ));
                }
                let record = self
                    .memory
                    .create(yakassist_memory::models::CreateMemoryRecord {
                        user_id: user_id.clone(),
                        category_id: None,
                        original_text: text_to_store,
                        language: lang,
                        comment: Some("Explicit save request".to_string()),
                        source_type: "telegram".to_string(),
                    })
                    .await?;
                let msg = if matches!(lang, Language::Dari) {
                    format!("ذخیره شد (یادآور شماره {}).", record.id)
                } else {
                    format!("Saved (record {}).", record.id)
                };
                Ok(StructuredResult::success("memory_store", msg))
            }
            (Domain::Admin, Action::AssignRole) => {
                let target_user_id = cmd
                    .payload
                    .get("target_user_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let new_role_str = cmd
                    .payload
                    .get("new_role")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if target_user_id.trim().is_empty() || new_role_str.trim().is_empty() {
                    return Ok(StructuredResult::clarification(
                        "Please include target user id and new role.".to_string(),
                    ));
                }
                let new_role = crate::permissions::Role::from_str(&new_role_str);
                crate::permissions::assign_role(&self.db, &user_id, &target_user_id, new_role).await?;
                let msg = if matches!(lang, Language::Dari) {
                    format!("نقش {} به {} تغییر یافت.", target_user_id, new_role.as_str())
                } else {
                    format!("Role of {} set to {}.", target_user_id, new_role.as_str())
                };
                Ok(StructuredResult::success("admin_assign_role", msg))
            }
            (Domain::Admin, Action::RecordExchangeRate) => {
                let from_str = cmd
                    .payload
                    .get("from_currency")
                    .and_then(|v| v.as_str())
                    .unwrap_or("AFN");
                let to_str = cmd
                    .payload
                    .get("to_currency")
                    .and_then(|v| v.as_str())
                    .unwrap_or("USD");
                let rate = crate::command::payload_decimal(cmd.payload.get("rate"))
                    .unwrap_or_default();
                if rate <= rust_decimal::Decimal::ZERO {
                    return Ok(StructuredResult::clarification(
                        "Please include a positive rate.".to_string(),
                    ));
                }
                let from = from_str.parse::<yakassist_core::Currency>().unwrap_or(yakassist_core::Currency::AFN);
                let to = to_str.parse::<yakassist_core::Currency>().unwrap_or(yakassist_core::Currency::USD);
                let today = crate::dates::today_in_kabul();
                let rec = self
                    .finance
                    .record_exchange_rate(&user_id, from, to, rate, None, today, "mid")
                    .await?;
                let msg = if matches!(lang, Language::Dari) {
                    format!(
                        "نرخ {} -> {} = {} ثبت شد.",
                        rec.from_currency, rec.to_currency, rec.rate
                    )
                } else {
                    format!(
                        "Exchange rate {} -> {} = {} recorded.",
                        rec.from_currency, rec.to_currency, rec.rate
                    )
                };
                Ok(StructuredResult::success("admin_record_exchange_rate", msg))
            }
            (Domain::Admin, Action::CreateAccount) => {
                let name = cmd
                    .payload
                    .get("account_name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let account_type = cmd
                    .payload
                    .get("account_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("cash")
                    .to_string();
                let currency_str = cmd
                    .payload
                    .get("from_currency")
                    .and_then(|v| v.as_str())
                    .unwrap_or("AFN");
                if name.trim().is_empty() {
                    return Ok(StructuredResult::clarification(
                        "Please include an account name.".to_string(),
                    ));
                }
                let currency = currency_str.parse::<yakassist_core::Currency>().unwrap_or(yakassist_core::Currency::AFN);
                let acct = self
                    .finance
                    .create_account(&user_id, &name, None, &account_type, currency)
                    .await?;
                let msg = if matches!(lang, Language::Dari) {
                    format!("حساب {} ({}) ایجاد شد.", acct.name, acct.currency)
                } else {
                    format!("Account {} ({}) created.", acct.name, acct.currency)
                };
                Ok(StructuredResult::success("admin_create_account", msg))
            }
            (Domain::General, Action::Help) => {
                let query = params.query_text.as_deref().unwrap_or("").to_lowercase();
                let context = if intent == UserIntent::InventoryHelp
                    || crate::intent::contains_any_for_help(
                        &query,
                        &[
                            "inventory", "stock", "warehouse", "انبار", "گدام", "موجودی", "کالا",
                            "جنس",
                        ],
                    )
                {
                    "inventory"
                } else if crate::intent::contains_any_for_help(
                    &query,
                    &["expense", "spending", "مصرف", "هزینه", "هزینې"],
                ) {
                    "expense"
                } else if crate::intent::contains_any_for_help(
                    &query,
                    &["employee", "staff", "کارکن", "کارمند"],
                ) {
                    "employee"
                } else if crate::intent::contains_any_for_help(
                    &query,
                    &["machinery", "machine", "ماشین", "موتر"],
                ) {
                    "machinery"
                } else {
                    "general"
                };
                Ok(StructuredResult::success(
                    "help",
                    crate::formatting::format_help(lang, context),
                ))
            }
            (Domain::General, Action::Chat) => {
                Ok(StructuredResult::success("chat", "OK".to_string()))
            }
            _ => Ok(StructuredResult::clarification(
                "This command is not yet enabled in the new engine.".to_string(),
            )),
        }
    }
}

/// Convert the date part of a message into the business timestamp stored on a
/// movement. Relative dates are resolved in Kabul time and stamped at local
/// noon so a date-only request cannot drift to another UTC day. Ranges,
/// months, and "all" are not single movements and therefore return `None`
/// (meaning "now").
fn occurred_at_from(spec: &DateRangeSpec) -> Option<chrono::DateTime<chrono::Utc>> {
    let today = crate::dates::today_in_kabul();
    let day = match spec {
        DateRangeSpec::Today => Some(today),
        DateRangeSpec::Yesterday => Some(today - chrono::Duration::days(1)),
        DateRangeSpec::Absolute { from, to } if from == to => Some(*from),
        _ => None,
    };
    day.and_then(crate::dates::kabul_noon_utc)
}

use sqlx::Row;
use sqlx::postgres::PgRow;
use std::convert::TryInto;
use yakassist_core::ExecutionMode;

#[cfg(test)]
mod db_tests {
    use super::*;
    use chrono::Duration;
    use std::sync::atomic::{AtomicI64, Ordering};
    use uuid::Uuid;
    use yakassist_core::RecordId;

    fn test_url() -> Option<String> {
        std::env::var("TEST_DATABASE_URL").ok()
    }

    async fn make_engine(url: &str) -> (sqlx::PgPool, CommandEngine) {
        let pool = sqlx::PgPool::connect(url).await.expect("connect test db");
        let engine = CommandEngine::new(pool.clone());
        (pool, engine)
    }

    fn unique_key() -> String {
        static N: AtomicI64 = AtomicI64::new(1);
        format!("stale-test-{}", N.fetch_add(1, Ordering::SeqCst))
    }

    #[tokio::test]
    async fn stale_processing_row_is_released_for_retry() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let (pool, engine) = make_engine(&url).await;
        let key = unique_key();

        // Create a parent agent_sessions row so the pending_commands FK is satisfied.
        let session_id = RecordId::new().as_uuid();
        let chat_id = format!("itest-chat-{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO agent_sessions (id, channel, channel_chat_id, authenticated_user_id, agent_profile, status, context)
             VALUES ($1, 'telegram', $2, 'itest-user', 'default', 'active', '{}')",
        )
        .bind(session_id)
        .bind(&chat_id)
        .execute(&pool)
        .await
        .expect("insert agent session");

        // Insert a processing row older than the staleness threshold.
        let now = chrono::Utc::now() - Duration::minutes(10);
        sqlx::query(
            "INSERT INTO pending_commands (session_id, request_id, idempotency_key, domain, action, payload, status, updated_at)
             VALUES ($1, $2, $3, 'expense', 'create', '{}', 'processing', $4)",
        )
        .bind(session_id)
        .bind(RecordId::new().as_uuid())
        .bind(&key)
        .bind(now)
        .execute(&pool)
        .await
        .expect("insert processing row");

        let released = engine
            .release_stale_processing(&key, Duration::minutes(5))
            .await
            .expect("release stale processing");
        assert!(released, "stale processing row must be released");

        // Row must now be failed, not processing, so a retry can proceed.
        let status: Option<(String,)> = sqlx::query_as(
            "SELECT status FROM pending_commands WHERE idempotency_key = $1",
        )
        .bind(&key)
        .fetch_optional(&pool)
        .await
        .expect("fetch status");
        assert_eq!(
            status.map(|(s,)| s),
            Some("failed".to_string()),
            "released row must be marked failed"
        );

        sqlx::query("DELETE FROM pending_commands WHERE idempotency_key = $1")
            .bind(&key)
            .execute(&pool)
            .await
            .ok();
    }

    #[tokio::test]
    async fn non_stale_processing_row_is_not_released() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let (pool, engine) = make_engine(&url).await;
        let key = unique_key();

        // Create a parent agent_sessions row so the pending_commands FK is satisfied.
        let session_id = RecordId::new().as_uuid();
        let chat_id = format!("itest-chat-{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO agent_sessions (id, channel, channel_chat_id, authenticated_user_id, agent_profile, status, context)
             VALUES ($1, 'telegram', $2, 'itest-user', 'default', 'active', '{}')",
        )
        .bind(session_id)
        .bind(&chat_id)
        .execute(&pool)
        .await
        .expect("insert agent session");

        // Insert a processing row updated just now (not stale).
        sqlx::query(
            "INSERT INTO pending_commands (session_id, request_id, idempotency_key, domain, action, payload, status, updated_at)
             VALUES ($1, $2, $3, 'expense', 'create', '{}', 'processing', NOW())",
        )
        .bind(session_id)
        .bind(RecordId::new().as_uuid())
        .bind(&key)
        .execute(&pool)
        .await
        .expect("insert processing row");

        let released = engine
            .release_stale_processing(&key, Duration::minutes(5))
            .await
            .expect("release stale processing");
        assert!(!released, "non-stale processing row must not be released");

        let status: Option<(String,)> = sqlx::query_as(
            "SELECT status FROM pending_commands WHERE idempotency_key = $1",
        )
        .bind(&key)
        .fetch_optional(&pool)
        .await
        .expect("fetch status");
        assert_eq!(
            status.map(|(s,)| s),
            Some("processing".to_string()),
            "non-stale row must remain processing"
        );

        sqlx::query("DELETE FROM pending_commands WHERE idempotency_key = $1")
            .bind(&key)
            .execute(&pool)
            .await
            .ok();
    }

    #[tokio::test]
    async fn concurrent_release_only_releases_once() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let (pool, engine) = make_engine(&url).await;
        let key = unique_key();

        let now = chrono::Utc::now() - Duration::minutes(10);
        // Create a parent agent_sessions row so the pending_commands FK is satisfied.
        let session_id = RecordId::new().as_uuid();
        let chat_id = format!("itest-chat-{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO agent_sessions (id, channel, channel_chat_id, authenticated_user_id, agent_profile, status, context)
             VALUES ($1, 'telegram', $2, 'itest-user', 'default', 'active', '{}')",
        )
        .bind(session_id)
        .bind(&chat_id)
        .execute(&pool)
        .await
        .expect("insert agent session");

        sqlx::query(
            "INSERT INTO pending_commands (session_id, request_id, idempotency_key, domain, action, payload, status, updated_at)
             VALUES ($1, $2, $3, 'expense', 'create', '{}', 'processing', $4)",
        )
        .bind(session_id)
        .bind(RecordId::new().as_uuid())
        .bind(&key)
        .bind(now)
        .execute(&pool)
        .await
        .expect("insert processing row");

        let e1 = engine.clone();
        let e2 = engine.clone();
        let k1 = key.clone();
        let k2 = key.clone();
        let (r1, r2) = tokio::join!(
            async move { e1.release_stale_processing(&k1, Duration::minutes(5)).await },
            async move { e2.release_stale_processing(&k2, Duration::minutes(5)).await },
        );
        let oks = [r1.expect("r1"), r2.expect("r2")];
        assert_eq!(
            oks.iter().filter(|x| **x).count(),
            1,
            "exactly one concurrent release must succeed (atomic conditional update)"
        );

        sqlx::query("DELETE FROM pending_commands WHERE idempotency_key = $1")
            .bind(&key)
            .execute(&pool)
            .await
            .ok();
    }

    #[tokio::test]
    async fn confirmation_replay_keeps_reply_markup_and_target() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let (pool, engine) = make_engine(&url).await;
        // Short numeric id: the idempotency key column is varchar(128).
        let uid = (9_800_000_000_i64
            + (Uuid::new_v4().as_u128() % 1_000_000_000) as i64)
            .to_string();
        let chat_id = format!("itest-chat-{}", Uuid::new_v4().simple());
        let reference = format!("TXN-{}", Uuid::new_v4().simple());

        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
            .bind(&uid)
            .execute(&pool)
            .await
            .expect("insert role");

        // A posted target for the reversal prompt to point at.
        sqlx::query(
            "INSERT INTO transactions (reference, user_id, transaction_type, amount, currency, status, transaction_date)
             VALUES ($1, $2, 'expense', 100, 'AFN', 'posted', CURRENT_DATE)",
        )
        .bind(&reference)
        .bind(&uid)
        .execute(&pool)
        .await
        .expect("insert posted transaction");

        let sessions = crate::session::SessionService::new(pool.clone());
        let session = sessions
            .resolve(
                yakassist_core::Channel::Telegram,
                &chat_id,
                &uid,
                Some(Language::English),
            )
            .await
            .expect("resolve session");

        let classified =
            crate::intent::classify("reverse last transaction", None, Language::English);
        let cmd = crate::parsers::build_normalized_command(
            &classified,
            Some(&session),
            ExecutionMode::DirectRust,
        );

        let first = engine
            .dispatch(
                &cmd,
                &session,
                None,
                Language::English,
                &classified.parameters,
                classified.intent,
            )
            .await
            .expect("first dispatch");
        assert_eq!(first.status, "confirmation");
        assert!(
            first.reply_markup.is_some(),
            "first request must offer buttons"
        );
        assert!(first.transaction_id.is_some());

        // A repeated delivery replays the stored command. It must return the
        // same confirmation interface, not a markup-less result.
        let second = engine
            .dispatch(
                &cmd,
                &session,
                None,
                Language::English,
                &classified.parameters,
                classified.intent,
            )
            .await
            .expect("replay dispatch");
        assert_eq!(second.status, "confirmation");
        assert_eq!(second.reply_markup, first.reply_markup);
        assert_eq!(second.transaction_id, first.transaction_id);

        let _ = sqlx::query("DELETE FROM pending_commands WHERE idempotency_key LIKE $1")
            .bind(format!("{}:%", uid))
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
            .bind(&chat_id)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM transactions WHERE user_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
    }

    #[tokio::test]
    async fn non_confirmation_replay_keeps_success_contract() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let (pool, engine) = make_engine(&url).await;
        let uid = (9_810_000_000_i64
            + (Uuid::new_v4().as_u128() % 1_000_000_000) as i64)
            .to_string();
        let chat_id = format!("itest-chat-{}", Uuid::new_v4().simple());

        // General chat routes to a plain success result.
        let sessions = crate::session::SessionService::new(pool.clone());
        let session = sessions
            .resolve(
                yakassist_core::Channel::Telegram,
                &chat_id,
                &uid,
                Some(Language::English),
            )
            .await
            .expect("resolve session");

        let classified = crate::intent::classify("hello", None, Language::English);
        assert_eq!(classified.intent, UserIntent::GeneralChat);
        let cmd = crate::parsers::build_normalized_command(
            &classified,
            Some(&session),
            ExecutionMode::DirectRust,
        );

        let first = engine
            .dispatch(
                &cmd,
                &session,
                None,
                Language::English,
                &classified.parameters,
                classified.intent,
            )
            .await
            .expect("first dispatch");
        assert_eq!(first.status, "success");
        assert_eq!(first.message.as_deref(), Some("OK"));

        // A repeated delivery replays the stored non-confirmation result. It
        // must keep the original success contract, not inherit confirmation
        // fields.
        let second = engine
            .dispatch(
                &cmd,
                &session,
                None,
                Language::English,
                &classified.parameters,
                classified.intent,
            )
            .await
            .expect("replay dispatch");
        assert_eq!(
            second.status, "success",
            "non-confirmation replay must stay a success"
        );
        assert_eq!(second.message.as_deref(), Some("OK"));
        assert!(!second.requires_confirmation);
        assert!(second.confirmation_prompt.is_none());
        assert!(second.reply_markup.is_none());
        assert!(second.transaction_id.is_none());
        // The stored shape for non-confirmations is unchanged.
        assert_eq!(
            second.data,
            serde_json::json!({"message": "OK", "status": "success"})
        );

        let _ = sqlx::query("DELETE FROM pending_commands WHERE idempotency_key LIKE $1")
            .bind(format!("{}:%", uid))
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
            .bind(&chat_id)
            .execute(&pool)
            .await;
    }
}

/// Canonicalize a unit token so singular and plural forms store identically
/// ("containers" -> "container", "لیتر" -> "liter").
fn normalize_unit(raw: &str) -> String {
    let trimmed = raw.trim();
    crate::intent::normalize_unit_token(trimmed).unwrap_or_else(|| {
        if trimmed.is_empty() {
            "piece".to_string()
        } else {
            trimmed.to_lowercase()
        }
    })
}

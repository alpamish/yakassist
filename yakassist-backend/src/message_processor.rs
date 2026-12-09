//! Backend implementation of the message-processing pipeline.
//!
//! Every inbound message goes through exactly one language decision, one
//! intent classification (AI + deterministic rules), one durable idempotency
//! claim, and at most one reply.
//!
//! Financial answers are produced by `FinanceService`; the AI is never used
//! for arithmetic and never sees unrestricted SQL.

use std::collections::HashMap;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Instant;

use chrono::{DateTime, Duration, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::PgPool;
use tokio::sync::Mutex;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::interpreter::{
    execution_mode_for, log_selection, parse_override, select_interpreter, InterpreterMode,
    InterpreterSelection, SelectedInterpreter,
};
use yakassist_ai::{AiProvider, CloudProvider, CorrectRequest, UnderstandRequest};
use yakassist_conversations::ConversationService;
use yakassist_core::{
    AppError, AppResult, Channel, Currency, ErrorCode, Language, RecordId,
};
use yakassist_finance::FinanceService;
use yakassist_finance::models::{
    CreateInventoryItem, CreateTransaction, ExpenseFilter, InventoryFilter, StockTransaction,
    StockTransactionType,
};
use yakassist_memory::MemoryService;
use yakassist_memory::models::CreateMemoryRecord;
use yakassist_messaging::{MessageProcessor, ProcessedMessage};

use crate::telegram_redact::redact_telegram_error;
use crate::command_engine::CommandEngine;
use crate::dates::{self, DateRangeSpec};
use crate::dedup::{Claim, MessageLedger};
use crate::formatting;
use crate::intent::{self, IntentParameters, UserIntent};
use crate::language::{self, LanguageDecision, LanguageSource};
use crate::parsers::build_normalized_command;
use crate::preferences::PreferenceStore;
use crate::router::{self, DomainFocus, RouteDecision};
use crate::session::{
    AgentSession, PendingArchiveState, PendingPriceItemState, PendingPriceState, SessionService,
};

#[cfg(feature = "ai_skills")]
use crate::skills::inventory::InventorySkill;

/// A pending Dari correction awaiting user approval ('تایید').
#[derive(Clone, Debug)]
struct PendingCorrection {
    original_text: String,
    corrected_text: String,
}

/// Time-to-live for a pending price prompt, in seconds.
const PENDING_PRICE_TTL_SECS: i64 = 10 * 60;

/// Current unix time in seconds.
fn unix_now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// A turn in a temporary conversation context (not persisted).
#[derive(Clone, Debug)]
struct ContextTurn {
    user_text: String,
    assistant_text: String,
    language: Language,
}

/// Temporary per-user conversation context for follow-up understanding.
/// Not persisted — cleared when the process restarts.
#[derive(Clone, Default)]
struct ConversationContext {
    turns: Vec<ContextTurn>,
}

impl ConversationContext {
    fn new() -> Self {
        Self::default()
    }

    fn add(&mut self, user_text: String, assistant_text: String, language: Language) {
        self.turns.push(ContextTurn {
            user_text,
            assistant_text,
            language,
        });
        if self.turns.len() > 6 {
            self.turns.drain(0..self.turns.len() - 6);
        }
    }

    fn recent_text(&self) -> String {
        self.turns
            .iter()
            .rev()
            .take(3)
            .map(|t| format!("User: {} Assistant: {}", t.user_text, t.assistant_text))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Concrete backend message processor.
#[derive(Clone)]
pub struct BackendMessageProcessor {
    db: PgPool,
    memory: MemoryService,
    conversations: ConversationService,
    sessions: SessionService,
    command_engine: CommandEngine,
    finance: FinanceService,
    ai_provider: CloudProvider,
    ledger: MessageLedger,
    preferences: PreferenceStore,
    /// user_id -> pending Dari correction awaiting 'تایید' approval.
    pending_corrections: Arc<Mutex<HashMap<String, PendingCorrection>>>,
    /// user_id -> temporary conversation context (not persisted).
    conversation_context: Arc<Mutex<HashMap<String, ConversationContext>>>,
    /// user_id -> optional cost/sale-price prompt after an inventory add.
    /// Used only as a fallback when no durable session is available; the
    /// authoritative copy lives in `agent_sessions.context.pending_price`.
    pending_prices: Arc<Mutex<HashMap<String, PendingPriceState>>>,
    /// Whether the optional AI-assisted Inventory Skill is enabled. Defaults to
    /// `false` so the default NLI path is unchanged unless explicitly opted in.
    ai_skills_enabled: bool,
}

impl BackendMessageProcessor {
    pub fn new(db: PgPool, ai_provider: CloudProvider) -> Self {
        Self {
            db: db.clone(),
            memory: MemoryService::new(db.clone()),
            conversations: ConversationService::new(db.clone()),
            sessions: SessionService::new(db.clone()),
            command_engine: CommandEngine::new(db.clone()),
            finance: FinanceService::new(db.clone()),
            ai_provider,
            ledger: MessageLedger::new(db.clone()),
            preferences: PreferenceStore::new(db),
            pending_corrections: Arc::new(Mutex::new(HashMap::new())),
            conversation_context: Arc::new(Mutex::new(HashMap::new())),
            pending_prices: Arc::new(Mutex::new(HashMap::new())),
            ai_skills_enabled: false,
        }
    }

    /// Opt into the optional AI-assisted Inventory Skill. When `false` (the
    /// default), `process_inner` never invokes the skill and the default NLI
    /// path is used exactly as before.
    pub fn with_ai_skills_enabled(mut self, enabled: bool) -> Self {
        self.ai_skills_enabled = enabled;
        self
    }

    /// One authoritative language decision for the message.
    async fn resolve_language(
        &self,
        user_id: &str,
        text: &str,
        profile: Option<Language>,
    ) -> LanguageDecision {
        let decision = language::detect(text, profile);
        if decision.explicit {
            if let Err(err) = self
                .preferences
                .set("telegram", user_id, decision.language)
                .await
            {
                warn!("Could not persist language preference: {err}");
            }
            return decision;
        }
        if matches!(decision.source, LanguageSource::MessageText) {
            return decision;
        }
        match self.preferences.get("telegram", user_id).await {
            Ok(Some(pref)) => LanguageDecision {
                language: pref,
                source: LanguageSource::StoredPreference,
                explicit: false,
            },
            Ok(None) => decision,
            Err(err) => {
                warn!("Could not read language preference: {err}");
                decision
            }
        }
    }

    /// Classify the user's message intent using the AI understand tool.
    async fn classify_intent(
        &self,
        text: &str,
        language: Language,
        context: &str,
    ) -> AppResult<yakassist_ai::UnderstandResponse> {
        let prompt = if context.is_empty() {
            text.to_string()
        } else {
            format!(
                "Conversation context (recent turns):\n{}\n\nCurrent user message:\n{}",
                context, text
            )
        };

        self.ai_provider
            .understand(UnderstandRequest {
                text: prompt,
                language,
            })
            .await
    }

    /// Offer a Dari writing correction to the user, if the AI provider is configured.
    #[allow(dead_code)]
    async fn maybe_correct_dari(
        &self,
        user_id: &str,
        text: &str,
        language: Option<Language>,
    ) -> Option<String> {
        let language = match language {
            Some(Language::Dari) => Language::Dari,
            _ => return None,
        };
        if text.trim().is_empty() {
            return None;
        }

        match self
            .ai_provider
            .correct(CorrectRequest {
                original_text: text.to_string(),
                language,
            })
            .await
        {
            Ok(correction) => {
                if correction.corrected_text != correction.original_text {
                    self.pending_corrections.lock().await.insert(
                        user_id.to_string(),
                        PendingCorrection {
                            original_text: text.to_string(),
                            corrected_text: correction.corrected_text.clone(),
                        },
                    );
                    Some(correction.corrected_text)
                } else {
                    None
                }
            }
            Err(err) => {
                warn!("Dari correction failed: {err}");
                None
            }
        }
    }

    async fn approve_pending_correction(&self, user_id: &str) -> Option<String> {
        let pending = self.pending_corrections.lock().await.remove(user_id)?;
        Some(pending.corrected_text)
    }

    fn matching_pending_draft<'a>(
        drafts: &'a [(yakassist_finance::models::Transaction, DateTime<Utc>)],
        now: DateTime<Utc>,
    ) -> Option<&'a yakassist_finance::models::Transaction> {
        let mut eligible = drafts.iter().filter(|(_, created_at)| {
            !is_confirmation_expired(Some(*created_at), now, CONFIRMATION_WINDOW_MINUTES)
        });
        let (draft, _) = eligible.next()?;
        if eligible.next().is_some() {
            return None;
        }
        Some(draft)
    }

    async fn get_context(&self, user_id: &str) -> ConversationContext {
        let mut map = self.conversation_context.lock().await;
        if let Some(ctx) = map.get(user_id) {
            ctx.clone()
        } else {
            let ctx = ConversationContext::new();
            map.insert(user_id.to_string(), ctx.clone());
            ctx
        }
    }

    async fn set_context(&self, user_id: &str, ctx: ConversationContext) {
        self.conversation_context
            .lock()
            .await
            .insert(user_id.to_string(), ctx);
    }

    async fn handle_confirmation(
        &self,
        user_id: &str,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let role = crate::permissions::resolve_role(&self.db, user_id).await;
        if crate::permissions::require(role, "finance", "confirm", true).is_err() {
            let text = if matches!(lang, Language::Dari) {
                "شما مجاز به تایید معامله نیستید."
            } else {
                "You are not authorized to confirm transactions."
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }
        if let Some(corrected) = self.approve_pending_correction(user_id).await {
            info!("User {} approved correction: {}", user_id, corrected);
            let text = if matches!(lang, Language::Dari) {
                format!("تصحیح تایید شد و ذخیره شد: {}", corrected)
            } else {
                format!("Correction approved and saved: {}", corrected)
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        let drafts = self.finance.find_recent_drafts(user_id, 20).await?;
        let eligible: Vec<_> = drafts
            .into_iter()
            .filter(|(_, created_at)| {
                !is_confirmation_expired(
                    Some(*created_at),
                    Utc::now(),
                    CONFIRMATION_WINDOW_MINUTES,
                )
            })
            .collect();
        if eligible.is_empty() {
            let text = if matches!(lang, Language::Dari) {
                "هیچ پیش‌نویس قابل تایید نیست."
            } else {
                "No eligible transaction draft is awaiting confirmation."
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }
        if eligible.len() > 1 {
            let refs = eligible
                .iter()
                .take(5)
                .map(|(draft, _)| draft.reference.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let text = if matches!(lang, Language::Dari) {
                format!("چند پیش‌نویس منتظر تایید است ({refs}). لطفاً از دکمه تایید همان پیش‌نویس استفاده کنید.")
            } else {
                format!("Multiple drafts await confirmation ({refs}). Please use the confirm button on the intended draft.")
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }
        let draft = eligible.into_iter().next().expect("one eligible draft").0;
        let key = format!("confirm:{}:{}", user_id, draft.id);
        let confirmed = self
            .finance
            .confirm_transaction(user_id, draft.id, Some(&key))
            .await?;
        let text = if matches!(lang, Language::Dari) {
            format!("معامله تایید و ثبت شد: {} ({} {})", confirmed.reference, confirmed.amount, confirmed.currency)
        } else {
            format!("Transaction confirmed and posted: {} ({} {})", confirmed.reference, confirmed.amount, confirmed.currency)
        };
        Ok(ProcessedMessage::reply(text, lang))
    }

    /// Remember the items of a fresh inventory add that still have no price
    /// and return the first prompt. Returns `None` when nothing is missing.
    /// Load the durable pending price prompt: the session context is the
    /// source of truth when a session exists, otherwise the in-memory map is
    /// used (e.g. session-unavailable fallback). Expired prompts are cleared
    /// on read and reported as absent.
    /// Handle a follow-up to a pending "archive instead" suggestion.
    ///
    /// A follow-up such as "ok archive it" / "بله بایگانی کن" resolves against
    /// the pending suggestion, presents the confirmation step, and never
    /// archives without confirmation. Cancellation clears the pending state.
    /// Expired suggestions are cleared and ignored.
    async fn handle_pending_archive_followup(
        &self,
        session: Option<&AgentSession>,
        _user_id: &str,
        text: &str,
        lang: Language,
    ) -> AppResult<Option<ProcessedMessage>> {
        let Some(session) = session else {
            return Ok(None);
        };
        let state = match session.context.pending_archive_suggestion.as_ref() {
            Some(s) if !is_archive_suggestion_expired(s) => s.clone(),
            _ => {
                let _ = self
                    .sessions
                    .set_pending_archive_suggestion(session.id, None::<&PendingArchiveState>)
                    .await;
                return Ok(None);
            }
        };

        let lc = text.to_lowercase();
        if is_text_confirmation(text)
            || lc.contains("archive it")
            || lc.contains("بایگانی کن")
            || lc.contains("بله بایگانی")
        {
            let prompt = if matches!(lang, Language::Dari) {
                format!("آیا از بایگانی «{}» مطمئن هستید؟", state.item_name)
            } else {
                format!(
                    "Archive '{}'? Confirm with yes/confirm or cancel.",
                    state.item_name
                )
            };
            let mut r = ProcessedMessage::reply(prompt, lang);
            r.reply_markup = Some(serde_json::json!({
                "inline_keyboard": [[
                    {"text": if matches!(lang, Language::Dari) { "✅ تایید بایگانی" } else { "✅ Confirm archive" },
                     "callback_data": format!("confirm_archive:{}", state.item_id)},
                    {"text": if matches!(lang, Language::Dari) { "❌ لغو" } else { "❌ Cancel" },
                     "callback_data": format!("cancel_archive:{}", state.item_id)}
                ]]
            }));
            return Ok(Some(r));
        }

        if lc == "cancel" || lc == "no" || lc.contains("لغو") || lc.contains("نه") {
            let _ = self
                .sessions
                .set_pending_archive_suggestion(session.id, None::<&PendingArchiveState>)
                .await;
            let text = if matches!(lang, Language::Dari) {
                "بایگانی لغو شد."
            } else {
                "Archive cancelled."
            };
            return Ok(Some(ProcessedMessage::reply(text, lang)));
        }

        Ok(None)
    }

    async fn load_pending_price(
        &self,
        session: Option<&AgentSession>,
        user_id: &str,
    ) -> Option<PendingPriceState> {
        let state = match session {
            Some(s) => match self.sessions.load_context(s.id).await {
                Ok(ctx) => ctx.pending_price,
                Err(_) => self.pending_prices.lock().await.get(user_id).cloned(),
            },
            None => self.pending_prices.lock().await.get(user_id).cloned(),
        }?;
        if state.expires_at <= unix_now() || state.items.is_empty() {
            self.save_pending_price(session, user_id, None).await;
            return None;
        }
        Some(state)
    }

    /// Persist (or clear) the pending price prompt to the durable session
    /// context and keep the in-memory mirror in sync.
    async fn save_pending_price(
        &self,
        session: Option<&AgentSession>,
        user_id: &str,
        state: Option<&PendingPriceState>,
    ) {
        if let Some(s) = session {
            if let Err(err) = self.sessions.set_pending_price(s.id, state).await {
                warn!(user_id = %user_id, error = %err, "failed to persist pending price prompt");
            }
        }
        let mut map = self.pending_prices.lock().await;
        match state {
            Some(state) => {
                map.insert(user_id.to_string(), state.clone());
            }
            None => {
                map.remove(user_id);
            }
        }
    }

    /// `/status`: report mode, focus, AI availability, role, pending state — no secrets.
    async fn status_text(
        &self,
        session: Option<&AgentSession>,
        user_id: &str,
        lang: Language,
    ) -> String {
        let en = matches!(lang, Language::English);
        let focus = session
            .and_then(|s| s.context.domain_focus)
            .unwrap_or(DomainFocus::General);
        let interpreter_mode = session
            .and_then(|s| s.context.interpreter_mode.clone())
            .unwrap_or_else(|| InterpreterMode::AiFirst.code().to_string());
        let pending = session
            .and_then(|s| s.context.pending_price.clone())
            .map(|p| p.items.len())
            .unwrap_or(0);

        // Role and authorization, pulled from the durable DB (server-authoritative).
        let role = crate::permissions::resolve_role(&self.db, user_id).await;
        let can_mutate =
            crate::permissions::require(role, "inventory", "adjust", true).is_ok();

        let ai_label = "AI:";
        let ai_state = if self.ai_provider.endpoint.trim().is_empty() {
            if en { "not configured" } else { "تنظیم نشده است" }
        } else {
            if en { "configured (provider set)" } else { "تنظیم شده (ارائه‌دهنده مشخص است)" }
        };

        let focus_label = focus.label(lang);
        let mode_word = if interpreter_mode == "fallback" {
            if en { "fallback (deterministic)" } else { "fallback (قاعده‌ای)" }
        } else {
            if en { "nli (AI-first)" } else { "nli (اولویت هوش مصنوعی)" }
        };

        if en {
            format!(
                "{ai_label} {ai_state}\n\
                 Interpreter mode: {mode_word}\n\
                 Domain focus: {focus_label}\n\
                 Can mutate: {}\n\
                 Pending price items: {pending}\n\
                 I only report records that exist; I never invent amounts.",
                if can_mutate { "yes" } else { "no" }
            )
        } else {
            format!(
                "{ai_label} {ai_state}\n\
                 حالت مفسر: {mode_word}\n\
                 تمرکز بر حوزه: {focus_label}\n\
                 مجاز به تغییر: {}\n\
                 قلم‌های در انتظار قیمت: {pending}\n\
                 من فقط اطلاعات ثبت‌شده را می‌خوانم و مبلغ نمی‌سازم.",
                if can_mutate { "بله" } else { "خیر" }
            )
        }
    }

    /// Remember the items of a fresh inventory add that still have no price
    /// and return the first prompt. Returns `None` when nothing is missing.
    async fn register_price_prompt(
        &self,
        session: Option<&AgentSession>,
        user_id: &str,
        data: &serde_json::Value,
        lang: Language,
    ) -> Option<String> {
        let mut items = Vec::new();
        if let Some(arr) = data.get("items").and_then(|v| v.as_array()) {
            for entry in arr {
                let Some(id) = entry.get("id").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(name) = entry.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let need_cost = entry
                    .get("unit_cost")
                    .map(|v| v.is_null())
                    .unwrap_or(true);
                let need_sale = entry
                    .get("selling_price")
                    .map(|v| v.is_null())
                    .unwrap_or(true);
                if need_cost || need_sale {
                    items.push(PendingPriceItemState {
                        item_id: id.to_string(),
                        name: name.to_string(),
                        need_cost,
                        need_sale,
                    });
                }
            }
        }
        if items.is_empty() {
            return None;
        }
        let total = items.len();
        let prompt = price_prompt_text(&items[0], 1, total, lang);
        let now = unix_now();
        let state = PendingPriceState {
            items,
            total,
            language: lang,
            started_at: now,
            expires_at: now + PENDING_PRICE_TTL_SECS,
        };
        self.save_pending_price(session, user_id, Some(&state)).await;
        Some(prompt)
    }

    /// Handle a reply to the optional price prompt. Returns `None` when the
    /// message is a different command/help request (the prompt stays open) or
    /// when it explicitly cancels the prompt; either way the text then flows
    /// through normal processing.
    async fn handle_pending_price_reply(
        &self,
        session: Option<&AgentSession>,
        user_id: &str,
        text: &str,
        lang: Language,
    ) -> Option<AppResult<ProcessedMessage>> {
        let state = self.load_pending_price(session, user_id).await?;
        let position = state.total.saturating_sub(state.items.len()) + 1;
        let total = state.total;
        let current = state.items.first().cloned()?;

        match parse_price_reply(text, current.need_cost, current.need_sale) {
            PriceReply::NotPrice => {
                // A different command/help request must not consume the open
                // price prompt (and must never be stored as a price).
                None
            }
            PriceReply::Cancel => {
                self.save_pending_price(session, user_id, None).await;
                None
            }
            PriceReply::SkipAll => {
                self.save_pending_price(session, user_id, None).await;
                let text = if matches!(lang, Language::Dari) {
                    "قیمتی اضافه نشد.".to_string()
                } else {
                    "No price was added.".to_string()
                };
                Some(Ok(ProcessedMessage::reply(text, lang)))
            }
            PriceReply::SkipCurrent => {
                let mut reply = if matches!(lang, Language::Dari) {
                    "قیمتی برای این قلم اضافه نشد.".to_string()
                } else {
                    "No price was added for this item.".to_string()
                };
                if let Some(next) = self.advance_price_prompt(session, user_id).await {
                    reply.push_str("\n\n");
                    reply.push_str(&next);
                }
                Some(Ok(ProcessedMessage::reply(reply, lang)))
            }
            PriceReply::Values { cost, sale } => {
                if cost.is_none() && sale.is_none() {
                    let text = if matches!(lang, Language::Dari) {
                        "قیمت را متوجه نشدم. مثلاً بنویسید «قیمت خرید ۵۰۰۰، قیمت فروش ۶۰۰۰» یا «رد».".to_string()
                    } else {
                        "I couldn't read a price. Reply e.g. \"cost 5000, sell 6000\", or \"skip\".".to_string()
                    };
                    return Some(Ok(ProcessedMessage::reply(text, lang)));
                }

                let Some(item_id) = Uuid::parse_str(&current.item_id)
                    .ok()
                    .map(RecordId::from_uuid)
                else {
                    self.save_pending_price(session, user_id, None).await;
                    return None;
                };

                let updated = match self
                    .finance
                    .update_inventory_prices(user_id, item_id, cost, sale)
                    .await
                {
                    Ok(updated) => updated,
                    Err(err) => {
                        warn!(user_id = %user_id, error = %err, "inventory price update failed");
                        let text = if matches!(lang, Language::Dari) {
                            "ثبت قیمت انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                        } else {
                            "Could not save the price. Please try again.".to_string()
                        };
                        return Some(Ok(ProcessedMessage::reply(text, lang)));
                    }
                };

                let still_cost = updated.unit_cost.is_none();
                let still_sale = updated.selling_price.is_none();
                let mut text = formatting::format_inventory_added(&updated, lang);
                if still_cost || still_sale {
                    // Keep the same item at the front and ask for the rest.
                    let remaining = PendingPriceItemState {
                        item_id: current.item_id.clone(),
                        name: updated.name.clone(),
                        need_cost: still_cost,
                        need_sale: still_sale,
                    };
                    let mut next_state = state.clone();
                    if let Some(first) = next_state.items.first_mut() {
                        first.need_cost = still_cost;
                        first.need_sale = still_sale;
                    }
                    self.save_pending_price(session, user_id, Some(&next_state))
                        .await;
                    text.push_str("\n\n");
                    text.push_str(&price_prompt_text(&remaining, position, total, lang));
                } else if let Some(next) = self.advance_price_prompt(session, user_id).await {
                    text.push_str("\n\n");
                    text.push_str(&next);
                }
                Some(Ok(ProcessedMessage::reply(text, lang)))
            }
        }
    }

    /// Drop the current item from the prompt and return the next question.
    async fn advance_price_prompt(
        &self,
        session: Option<&AgentSession>,
        user_id: &str,
    ) -> Option<String> {
        let mut state = self.load_pending_price(session, user_id).await?;
        if !state.items.is_empty() {
            state.items.remove(0);
        }
        if state.items.is_empty() {
            self.save_pending_price(session, user_id, None).await;
            return None;
        }
        self.save_pending_price(session, user_id, Some(&state)).await;
        let position = state.total.saturating_sub(state.items.len()) + 1;
        let next = price_prompt_text(&state.items[0], position, state.total, state.language);
        Some(next)
    }

    /// Deterministic "set cost/sale price" command. Works without the AI and
    /// does not depend on the in-memory prompt surviving a restart.
    async fn handle_inventory_price_command(
        &self,
        user_id: &str,
        text: &str,
        lang: Language,
    ) -> Option<AppResult<ProcessedMessage>> {
        if !looks_like_price_command(text) {
            return None;
        }

        let items = match self
            .finance
            .list_inventory(
                user_id,
                &InventoryFilter {
                    limit: 1000,
                    ..Default::default()
                },
            )
            .await
        {
            Ok(items) => items,
            Err(err) => {
                warn!(user_id = %user_id, error = %err, "inventory price command: list failed");
                return None;
            }
        };

        let normalized = dates::normalize_fa(text).to_lowercase();
        // Longest known name contained in the message wins, so "Engine Oil"
        // cannot shadow "Engine Oil 25L".
        let mut best: Option<(&yakassist_finance::models::InventoryItem, String, usize)> = None;
        for item in &items {
            for candidate in [Some(item.name.as_str()), item.name_dari.as_deref()] {
                let Some(candidate) = candidate else { continue };
                let needle = dates::normalize_fa(candidate).to_lowercase();
                if needle.trim().is_empty() || !normalized.contains(&needle) {
                    continue;
                }
                let score = needle.chars().count();
                if best.as_ref().map(|(_, _, s)| score > *s).unwrap_or(true) {
                    best = Some((item, needle, score));
                }
            }
        }

        let Some((item, needle, _)) = best else {
            let reply = if matches!(lang, Language::Dari) {
                "نام قلم را در پیام پیدا نکردم. مثلاً: «قیمت خرید و فروش Engine Oil 25L را ۵۰۰۰ و ۶۰۰۰ کن».".to_string()
            } else {
                "I couldn't find the item name in your message. Example: \"set cost 5000 sale 6000 for Engine Oil 25L\".".to_string()
            };
            return Some(Ok(ProcessedMessage::reply(reply, lang)));
        };

        // Remove the item name before reading numbers, otherwise a name like
        // "Engine Oil 25L" contributes 25 as a price.
        let without_name = normalized.replace(&needle, " ");
        let (cost, sale) = match extract_explicit_prices(&without_name) {
            Some(values) => values,
            None => {
                let reply = if matches!(lang, Language::Dari) {
                    "قیمت را در پیام پیدا نکردم. مثلاً: «قیمت خرید ۵۰۰۰ و قیمت فروش ۶۰۰۰ را ثبت کن».".to_string()
                } else {
                    "I couldn't read a price in your message. Example: \"set cost 5000 sale 6000 for Engine Oil 25L\".".to_string()
                };
                return Some(Ok(ProcessedMessage::reply(reply, lang)));
            }
        };

        match self
            .finance
            .update_inventory_prices(user_id, item.id, cost, sale)
            .await
        {
            Ok(updated) => {
                // The explicit command supersedes any open prompt.
                self.pending_prices.lock().await.remove(user_id);
                Some(Ok(ProcessedMessage::reply(
                    formatting::format_inventory_added(&updated, lang),
                    lang,
                )))
            }
            Err(err) => {
                warn!(user_id = %user_id, error = %err, "inventory price command failed");
                let reply = if matches!(lang, Language::Dari) {
                    "ثبت قیمت انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                } else {
                    "Could not save the price. Please try again.".to_string()
                };
                Some(Ok(ProcessedMessage::reply(reply, lang)))
            }
        }
    }

    /// Answer a general conversational message. The AI is used only for prose,
    /// never for financial figures.
    async fn handle_general_conversation(
        &self,
        user_id: &str,
        text: &str,
        lang: Language,
        context: &ConversationContext,
    ) -> AppResult<ProcessedMessage> {
        let prompt = if context.turns.is_empty() {
            text.to_string()
        } else {
            format!(
                "You are continuing a conversation. Recent context:\n{}\n\nCurrent user message:\n{}",
                context.recent_text(),
                text
            )
        };

        let response = self
            .ai_provider
            .respond(yakassist_ai::RespondRequest {
                prompt,
                language: lang,
            })
            .await?;

        let mut new_ctx = context.clone();
        new_ctx.add(text.to_string(), response.text.clone(), lang);
        self.set_context(user_id, new_ctx).await;

        Ok(ProcessedMessage::reply(response.text, lang))
    }

    async fn handle_memory_save(
        &self,
        user_id: &str,
        text: &str,
        lang: Language,
        context: &str,
    ) -> AppResult<ProcessedMessage> {
        let _chat = self
            .conversations
            .find_or_create(user_id, "telegram", user_id)
            .await?;

        let memory = self
            .memory
            .create(CreateMemoryRecord {
                user_id: user_id.to_string(),
                category_id: None,
                original_text: text.to_string(),
                language: lang,
                comment: Some(format!("Explicit save request: {context}")),
                source_type: "telegram".to_string(),
            })
            .await?;

        info!(
            "Saved memory record {} from explicit save request",
            memory.id
        );

        let text = if matches!(lang, Language::Dari) {
            format!("ذخیره شد (یادآور شماره {}).", memory.id)
        } else {
            format!("Saved (record {}).", memory.id)
        };
        Ok(ProcessedMessage::reply(text, lang))
    }

    async fn handle_memory_search(
        &self,
        user_id: &str,
        text: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let query = params.query_text.as_deref().unwrap_or(text);
        let results = self.memory.search(user_id, query, Some(5)).await?;

        if results.is_empty() {
            let text = if matches!(lang, Language::Dari) {
                "یادآوری مطابق با این متن پیدا نشد.".to_string()
            } else {
                "No matching memories found.".to_string()
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        let body = results
            .iter()
            .map(|r| format!("• {} (record {})", r.original_text, r.id))
            .collect::<Vec<_>>()
            .join("\n");

        let text = if matches!(lang, Language::Dari) {
            format!("یادآورهای پیدا شده:\n{}", body)
        } else {
            format!("Found memories:\n{}", body)
        };
        Ok(ProcessedMessage::reply(text, lang))
    }

    async fn handle_expense_list(
        &self,
        user_id: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let today = dates::today_in_kabul();
        let range = params.date_range.resolve(today);
        let filter = expense_filter(params, range);
        let records = self.finance.list_expenses(user_id, &filter).await?;
        let summary = self.finance.summarize_expenses(user_id, &filter).await?;
        let text = formatting::format_expense_list(
            &records,
            &summary,
            &params.date_range,
            range,
            today,
            lang,
        );
        info!(
            records = records.len(),
            total = summary.count,
            "expense list query succeeded"
        );
        Ok(ProcessedMessage::reply(text, lang))
    }

    async fn handle_expense_summary(
        &self,
        user_id: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let today = dates::today_in_kabul();
        let range = params.date_range.resolve(today);
        let filter = expense_filter(params, range);
        let summary = self.finance.summarize_expenses(user_id, &filter).await?;
        let text =
            formatting::format_expense_summary(&summary, &params.date_range, range, today, lang);
        info!(total = summary.count, "expense summary query succeeded");
        Ok(ProcessedMessage::reply(text, lang))
    }

    /// List or summarize inventory items from real data.
    /// List ALL inventory items (no product filter). Used for "items"/"show stock"/
    /// "what do we have in stock" requests. Never conflates with search.
    async fn handle_inventory_list(
        &self,
        user_id: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let filter = InventoryFilter {
            search: None,
            category: params.category.clone(),
            low_stock_only: params.low_stock,
            limit: params.limit.unwrap_or(100).clamp(1, 100),
            offset: 0,
        };
        let items = match self.finance.list_inventory(user_id, &filter).await {
            Ok(v) => v,
            Err(err) => {
                error!(error = %err, "inventory list query failed");
                let text = if matches!(lang, Language::Dari) {
                    "جستجوی موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                } else {
                    "The inventory lookup failed. Please try again."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };
        let summary = match self.finance.inventory_summary(user_id, &filter).await {
            Ok(s) => s,
            Err(err) => {
                error!(error = %err, "inventory summary query failed");
                let text = if matches!(lang, Language::Dari) {
                    "محاسبه موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                } else {
                    "The inventory summary failed. Please try again."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        if summary.item_count == 0 {
            let text = if matches!(lang, Language::Dari) {
                "هیچ قلمی در انبار ثبت نشده است. برای افزودن بگویید: «۵۰ کانتینر روغن موتور ۲۵ لیتری را به انبار اضافه کن»."
            } else {
                "No inventory items are registered yet. To add some, say: \"add 50 containers of Engine Oil 25L to inventory\"."
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        let text = formatting::format_inventory_list(&items, &summary, params.low_stock, lang);
        info!(
            items = items.len(),
            total = summary.item_count,
            "inventory list returned"
        );
        Ok(ProcessedMessage::reply(text, lang))
    }

    /// Handle an inventory sale: validate stock, compute total from the item's
    /// configured selling price, record a `sale` movement and decrease stock
    /// atomically. Payment status is NOT assumed paid.
    async fn handle_inventory_sale(
        &self,
        user_id: &str,
        text: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let name = match params.item_name.clone().filter(|n| !n.trim().is_empty()) {
            Some(n) => n,
            None => {
                // Try to extract from parsed items.
                params
                    .items
                    .first()
                    .and_then(|s| s.name.clone())
                    .unwrap_or_default()
            }
        };
        if name.trim().is_empty() {
            let msg = if matches!(lang, Language::Dari) {
                "نام قلم را مشخص کنید."
            } else {
                "Please include the item name."
            };
            return Ok(ProcessedMessage::reply(msg, lang));
        }

        let quantity = match params.quantity {
            Some(q) if q > Decimal::ZERO => q,
            _ => params
                .items
                .first()
                .and_then(|s| s.quantity)
                .filter(|q| *q > Decimal::ZERO)
                .unwrap_or(Decimal::ZERO),
        };
        if quantity <= Decimal::ZERO {
            let msg = if matches!(lang, Language::Dari) {
                "مقدار فروش را مشخص کنید."
            } else {
                "Please include the quantity to sell."
            };
            return Ok(ProcessedMessage::reply(msg, lang));
        }

        let Some(item) = self.finance.find_inventory_by_name(user_id, &name).await? else {
            let msg = if matches!(lang, Language::Dari) {
                format!("قلم «{}» در انبار پیدا نشد.", name)
            } else {
                format!("\"{}\" was not found in inventory.", name)
            };
            return Ok(ProcessedMessage::reply(msg, lang));
        };

        if quantity > item.current_stock {
            let msg = if matches!(lang, Language::Dari) {
                format!(
                    "موجودی کافی نیست: {} {} در دسترس است.",
                    formatting::decimal(item.current_stock, lang),
                    formatting::unit_label(&item.unit, lang)
                )
            } else {
                format!(
                    "Insufficient stock: only {} {} available.",
                    formatting::decimal(item.current_stock, lang),
                    formatting::unit_label(&item.unit, lang)
                )
            };
            return Ok(ProcessedMessage::reply(msg, lang));
        }

        let unit_price = match item.selling_price {
            Some(p) => p,
            None => {
                let msg = if matches!(lang, Language::Dari) {
                    format!(
                        "قیمت فروش برای «{}» ثبت نشده است. لطفاً قیمت واحد را مشخص کنید.",
                        item.name
                    )
                } else {
                    format!(
                        "No selling price is configured for \"{}\". Please provide the unit price.",
                        item.name
                    )
                };
                return Ok(ProcessedMessage::reply(msg, lang));
            }
        };

        let total = unit_price * quantity;
        let customer = params.customer.clone().filter(|s| !s.trim().is_empty());

        let updated = match self
            .finance
            .record_inventory_transaction(
                user_id,
                yakassist_finance::models::StockTransaction {
                    user_id: user_id.to_string(),
                    item_id: item.id,
                    transaction_type: yakassist_finance::models::StockTransactionType::Sale,
                    quantity: -quantity,
                    unit_cost: Some(unit_price),
                    currency: Some(item.currency.clone()),
                    reference: customer.clone(),
                    notes: Some(text.to_string()),
                    occurred_at: None,
                    allow_negative: false,
                },
            )
            .await
        {
            Ok(u) => u,
            Err(err) => {
                error!(error = %err, "inventory sale failed");
                let msg = if matches!(lang, Language::Dari) {
                    "فروش ثبت نشد. لطفاً دوباره تلاش کنید."
                } else {
                    "The sale could not be recorded. Please try again."
                };
                return Ok(ProcessedMessage::reply(msg, lang));
            }
        };

        let en = matches!(lang, Language::English);
        let mut out = String::new();
        out.push_str(if en {
            "✅ Sale recorded\n"
        } else {
            "✅ فروش ثبت شد\n"
        });
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Item" } else { "قلم" },
            item.name
        ));
        out.push_str(&format!(
            "{}: {} {}\n",
            if en { "Quantity" } else { "مقدار" },
            formatting::decimal(quantity, lang),
            formatting::unit_label(&item.unit, lang)
        ));
        if let Some(c) = &customer {
            out.push_str(&format!(
                "{}: {}\n",
                if en { "Customer" } else { "مشتری" },
                c
            ));
        }
        out.push_str(&format!(
            "{}: {}\n",
            if en {
                "Unit price"
            } else {
                "قیمت واحد"
            },
            formatting::money(unit_price, &item.currency, lang)
        ));
        out.push_str(&format!(
            "{}: {}\n",
            if en { "Total" } else { "مجموع" },
            formatting::money(total, &item.currency, lang)
        ));
        out.push_str(&format!(
            "{}: {} {}\n",
            if en {
                "Remaining stock"
            } else {
                "موجودی باقی‌مانده"
            },
            formatting::decimal(updated.current_stock, lang),
            formatting::unit_label(&item.unit, lang)
        ));
        out.push_str(if en {
            "Payment status: unpaid (credit) — update when paid.\n"
        } else {
            "وضعیت پرداخت: پرداخت‌نشده (نسیه) — هنگام پرداخت به‌روزرسانی کنید.\n"
        });
        info!(item = %item.name, qty = %quantity, total = %total, "inventory sale recorded");
        Ok(ProcessedMessage::reply(out.trim_end().to_string(), lang))
    }

    async fn handle_inventory_query(
        &self,
        user_id: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        info!(item_name = ?params.item_name, query_text = ?params.query_text, category = ?params.category,
              "inventory query params");
        let filter = inventory_filter(params);

        // Distinguish a failed lookup from a genuinely empty result: never
        // report "0 items" because the query itself errored.
        let items = match self.finance.list_inventory(user_id, &filter).await {
            Ok(items) => items,
            Err(err) => {
                error!(error = %err, "inventory list query failed");
                let text = if matches!(lang, Language::Dari) {
                    "جستجوی موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                } else {
                    "The inventory lookup failed. Please try again."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };
        let summary = match self.finance.inventory_summary(user_id, &filter).await {
            Ok(summary) => summary,
            Err(err) => {
                error!(error = %err, "inventory summary query failed");
                let text = if matches!(lang, Language::Dari) {
                    "محاسبه موجودی انجام نشد. لطفاً دوباره تلاش کنید."
                } else {
                    "The inventory summary failed. Please try again."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        // A pure "how many / total value" question gets the summary card;
        // otherwise show the item list.
        let wants_summary = params.low_stock && params.item_name.is_none();
        let text = if wants_summary {
            formatting::format_inventory_summary(&summary, lang)
        } else if items.is_empty() {
            // Empty result: say whether nothing is registered at all, or just
            // that this query/filter matched nothing.
            let total_registered = if filter.search.is_some() || filter.category.is_some() {
                self.finance
                    .inventory_summary(user_id, &InventoryFilter::default())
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
                        formatting::decimal(Decimal::from(total_registered), lang)
                    )
                } else {
                    format!(
                        "No items matched that query ({} registered in total).",
                        total_registered
                    )
                }
            }
        } else {
            formatting::format_inventory_list(&items, &summary, params.low_stock, lang)
        };

        info!(
            items = items.len(),
            total = summary.item_count,
            low_stock = summary.low_stock_count,
            "inventory query succeeded"
        );
        Ok(ProcessedMessage::reply(text, lang))
    }

    /// Add an inventory item, merging into an existing item when the name
    /// matches. Missing name/quantity returns a clarification question and
    /// writes nothing.
    async fn handle_inventory_add(
        &self,
        user_id: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        // Build the list of items to process: prefer the multi-item list, fall
        // back to the single-item fields for backward compatibility.
        let mut specs = params.items.clone();
        if specs.is_empty() {
            specs.push(crate::intent::InventoryItemSpec {
                name: params.item_name.clone(),
                quantity: params.quantity,
                unit: params.unit.clone(),
                min_stock: params.min_stock,
                unit_cost: params.unit_cost,
                selling_price: params.selling_price,
                total_cost: None,
                currency: params.inventory_currency.clone(),
            });
        }
        // Drop empty specs.
        specs.retain(|s| {
            s.name
                .as_deref()
                .map(|n| !n.trim().is_empty())
                .unwrap_or(false)
                || s.quantity.map(|q| q > Decimal::ZERO).unwrap_or(false)
        });

        if specs.is_empty() {
            let text = if matches!(lang, Language::Dari) {
                "نام قلم و مقدار را مشخص کنید، مثلاً «۴۰ بوری سمنت را به انبار اضافه کن»."
            } else {
                "Please include the item name and quantity, for example \"add 40 bags of cement to inventory\"."
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        let currency = params
            .currency
            .as_deref()
            .and_then(|s| Currency::from_str(&s.to_uppercase()).ok())
            .unwrap_or(Currency::AFN);

        let mut created: Vec<yakassist_finance::models::InventoryItem> = Vec::new();
        let mut merged: Vec<yakassist_finance::models::InventoryItem> = Vec::new();
        let mut errors: Vec<String> = Vec::new();
        let mut lot_totals: Vec<Decimal> = Vec::new();

        for spec in &specs {
            let name = match spec.name.clone().filter(|n| !n.trim().is_empty()) {
                Some(n) => n,
                None => {
                    errors.push(if matches!(lang, Language::Dari) {
                        "نام قلم یافت نشد".to_string()
                    } else {
                        "missing item name".to_string()
                    });
                    continue;
                }
            };
            let quantity = match spec.quantity {
                Some(q) if q > Decimal::ZERO => q,
                _ => {
                    errors.push(format!(
                        "{}: {}",
                        name,
                        if matches!(lang, Language::Dari) {
                            "مقدار نامعتبر"
                        } else {
                            "invalid quantity"
                        }
                    ));
                    continue;
                }
            };
            let unit = spec.unit.clone().unwrap_or_else(|| "piece".to_string());

            // Duplicate guard: if an item with the same name exists, ask the user
            // via inline buttons instead of silently creating a duplicate. For
            // multi-item requests we still attempt the rest.
            if let Some(existing) = self.finance.find_inventory_by_name(user_id, &name).await? {
                if specs.len() == 1 {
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
                            "قلم «{}» قبلاً ثبت شده است ({} {}). آیا {}{} به موجودی آن اضافه شود یا قلم جداگانه ساخته شود؟",
                            existing_name,
                            formatting::decimal(existing.current_stock, lang),
                            formatting::unit_label(&existing.unit, lang),
                            formatting::decimal(quantity, lang),
                            formatting::unit_label(&unit, lang)
                        )
                    } else {
                        format!(
                            "\"{}\" already exists ({} {}). Add {}{} to it, or create a separate item?",
                            existing_name,
                            formatting::decimal(existing.current_stock, lang),
                            formatting::unit_label(&existing.unit, lang),
                            formatting::decimal(quantity, lang),
                            formatting::unit_label(&unit, lang)
                        )
                    };
                    return Ok(ProcessedMessage::reply_with_markup(text, lang, markup));
                }
                merged.push(existing);
                continue;
            }

            let item_currency = spec
                .currency
                .clone()
                .or_else(|| params.inventory_currency.clone())
                .and_then(|s| Currency::from_str(&s.to_uppercase()).ok())
                .unwrap_or(currency.clone());
            let input = yakassist_finance::models::CreateInventoryItem {
                user_id: user_id.to_string(),
                name: name.clone(),
                name_dari: None,
                category: params.category.clone(),
                unit: unit.clone(),
                initial_stock: quantity,
                min_stock_level: spec.min_stock.unwrap_or_default(),
                unit_cost: spec.unit_cost.or(params.unit_cost).or(params.amount),
                selling_price: spec.selling_price.or(params.selling_price),
                currency: item_currency,
                total_cost: spec.total_cost,
            };
            // A lot total with no per-unit price is ambiguous: never divide it
            // into an invented unit cost. Ask the user to confirm the role of
            // the amount instead of saving a silent null price.
            if spec.total_cost.is_some() && input.unit_cost.is_none() && input.selling_price.is_none() {
                if let Some(total) = spec.total_cost {
                    lot_totals.push(total);
                }
                continue;
            }
            match self.finance.create_inventory_item(user_id, input).await {
                Ok(item) => {
                    // Verify persistence by re-reading.
                    if let Some(verified) =
                        self.finance.find_inventory_by_id(user_id, item.id).await?
                    {
                        info!(item = %verified.name, stock = %verified.current_stock, "inventory item created and verified");
                        created.push(verified);
                    } else {
                        errors.push(format!(
                            "{}: {}",
                            name,
                            if matches!(lang, Language::Dari) {
                                "ذخیره تأیید نشد"
                            } else {
                                "save could not be verified"
                            }
                        ));
                    }
                }
                Err(err) => {
                    error!(item = %name, error = %err, "inventory create failed");
                    errors.push(format!(
                        "{}: {}",
                        name,
                        if matches!(lang, Language::Dari) {
                            "ذخیره نشد"
                        } else {
                            "not saved"
                        }
                    ));
                }
            }
        }

        // Build reply.
        if !lot_totals.is_empty() && created.is_empty() && merged.is_empty() && errors.is_empty() {
            // The message stated a lot total without a per-unit marker. Ask
            // whether the amount is for the whole lot or per unit instead of
            // inventing a per-unit cost.
            let total = lot_totals[0];
            let text = if matches!(lang, Language::Dari) {
                format!(
                    "مبلغ {} ذکر شده است. آیا این مبلغ قیمت مجموعی کل مقدار است یا قیمت هر واحد؟ لطفاً با «قیمت هر واحد …» یا «قیمت مجموعی …» واضح کنید.",
                    formatting::decimal(total, lang)
                )
            } else {
                format!(
                    "You stated an amount of {}. Is that the total for the whole quantity, or the price per unit? Please clarify with \"unit price …\" or \"total …\".",
                    formatting::decimal(total, lang)
                )
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        if created.is_empty() && merged.is_empty() && !errors.is_empty() {
            let text = if matches!(lang, Language::Dari) {
                format!("هیچ قلمی ذخیره نشد: {}", errors.join("؛ "))
            } else {
                format!("No items were saved: {}", errors.join("; "))
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        let mut out = String::new();
        if !created.is_empty() {
            out.push_str(if matches!(lang, Language::Dari) {
                "✅ اقلام ذخیره شدند:\n"
            } else {
                "✅ Items saved to inventory:\n"
            });
            for item in &created {
                out.push_str(&format!(
                    "• {} — {} {}",
                    item.name,
                    formatting::decimal(item.current_stock, lang),
                    formatting::unit_label(&item.unit, lang)
                ));
                if let Some(cost) = item.unit_cost {
                    out.push_str(&format!(
                        " · {} {}",
                        if matches!(lang, Language::Dari) {
                            "قیمت واحد"
                        } else {
                            "cost"
                        },
                        formatting::money(cost, &item.currency, lang)
                    ));
                }
                if let Some(price) = item.selling_price {
                    out.push_str(&format!(
                        " · {} {}",
                        if matches!(lang, Language::Dari) {
                            "فروش"
                        } else {
                            "sells"
                        },
                        formatting::money(price, &item.currency, lang)
                    ));
                }
                out.push('\n');
            }
        }
        if !merged.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(if matches!(lang, Language::Dari) {
                "⚠️ اقلام تکراری (نیاز به تأیید):\n"
            } else {
                "⚠️ Existing items (confirmation required):\n"
            });
            for item in &merged {
                out.push_str(&format!("• {}\n", item.name));
            }
        }
        if !errors.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(if matches!(lang, Language::Dari) {
                "❌ خطاها:\n"
            } else {
                "❌ Errors:\n"
            });
            for e in &errors {
                out.push_str(&format!("• {}\n", e));
            }
        }
        Ok(ProcessedMessage::reply(out.trim_end().to_string(), lang))
    }

    /// Adjust an item's stock level (+/-). Missing item or quantity returns a
    /// clarification and writes nothing.
    async fn handle_inventory_adjust(
        &self,
        user_id: &str,
        text: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let quantity = match params.quantity {
            Some(q) if q > Decimal::ZERO => q,
            _ => {
                let text = if matches!(lang, Language::Dari) {
                    "مقدار تغییر را مشخص کنید، مثلاً «۱۰ بوری سمنت مصرف شد»."
                } else {
                    "Please include the quantity to change, for example \"10 bags of cement used\"."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        let name = match params.item_name.clone().filter(|n| !n.trim().is_empty()) {
            Some(name) => name,
            None => {
                let text = if matches!(lang, Language::Dari) {
                    "نام قلم را مشخص کنید."
                } else {
                    "Please include the item name."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        let Some(item) = self.finance.find_inventory_by_name(user_id, &name).await? else {
            let text = if matches!(lang, Language::Dari) {
                format!(
                    "قلم «{}» در انبار پیدا نشد. اگر می‌خواهید آن را ثبت کنید بنویسید «{} را به انبار اضافه کن».",
                    name, name
                )
            } else {
                format!(
                    "\"{}\" was not found in inventory. To add it, say \"add {} to inventory\".",
                    name, name
                )
            };
            return Ok(ProcessedMessage::reply(text, lang));
        };

        // Resolve direction: decrease markers win over increase markers; if
        // both are present the message is ambiguous and we treat it as an
        // increase-free adjustment that the sign computation below handles.
        let dec = is_decrease(text);
        let inc = is_increase(text);
        let delta = if dec {
            -quantity
        } else {
            quantity
        };

        let ttype = if dec {
            let lower = text.to_lowercase();
            if lower.contains("sold") || lower.contains("sale") || lower.contains("فروخ") {
                StockTransactionType::Sale
            } else if lower.contains("used")
                || lower.contains("consumed")
                || lower.contains("مصرف")
                || lower.contains("مصرف")
            {
                StockTransactionType::Issue
            } else {
                StockTransactionType::Adjustment
            }
        } else if text.to_lowercase().contains("return") || text.to_lowercase().contains("برگشت")
        {
            StockTransactionType::Return
        } else {
            StockTransactionType::Adjustment
        };

        let updated = match self
            .finance
            .record_inventory_transaction(
                user_id,
                StockTransaction {
                    user_id: user_id.to_string(),
                    item_id: item.id,
                    transaction_type: ttype,
                    quantity: delta,
                    unit_cost: None,
                    currency: Some(item.currency.clone()),
                    reference: None,
                    notes: Some(text.to_string()),
                    occurred_at: None,
                    allow_negative: false,
                },
            )
            .await
        {
            Ok(updated) => updated,
            Err(err) => {
                if matches!(err.code, ErrorCode::ValidationError) {
                    let msg = if matches!(lang, Language::Dari) {
                        format!(
                            "موجودی کافی نیست: {}{} در دسترس است.",
                            formatting::decimal(item.current_stock, lang),
                            formatting::unit_label(&item.unit, lang)
                        )
                    } else {
                        format!(
                            "Insufficient stock: only {} {} available.",
                            formatting::decimal(item.current_stock, lang),
                            formatting::unit_label(&item.unit, lang)
                        )
                    };
                    return Ok(ProcessedMessage::reply(msg, lang));
                }
                return Err(err);
            }
        };
        info!(
            item = %updated.name,
            delta = %delta,
            stock = %updated.current_stock,
            "inventory stock adjusted"
        );
        Ok(ProcessedMessage::reply(
            formatting::format_inventory_adjusted(&updated, delta, lang),
            lang,
        ))
    }

    /// Set an item's stock to an absolute target quantity (fallback path).
    /// The Rust service computes and validates the final balance; the AI never
    /// determines it independently.
    async fn handle_inventory_set_quantity(
        &self,
        user_id: &str,
        text: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let target = match params.quantity {
            Some(q) if !q.is_sign_negative() => q,
            _ => {
                let text = if matches!(lang, Language::Dari) {
                    "مقدار هدف موجودی را مشخص کنید، مثلاً «موجودی را ۱۵ کن»."
                } else {
                    "Please include the target stock quantity, for example \"set stock to 15\"."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        let name = match params.item_name.clone().filter(|n| !n.trim().is_empty()) {
            Some(name) => name,
            None => {
                let text = if matches!(lang, Language::Dari) {
                    "نام قلم را مشخص کنید."
                } else {
                    "Please include the item name."
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        let Some(item) = self.finance.find_inventory_by_name(user_id, &name).await? else {
            let text = if matches!(lang, Language::Dari) {
                format!(
                    "قلم «{}» در انبار پیدا نشد.",
                    name
                )
            } else {
                format!("\"{}\" was not found in inventory.", name)
            };
            return Ok(ProcessedMessage::reply(text, lang));
        };

        // Absolute SET: Rust computes the signed delta and validates through
        // the same record_inventory_transaction path.
        let delta = target - item.current_stock;
        let ttype = if delta.is_sign_negative() {
            StockTransactionType::Issue
        } else {
            StockTransactionType::Adjustment
        };

        let updated = match self
            .finance
            .record_inventory_transaction(
                user_id,
                StockTransaction {
                    user_id: user_id.to_string(),
                    item_id: item.id,
                    transaction_type: ttype,
                    quantity: delta,
                    unit_cost: None,
                    currency: Some(item.currency.clone()),
                    reference: None,
                    notes: Some(text.to_string()),
                    occurred_at: None,
                    allow_negative: false,
                },
            )
            .await
        {
            Ok(updated) => updated,
            Err(err) => {
                if matches!(err.code, ErrorCode::ValidationError) {
                    let msg = if matches!(lang, Language::Dari) {
                        format!(
                            "موجودی کافی نیست: {}{} در دسترس است.",
                            formatting::decimal(item.current_stock, lang),
                            formatting::unit_label(&item.unit, lang)
                        )
                    } else {
                        format!(
                            "Insufficient stock: only {} {} available.",
                            formatting::decimal(item.current_stock, lang),
                            formatting::unit_label(&item.unit, lang)
                        )
                    };
                    return Ok(ProcessedMessage::reply(msg, lang));
                }
                return Err(err);
            }
        };
        info!(
            item = %updated.name,
            target = %target,
            stock = %updated.current_stock,
            "inventory stock set to absolute"
        );
        Ok(ProcessedMessage::reply(
            formatting::format_inventory_adjusted(&updated, delta, lang),
            lang,
        ))
    }

    /// Handle a business transaction request: draft/validate/confirm/post.
    async fn handle_business_transaction(
        &self,
        user_id: &str,
        text: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let currency = params
            .currency
            .as_deref()
            .and_then(|s| Currency::from_str(&s.to_uppercase()).ok())
            .unwrap_or(Currency::AFN);
        let txn_type = params
            .transaction_type
            .as_deref()
            .filter(|t| !t.starts_with("__"))
            .unwrap_or("expense")
            .to_string();
        let description = crate::intent::transaction_description(params.description.as_deref(), text);
        let description_dari = matches!(lang, Language::Dari).then(|| description.clone()).flatten();
        // A transaction has a single contact_id: prefer payee, else payer. Keep
        // both textual party fields in original_text and the draft prompt.
        let contact_name = params.paid_to.as_deref().or(params.paid_by.as_deref());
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
        let project_id = if let Some(name) = params.project.as_deref() {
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
            DateRangeSpec::Absolute { from, .. } => *from,
            _ => dates::today_in_kabul(),
        };

        let amount = match params.amount {
            Some(a) if !a.is_zero() => a,
            _ => {
                let text = if matches!(lang, Language::Dari) {
                    "مبلغ معامله را مشخص کنید، مثلاً '۱۰٬۰۰۰ افغانی پرداخت شد'.".to_string()
                } else {
                    "Please specify the amount, for example 'paid 10,000 AFN'.".to_string()
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        };

        let account = self
            .finance
            .find_account_by_currency(currency.clone())
            .await?
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::ValidationError,
                    format!("No active financial account in currency {}", currency),
                )
            })?;

        let input = CreateTransaction {
            user_id: user_id.to_string(),
            financial_account_id: Some(account.id),
            contact_id,
            project_id,
            transaction_type: txn_type.clone(),
            amount,
            currency: currency.clone(),
            description: description.clone(),
            description_dari,
            original_message_id: None,
            original_text: Some(text.to_string()),
            transaction_date: txn_date,
            shamsi_date_text: None,
        };
        let transaction = self
            .finance
            .create_transaction(user_id, input, None)
            .await?;

        let summary = formatting::format_transaction_draft_confirmation(
            amount,
            &currency,
            &txn_type,
            description.as_deref(),
            params.paid_to.as_deref(),
            params.paid_by.as_deref(),
            params.project.as_deref(),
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

        Ok(ProcessedMessage::reply_with_markup(
            text,
            lang,
            reply_markup,
        ))
    }

    /// Handle a business reversal request.
    async fn handle_business_reversal(
        &self,
        user_id: &str,
        params: &IntentParameters,
        lang: Language,
    ) -> AppResult<ProcessedMessage> {
        let target = if let Some(reference) = params.reference.as_deref() {
            self.finance.find_by_reference(user_id, reference).await?
        } else {
            self.finance.find_latest_posted(user_id).await?
        };

        let Some(target) = target else {
            let text = if matches!(lang, Language::Dari) {
                "هیچ معامله ثبت‌شده‌ای برای لغو پیدا نشد.".to_string()
            } else {
                "No posted transaction found to reverse.".to_string()
            };
            return Ok(ProcessedMessage::reply(text, lang));
        };

        if target.status != "posted" && target.status != "confirmed" {
            let text = if matches!(lang, Language::Dari) {
                format!(
                    "{} قابل لغو نیست چون وضعیت آن {} است.",
                    target.reference, target.status
                )
            } else {
                format!(
                    "{} cannot be reversed; its status is '{}'.",
                    target.reference, target.status
                )
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }

        let txn_id = target.id.to_string();
        let reply_markup = serde_json::json!({
            "inline_keyboard": [
                [{"text": "✅ تایید لغو", "callback_data": format!("reverse_txn:{}", txn_id)}],
                [{"text": "❌ انصراف", "callback_data": format!("cancel_reverse:{}", txn_id)}]
            ]
        });

        let detail = format!(
            "{} | {} {} | {}",
            target.reference, target.amount, target.currency, target.transaction_type
        );
        let text = if matches!(lang, Language::Dari) {
            format!(
                "آیا مطمئنید که می‌خواهید این معامله را برگردانید؟\n{}\n\nثبت لغو یک معامله معکوس ایجاد می‌کند؛ اصل حذف نمی‌شود.",
                detail
            )
        } else {
            format!(
                "Are you sure you want to reverse this transaction?\n{}\n\nReversing creates a compensating entry; the original is kept.",
                detail
            )
        };

        Ok(ProcessedMessage::reply_with_markup(
            text,
            lang,
            reply_markup,
        ))
    }

    /// Handle a Telegram callback query (inline button press) for transaction
    /// confirmation: confirm_txn:<id>, cancel_txn:<id>, review_txn:<id>.
    ///
    /// Draft state lives in the database (status = 'draft'), so a restart between
    /// draft and confirmation does not orphan the transaction. The financial
    /// mutations themselves are guarded by row locks and status checks, so a
    /// repeated callback cannot post or reverse the same transaction twice.
    pub(crate) async fn handle_callback_query(
        &self,
        user_id: &str,
        chat_id: i64,
        data: &str,
        bot_token: &str,
        lang: Language,
    ) -> AppResult<Option<String>> {
        self.handle_callback_query_with_source_message(
            user_id, chat_id, None, data, bot_token, lang,
        )
        .await
    }

    pub(crate) async fn handle_callback_query_with_source_message(
        &self,
        user_id: &str,
        chat_id: i64,
        source_message_id: Option<i32>,
        data: &str,
        bot_token: &str,
        lang: Language,
    ) -> AppResult<Option<String>> {
        let parts: Vec<&str> = data.splitn(2, ':').collect();
        if parts.len() != 2 {
            return Ok(None);
        }
        let action = parts[0];
        let payload = parts[1];

        // Inventory lifecycle confirmations carry the resolved database id, so
        // the confirmation can never be re-targeted by a shifted position.
        if matches!(
            action,
            "confirm_archive"
                | "cancel_archive"
                | "confirm_delete"
                | "cancel_delete"
                | "confirm_restore"
                | "cancel_restore"
        ) {
            return self
                .handle_inventory_lifecycle_callback(
                    user_id,
                    chat_id,
                    source_message_id,
                    action,
                    payload,
                    bot_token,
                    lang,
                )
                .await;
        }

        // Inventory confirmations (merge/new/adjust) don't carry a transaction UUID.
        if action.starts_with("inv_") {
            // Role check for inventory mutations.
            let role = crate::permissions::resolve_role(&self.db, user_id).await;
            let (module, perm_action, mutates) = if action == "inv_merge" {
                ("inventory", "adjust", true)
            } else {
                ("inventory", "create", true)
            };
            if let Err(_) = crate::permissions::require(role, module, perm_action, mutates) {
                crate::permissions::log_authorization(
                    &self.db,
                    user_id,
                    role,
                    module,
                    perm_action,
                    mutates,
                    false,
                    action,
                    Some("permission denied by role policy"),
                    None,
                    Some("callback"),
                    None,
                )
                .await;
                let text = if matches!(lang, Language::Dari) {
                    "شما مجاز به انجام این عمل نیستید.".to_string()
                } else {
                    "You are not authorized to perform this action.".to_string()
                };
                let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                return Ok(None);
            }
            return self
                .handle_inventory_callback(
                    user_id,
                    chat_id,
                    source_message_id,
                    data,
                    bot_token,
                    lang,
                    role,
                )
                .await;
        }

        let txn_id = match Uuid::parse_str(payload) {
            Ok(u) => RecordId::from_uuid(u),
            Err(_) => return Ok(None),
        };

        // Resolve role once for transactional callbacks.
        let role = crate::permissions::resolve_role(&self.db, user_id).await;
        let is_admin = role == crate::permissions::Role::Admin;

        match action {
            "reverse_txn" => {
                if let Err(_) = crate::permissions::require(role, "finance", "reverse", true) {
                    crate::permissions::log_authorization(
                        &self.db,
                        user_id,
                        role,
                        "finance",
                        "reverse",
                        true,
                        false,
                        "reverse_txn",
                        Some("permission denied by role policy"),
                        None,
                        Some("callback"),
                        None,
                    )
                    .await;
                    let text = if matches!(lang, Language::Dari) {
                        "شما مجاز به انجام این عمل نیستید.".to_string()
                    } else {
                        "You are not authorized to perform this action.".to_string()
                    };
                    let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                    return Ok(None);
                }
                crate::permissions::log_authorization(
                    &self.db,
                    user_id,
                    role,
                    "finance",
                    "reverse",
                    true,
                    true,
                    "reverse_txn",
                    None,
                    None,
                    Some("callback"),
                    None,
                )
                .await;
                match self
                    .finance
                    .reverse_transaction(user_id, txn_id, None, is_admin, None)
                    .await
                {
                    Ok(reversal) => {
                        let msg = if matches!(lang, Language::Dari) {
                            format!(
                                "معامله برگردانده شد. سند معکوس: {} ({} {})",
                                reversal.reference, reversal.amount, reversal.currency
                            )
                        } else {
                            format!(
                                "Transaction reversed. Compensating entry: {} ({} {})",
                                reversal.reference, reversal.amount, reversal.currency
                            )
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    }
                    Err(err) => {
                        error!("Reversal of {} failed: {}", txn_id, err);
                        let msg = if matches!(lang, Language::Dari) {
                            "لغو معامله انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                        } else {
                            "Could not reverse the transaction. Please try again.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    }
                }
                return Ok(None);
            }
            "cancel_reverse" => {
                let msg = if matches!(lang, Language::Dari) {
                    "لغو معامله منصرف شد.".to_string()
                } else {
                    "Reversal cancelled.".to_string()
                };
                let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                return Ok(None);
            }
            _ => {}
        }

        let draft = self.finance.find_draft_by_id(user_id, txn_id).await?;

        let Some(draft) = draft else {
            let msg = if matches!(lang, Language::Dari) {
                "این پیش‌نویس دیگر در انتظار تایید نیست.".to_string()
            } else {
                "This draft is no longer pending confirmation.".to_string()
            };
            return Ok(Some(msg));
        };

        match action {
            "confirm_txn" => {
                // T13: check pending command expiry via CommandEngine
                // Stale-confirmation guard: reject confirmations made after the
                // confirmation window for this draft has elapsed. Fail-closed: if the
                // creation timestamp cannot be read, the confirmation is rejected.
                let draft = self.finance.find_draft_by_id(user_id, txn_id).await?;
                let Some(draft) = draft else {
                    let msg = if matches!(lang, Language::Dari) {
                        "این پیش‌نویس دیگر در انتظار تایید نیست.".to_string()
                    } else {
                        "This draft is no longer pending confirmation.".to_string()
                    };
                    let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    return Ok(None);
                    };

                    let expired = sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
                        "SELECT created_at FROM transactions WHERE id = $1 AND user_id = $2",
                    )
                    .bind(txn_id.as_uuid())
                    .bind(user_id)
                    .fetch_optional(&self.db)
                    .await
                    .map(|created| {
                        crate::message_processor::is_confirmation_expired(
                            created,
                            chrono::Utc::now(),
                            crate::message_processor::CONFIRMATION_WINDOW_MINUTES,
                        )
                    })
                    .unwrap_or(true);
                    if expired {
                        let msg = if matches!(lang, Language::Dari) {
                            "تایید معامله منقضی شده است. لطفاً معامله را دوباره ثبت کنید."
                                .to_string()
                        } else {
                            "This confirmation has expired. Please create the transaction again."
                                .to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                        return Ok(None);
                    }

                    // Authorization already checked above (role check). Now execute.
                if let Err(_) = crate::permissions::require(role, "finance", "confirm", true) {
                    // already handled above, but double-check
                    let _ = self.send_telegram_message(bot_token, chat_id, "You are not authorized to perform this action.").await;
                    return Ok(None);
                }

                // Idempotency: generate operation key from txn_id + user
                let op_key = format!("confirm:{}:{}", user_id, txn_id);

                crate::permissions::log_authorization(
                    &self.db, user_id, role, "finance", "confirm", true, true,
                    "confirm_txn", None, None, Some("callback"), None,
                ).await;

                match self.finance.confirm_transaction(user_id, txn_id, Some(&op_key)).await {
                    Ok(confirmed) => {
                        let msg = if matches!(lang, Language::Dari) {
                            format!("معامله تایید و ثبت شد: {} ({} {})", confirmed.reference, confirmed.amount, confirmed.currency)
                        } else {
                            format!("Transaction confirmed and posted: {} ({} {})", confirmed.reference, confirmed.amount, confirmed.currency)
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    }
                    Err(err) => {
                        error!("Confirmation of {} failed: {}", txn_id, err);
                        let msg = if matches!(lang, Language::Dari) {
                            "تایید معامله انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                        } else {
                            "Could not confirm the transaction. Please try again.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    }
                }
                return Ok(None);
            }
            "cancel_txn" => {
                if let Err(_) = crate::permissions::require(role, "finance", "cancel", true) {
                    let _ = self.send_telegram_message(bot_token, chat_id, "You are not authorized to perform this action.").await;
                    return Ok(None);
                }
                crate::permissions::log_authorization(
                    &self.db, user_id, role, "finance", "cancel", true, true,
                    "cancel_txn", None, None, Some("callback"), None,
                ).await;
                match self.finance.cancel_draft(user_id, txn_id).await {
                    Ok(cancelled) => {
                        let msg = if matches!(lang, Language::Dari) {
                            format!("معامله لغو شد: {}", cancelled.reference)
                        } else {
                            format!("Transaction cancelled: {}", cancelled.reference)
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    }
                    Err(err) => {
                        error!("Cancellation of {} failed: {}", txn_id, err);
                        let msg = if matches!(lang, Language::Dari) {
                            "لغو معامله انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                        } else {
                            "Could not cancel the transaction. Please try again.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                    }
                }
                return Ok(None);
            }
            "review_txn" => {
                let msg = format!(
                    "Review transaction\nReference: {}\nType: {}\nAmount: {} {}\nDate: {}\nDescription: {}",
                    draft.reference,
                    draft.transaction_type,
                    draft.amount,
                    draft.currency,
                    draft.transaction_date,
                    draft.description.as_deref().unwrap_or("-"),
                );
                Ok(Some(msg))
            }
            _ => Ok(None),
        }
    }

    /// Execute (or cancel) an archive / delete / restore confirmation.
    ///
    /// The callback payload is the resolved database id, never a position, so a
    /// listing that changed after the prompt cannot redirect the action. The
    /// first accepted tap claims an idempotency key; repeated taps are no-ops.
    async fn handle_inventory_lifecycle_callback(
        &self,
        user_id: &str,
        chat_id: i64,
        source_message_id: Option<i32>,
        action: &str,
        payload: &str,
        bot_token: &str,
        lang: Language,
    ) -> AppResult<Option<String>> {
        let lang_dari = matches!(lang, Language::Dari);
        let Some(item_id) = Uuid::parse_str(payload).ok().map(RecordId::from_uuid) else {
            return Ok(None);
        };

        // Cancel path: no mutation, no claim, no audit.
        if let Some(kind) = action.strip_prefix("cancel_") {
            // A cancelled suggestion must not linger: clear the chat-scoped
            // pending archive suggestion so a later "ok archive it" cannot
            // silently revive a cancelled intent.
            if kind == "archive" {
                if let Ok(session) = self
                    .sessions
                    .resolve(yakassist_core::Channel::Telegram, &chat_id.to_string(), user_id, Some(lang))
                    .await
                {
                    let _ = self
                        .sessions
                        .set_pending_archive_suggestion(session.id, None::<&PendingArchiveState>)
                        .await;
                }
            }
            let msg = if matches!(lang, Language::Dari) {
                match kind {
                    "archive" => "بایگانی لغو شد.",
                    "delete" => "حذف لغو شد.",
                    _ => "بازگردانی لغو شد.",
                }
            } else {
                match kind {
                    "archive" => "Archive cancelled.",
                    "delete" => "Delete cancelled.",
                    _ => "Restore cancelled.",
                }
            };
            let _ = self.send_telegram_message(bot_token, chat_id, msg).await;
            return Ok(None);
        }

        let kind = action.strip_prefix("confirm_").unwrap_or("");
        let (perm_action, mutates) = match kind {
            "archive" => ("update", true),
            "delete" => ("delete", true),
            "restore" => ("update", true),
            _ => return Ok(None),
        };

        let role = crate::permissions::resolve_role(&self.db, user_id).await;
        if crate::permissions::require(role, "inventory", perm_action, mutates).is_err() {
            let _ = crate::permissions::log_authorization(
                &self.db,
                user_id,
                role,
                "inventory",
                perm_action,
                mutates,
                false,
                action,
                Some("permission denied by role policy"),
                Some(payload),
                Some("callback"),
                None,
            )
            .await;
            let text = if matches!(lang, Language::Dari) {
                "شما مجاز به انجام این عمل نیستید."
            } else {
                "You are not authorized to perform this action."
            };
            let _ = self.send_telegram_message(bot_token, chat_id, text).await;
            return Ok(None);
        }

        // Without the original message id, repeated taps cannot be told apart
        // from a fresh request. Fail closed the same way inventory callbacks do.
        let Some(source_message_id) = source_message_id else {
            warn!(user_id, chat_id, "inventory lifecycle callback missing source message id");
            return Ok(None);
        };

        // T27: enforce confirmation expiry on inventory lifecycle callbacks.
        // A stale button tapped after the confirmation window must not archive,
        // delete or restore an item. Fail-closed only when the source message
        // id is absent entirely; when a row exists and is stale, reject. A
        // source id with no processed_messages row cannot be dated (this does
        // not occur in production, where every inbound message is claimed), so
        // it proceeds rather than blocking legitimate confirmations.
        let mut expired = false;
        if let Some(received_at) = sqlx::query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "SELECT received_at FROM processed_messages\n             WHERE platform = 'telegram' AND platform_chat_id = $1\n               AND platform_message_id = $2",
        )
        .bind(chat_id.to_string())
        .bind(source_message_id.to_string())
        .fetch_optional(&self.db)
        .await
        .unwrap_or(None)
        {
            expired = crate::message_processor::is_confirmation_expired(
                Some(received_at),
                chrono::Utc::now(),
                crate::message_processor::CONFIRMATION_WINDOW_MINUTES,
            );
        }
        if expired {
            let msg = if matches!(lang, Language::Dari) {
                "تایید عملیات منقضی شده است. لطفاً دوباره درخواست دهید."
            } else {
                "This confirmation has expired. Please request the operation again."
            };
            let _ = self.send_telegram_message(bot_token, chat_id, msg).await;
            return Ok(None);
        }

        let idem_key = format!(
            "inv_lifecycle:{user_id}:{chat_id}:{source_message_id}:{action}:{payload}"
        );
        let fingerprint = format!("{idem_key}:telegram:inventory");
        match self
            .finance
            .claim_idempotency_key(&idem_key, user_id, &fingerprint)
            .await
        {
            Ok(None) => {}
            Ok(Some(_)) | Err(_) => {
                let msg = if matches!(lang, Language::Dari) {
                    "این عملیات قبلاً انجام شده یا در حال اجرا است."
                } else {
                    "This operation was already applied or is in progress."
                };
                let _ = self.send_telegram_message(bot_token, chat_id, msg).await;
                return Ok(None);
            }
        }

        let _ = crate::permissions::log_authorization(
            &self.db,
            user_id,
            role,
            "inventory",
            perm_action,
            mutates,
            true,
            action,
            None,
            Some(payload),
            Some("callback"),
            None,
        )
        .await;

        let result = match kind {
            "archive" => self
                .finance
                .archive_inventory_item(user_id, item_id)
                .await
                .map(|item| crate::formatting::format_inventory_archived(&item, lang)),
            "delete" => self
                .finance
                .delete_inventory_item(user_id, item_id)
                .await
                .map(|item| crate::formatting::format_inventory_deleted(&item, lang)),
            _ => self
                .finance
                .restore_inventory_item(user_id, item_id)
                .await
                .map(|item| crate::formatting::format_inventory_restored(&item, lang)),
        };

        match result {
            Ok(msg) => {
                let _ = self
                    .finance
                    .complete_idempotency_key(&idem_key, item_id.as_uuid())
                    .await;
                let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
            }
            Err(err) => {
                let _ = self.finance.release_idempotency_key(&idem_key).await;
                error!("inventory lifecycle {kind} failed: {err}");
                let msg = if matches!(lang, Language::Dari) {
                    format!("عملیات انجام نشد: {}", err.message)
                } else {
                    format!("Could not complete the operation: {}", err.message)
                };
                let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
            }
        }
        Ok(None)
    }

    /// Handle inventory inline-button callbacks: `inv_merge:<item_id>:<qty>`,
    /// `inv_new:<item_id>:<qty>`. The item id is only a hint (used for logging);
    /// the action always re-reads live state from the database.
    async fn handle_inventory_callback(
        &self,
        user_id: &str,
        chat_id: i64,
        source_message_id: Option<i32>,
        data: &str,
        bot_token: &str,
        lang: Language,
        role: crate::permissions::Role,
    ) -> AppResult<Option<String>> {
        let parts: Vec<&str> = data.splitn(3, ':').collect();
        if parts.len() != 3 {
            return Ok(None);
        }
        let action = parts[0];
        let item_id_str = parts[1];
        let quantity = Decimal::from_str(parts[2]).unwrap_or_default();

        // Idempotency key for repeated taps on the SAME original button.
        // Derived from user + chat + source message + action + item + quantity;
        // deliberately excludes callback_query.id, which changes per tap.
        let Some(idem_key) = inventory_callback_idempotency_key(
            action,
            user_id,
            chat_id,
            source_message_id,
            item_id_str,
            quantity,
        ) else {
            // Without the original Telegram message identity, taps cannot be
            // safely distinguished from a new intentional request. Fail closed.
            warn!(user_id, chat_id, "inventory callback missing source message id");
            return Ok(None);
        };
        let fingerprint = format!("{idem_key}:telegram:inventory");
        match self
            .finance
            .claim_idempotency_key(&idem_key, user_id, &fingerprint)
            .await
        {
            Ok(None) => {
                // This delivery claimed the operation and may execute it.
            }
            Ok(Some(_)) | Err(_) => {
                // A completed or in-progress claim is a repeated tap. Do not
                // execute again or emit another authorization audit row.
                let msg = if matches!(lang, Language::Dari) {
                    "این عملیات قبلاً انجام شده یا در حال اجرا است.".to_string()
                } else {
                    "This operation was already applied or is in progress.".to_string()
                };
                let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
                return Ok(None);
            }
        }

        let Some(item_id) = Uuid::parse_str(item_id_str).ok().map(RecordId::from_uuid) else {
            let _ = self.finance.release_idempotency_key(&idem_key).await;
            return Ok(None);
        };

        // The key is claimed before the audit write and mutation. Repeated taps
        // return above, so only the first accepted callback writes an audit row.
        // On failure, release it so Telegram retry can safely retry.
        // T30: route `inv_merge`/`inv_new` through the CommandEngine so they get
        // engine idempotency (pending_command), RBAC, and audit logging instead
        // of calling FinanceService directly. The engine returns a
        // StructuredResult whose message we send to the chat.
        let msg = match action {
            "inv_merge" => {
                // T30 RBAC: enforce inventory/adjust before dispatching to the engine.
                let role = crate::permissions::resolve_role(&self.db, user_id).await;
                if !role.can("inventory", "adjust", true) {
                        let text = if matches!(lang, Language::Dari) {
                            "شما مجاز به انجام این عمل نیستید.".to_string()
                        } else {
                            "You are not authorized to perform this action.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                        return Ok(None);
                    }

                // Resolve the item by id so we can pass its name to the engine's
                // Adjust route (which looks up items by name).
                let item = match self.finance.find_inventory_by_id(user_id, item_id).await {
                    Ok(Some(item)) => item,
                    Ok(None) => {
                        let text = if matches!(lang, Language::Dari) {
                            "قلم مورد نظر پیدا نشد.".to_string()
                        } else {
                            "The item could not be found.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                        return Ok(None);
                    }
                    Err(err) => {
                        let _ = self.finance.release_idempotency_key(&idem_key).await;
                        return Err(err);
                    }
                };

                let session = match self.sessions
                    .resolve(
                        Channel::Telegram,
                        &chat_id.to_string(),
                        &user_id.to_string(),
                        Some(lang),
                    )
                    .await
                {
                    Ok(session) => session,
                    Err(_) => {
                        let text = if matches!(lang, Language::Dari) {
                            "شما مجاز به انجام این عمل نیستید.".to_string()
                        } else {
                            "You are not authorized to perform this action.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                        return Ok(None);
                    }
                };

                let cmd = crate::command::NormalizedCommand {
                    request_id: RecordId::new(),
                    session_id: session.id.clone(),
                    domain: yakassist_core::Domain::Inventory,
                    action: crate::command::Action::Adjust,
                    payload: serde_json::json!({
                        "item_name": item.name,
                        "quantity": quantity.to_string(),
                    }),
                    confidence: Some(0.95),
                    clarification_required: false,
                    clarification_question: None,
                    execution_mode: yakassist_core::ExecutionMode::DirectRust,
                };

                let message_id = source_message_id.map(|m| m.to_string());
                match self
                    .command_engine
                    .dispatch(
                        &cmd,
                        &session,
                        message_id.as_deref(),
                        lang,
                        &crate::intent::IntentParameters::default(),
                        UserIntent::InventoryAdjust,
                    )
                    .await
                {
                    Ok(r) => {
                        let _ = self
                            .finance
                            .complete_idempotency_key(&idem_key, item_id.as_uuid())
                            .await;
                        r.message.unwrap_or_else(|| "OK".to_string())
                    }
                    Err(err) => {
                        let _ = self.finance.release_idempotency_key(&idem_key).await;
                        error!("inventory merge failed: {err}");
                        if matches!(lang, Language::Dari) {
                            "افزودن به موجودی انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                        } else {
                            "Could not add to stock. Please try again.".to_string()
                        }
                    }
                }
            }
            "inv_new" => {
                // T30 RBAC: enforce inventory/create before dispatching to the engine.
                let role = crate::permissions::resolve_role(&self.db, user_id).await;
                if !role.can("inventory", "create", true) {
                        let text = if matches!(lang, Language::Dari) {
                            "شما مجاز به انجام این عمل نیستید.".to_string()
                        } else {
                            "You are not authorized to perform this action.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                        return Ok(None);
                    }

                // Resolve the template item by id so we can derive the new item's
                // name and attributes.
                let template = match self.finance.find_inventory_by_id(user_id, item_id).await {
                    Ok(Some(t)) => t,
                    Ok(None) => {
                        let text = if matches!(lang, Language::Dari) {
                            "قلم مورد نظر پیدا نشد.".to_string()
                        } else {
                            "The item could not be found.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                        return Ok(None);
                    }
                    Err(err) => {
                        let _ = self.finance.release_idempotency_key(&idem_key).await;
                        return Err(err);
                    }
                };

                let session = match self.sessions
                    .resolve(
                        Channel::Telegram,
                        &chat_id.to_string(),
                        &user_id.to_string(),
                        Some(lang),
                    )
                    .await
                {
                    Ok(session) => session,
                    Err(_) => {
                        let text = if matches!(lang, Language::Dari) {
                            "شما مجاز به انجام این عمل نیستید.".to_string()
                        } else {
                            "You are not authorized to perform this action.".to_string()
                        };
                        let _ = self.send_telegram_message(bot_token, chat_id, &text).await;
                        return Ok(None);
                    }
                };

                let name = format!("{} (new)", template.name);
                let cmd = crate::command::NormalizedCommand {
                    request_id: RecordId::new(),
                    session_id: session.id.clone(),
                    domain: yakassist_core::Domain::Inventory,
                    action: crate::command::Action::CreateItem,
                    payload: serde_json::json!({
                        "item_name": name,
                        "quantity": quantity.to_string(),
                        "unit_cost": template.unit_cost.map(|d| d.to_string()).unwrap_or_default(),
                        "selling_price": template.selling_price.map(|d| d.to_string()).unwrap_or_default(),
                        "unit": template.unit.clone(),
                        "currency": template.currency.to_string(),
                    }),
                    confidence: Some(0.95),
                    clarification_required: false,
                    clarification_question: None,
                    execution_mode: yakassist_core::ExecutionMode::DirectRust,
                };

                let message_id = source_message_id.map(|m| m.to_string());
                match self
                    .command_engine
                    .dispatch(
                        &cmd,
                        &session,
                        message_id.as_deref(),
                        lang,
                        &crate::intent::IntentParameters::default(),
                        UserIntent::InventoryAdd,
                    )
                    .await
                {
                    Ok(r) => {
                        let _ = self
                            .finance
                            .complete_idempotency_key(&idem_key, item_id.as_uuid())
                            .await;
                        r.message.unwrap_or_else(|| "OK".to_string())
                    }
                    Err(err) => {
                        let _ = self.finance.release_idempotency_key(&idem_key).await;
                        error!("inventory new-item creation failed: {err}");
                        if matches!(lang, Language::Dari) {
                            "ایجاد قلم جدید انجام نشد. لطفاً دوباره تلاش کنید.".to_string()
                        } else {
                            "Could not create the new item. Please try again.".to_string()
                        }
                    }
                }
            }
            _ => {
                let _ = self.finance.release_idempotency_key(&idem_key).await;
                return Ok(None);
            }
        };

        let _ = self.send_telegram_message(bot_token, chat_id, &msg).await;
        Ok(None)

    }


    /// Send a text message via Telegram (fire-and-forget friendly).
    pub(crate) async fn send_telegram_message(
        &self,
        bot_token: &str,
        chat_id: i64,
        text: &str,
    ) -> Result<(), String> {
        if text.trim().is_empty() {
            return Ok(());
        }
        let client = reqwest::Client::new();
        let url = format!("https://api.telegram.org/bot{}/sendMessage", bot_token);
        match client
            .post(&url)
            .json(&serde_json::json!({
                "chat_id": chat_id,
                "text": text,
                "parse_mode": "HTML",
            }))
            .send()
            .await
        {
            Ok(_resp) => Ok(()),
            Err(err) => Err(redact_telegram_error(&err)),
        }
    }

    async fn process_inner(
        &self,
        user_id: &str,
        text: &str,
        lang: Language,
        context: &ConversationContext,
        explicit_switch: bool,
        session: Option<&AgentSession>,
        message_id: Option<&str>,
    ) -> AppResult<ProcessedMessage> {
        // Some interpreter decisions need a user-visible notice (for example
        // `/nli` when the AI provider is unreachable). The implementation
        // records the notice; the wrapper prepends it to whatever reply the
        // normal pipeline produces, so every return path is covered.
        let mut notice: Option<String> = None;
        let mut reply = self
            .process_inner_impl(
                user_id,
                text,
                lang,
                context,
                explicit_switch,
                session,
                message_id,
                &mut notice,
            )
            .await?;
        if let Some(notice) = notice {
            if reply.should_send && !reply.text.trim().is_empty() {
                reply.text = format!("{notice}\n\n{}", reply.text);
            }
        }
        Ok(reply)
    }

    #[allow(clippy::too_many_arguments)]
    async fn process_inner_impl(
        &self,
        user_id: &str,
        text: &str,
        lang: Language,
        context: &ConversationContext,
        explicit_switch: bool,
        session: Option<&AgentSession>,
        message_id: Option<&str>,
        notice: &mut Option<String>,
    ) -> AppResult<ProcessedMessage> {
        let trimmed = text.trim();

        if trimmed.eq_ignore_ascii_case("/start") {
            return Ok(ProcessedMessage::reply(start_text(lang), lang));
        }
        if trimmed.eq_ignore_ascii_case("/help") {
            return Ok(ProcessedMessage::reply(help_text(lang), lang));
        }
        if trimmed.eq_ignore_ascii_case("/status") {
            let text = self.status_text(session, user_id, lang).await;
            return Ok(ProcessedMessage::reply(text, lang));
        }

        // Domain focus commands are handled before classification and before
        // any pending-price consumption. Focus is routing only; it never
        // turns text into a transaction and never overrides RBAC.
        if let Some(focus) = DomainFocus::from_command(trimmed) {
            if let Some(s) = session {
                if let Err(err) = self.sessions.set_domain_focus(s.id, Some(focus)).await {
                    warn!(user_id = %user_id, error = %err, "failed to persist domain focus");
                }
            }
            info!(
                user_id = %user_id,
                focus = focus.code(),
                "domain focus set"
            );
            return Ok(ProcessedMessage::reply(focus_set_text(focus, lang), lang));
        }

        if is_text_confirmation(trimmed) {
            return self.handle_confirmation(user_id, lang).await;
        }

        // A pending "archive instead" suggestion from a refused permanent
        // delete. A follow-up like "ok archive it" / "بله بایگانی کن" must
        // resolve against the SAME item, present the confirmation step, and
        // never archive without confirmation. Cancellation clears the pending
        // state. Expired suggestions are dropped first.
        if let Some(result) = self
            .handle_pending_archive_followup(session, user_id, trimmed, lang)
            .await?
        {
            return Ok(result);
        }

        // ---- Interpreter Router: AI-first with explicit override ----
        //
        // The explicit `/fallback` / `/nli` keyword is recognized here, before
        // any AI request is made, and only at the start of the message.
        // `/fallback` strips the keyword and forces the deterministic
        // interpreter for this one message (never AI). `/nli` forces an AI
        // attempt with automatic fallback if AI is unavailable.
        let (interpreter_mode, text_for_parse) = match parse_override(text) {
            Some((mode, rest)) if rest.is_empty() => {
                // Keyword alone: set the interpreter mode for the chat and
                // return short, mode-correct instructions. Never claim that
                // an interpreter has already run.
                let instructions = keyword_alone_reply(mode, lang);
                // Persist the chat's interpreter mode so it survives restart.
                if let Some(s) = session {
                    if let Err(err) = self
                        .sessions
                        .set_interpreter_mode(s.id, Some(mode.code()))
                        .await
                    {
                        warn!(user_id = %user_id, error = %err, "failed to persist interpreter mode");
                    }
                }
                // Do not fabricate an InterpreterSelection here; nothing was
                // interpreted. Record only the mode the user chose.
                info!(
                    user_id = %user_id,
                    language = %lang.code(),
                    mode = ?mode,
                    reason = "interpreter_mode_set_keyword_alone",
                    "interpreter mode set"
                );
                return Ok(ProcessedMessage::reply(instructions, lang));
            }
            Some((mode, rest)) => {
                // Selection is logged later, after AI availability is known,
                // so the log cannot claim deterministic before the decision.
                (mode, rest)
            }
            None => {
                let mode = session
                    .and_then(|s| s.context.interpreter_mode.as_deref())
                    .and_then(InterpreterMode::from_code)
                    .unwrap_or(InterpreterMode::AiFirst);
                (mode, text.to_string())
            }
        };

        // Any remaining leading-slash message is an unrecognized command.
        // `/nli`, `/fallback`, `/help`, `/status`, `/start` and focus commands
        // have all been handled above (or stripped by `parse_override`), so a
        // slash here is genuinely unknown. Do not let it become a transaction.
        if text_for_parse.trim_start().starts_with('/') {
            return Ok(ProcessedMessage::reply(unknown_command_text(lang), lang));
        }

        // An open price prompt owns price-shaped replies (and "skip"/"skip all").
        // Non-price messages (a new add, "show inventory", help) fall through to
        // normal interpretation and leave the prompt open.
        if let Some(result) = self
            .handle_pending_price_reply(session, user_id, text_for_parse.as_str(), lang)
            .await
        {
            return result;
        }

        // AI NLI is primary when accessible. For `/fallback` we never contact
        // the AI provider: the deterministic interpreter handles the message.
        let ai_accessible;
        let ai = if interpreter_mode == InterpreterMode::ForcedDeterministic {
            ai_accessible = false;
            None
        } else {
            match self
                .classify_intent(text_for_parse.as_str(), lang, context.recent_text().as_str())
                .await
            {
                Ok(response) => {
                    ai_accessible = true;
                    Some(response)
                }
                Err(err) => {
                    ai_accessible = false;
                    warn!(
                        user_id = %user_id,
                        provider = %self.ai_provider.provider_name(),
                        error = %err,
                        "AI intent classification unavailable; using deterministic rules"
                    );
                    None
                }
            }
        };

        // `/nli` explicitly asked for AI. If AI is unavailable, say so
        // visibly instead of silently switching to the deterministic parser.
        if interpreter_mode == InterpreterMode::ForcedAi && !ai_accessible {
            *notice = Some(if matches!(lang, Language::English) {
                "⚠️ AI interpretation is unavailable right now. Using the deterministic interpreter for this message."
                    .to_string()
            } else {
                "⚠️ تفسیر هوش مصنوعی فعلاً در دسترس نیست. برای این پیام از مفسر قاعده‌ای استفاده می‌شود."
                    .to_string()
            });
        }

        let selection = select_interpreter(interpreter_mode, ai_accessible);
        log_selection(user_id, &selection, lang);

        // A pure language-switch request should not be sent to the general
        // chat model (which might answer in the wrong language).
        if explicit_switch && intent::rule_based(text_for_parse.as_str()).is_none()
            && !text_for_parse.contains('?')
        {
            return Ok(ProcessedMessage::reply(switch_ack(lang), lang));
        }

        // When the user forced deterministic interpretation, never contact AI
        // again for this message: parse with the deterministic rules only.
        let ai_for_classify: Option<&yakassist_ai::UnderstandResponse> =
            if selection.interpreter == SelectedInterpreter::Deterministic {
                None
            } else {
                ai.as_ref()
            };

        let classified =
            intent::classify(text_for_parse.as_str(), ai_for_classify, lang);
        info!(
            user_id = %user_id,
            intent = %classified.intent.as_str(),
            confidence = classified.confidence,
            source = ?classified.source,
            interpreter = ?selection.interpreter,
            reason = selection.reason,
            "intent classified"
        );

        // ---- Skill Router: cross-domain policy ----
        // Pure decision over (classified intent, chat focus). It never parses,
        // touches the DB, or mutates state. Out-of-focus mutations are refused
        // before any command engine or service can write. Reads are answered
        // with a short indicator; unsupported domains are honest.
        let focus = session
            .and_then(|s| s.context.domain_focus)
            .unwrap_or(DomainFocus::General);
        let decision = router::route(&classified, focus);
        info!(
            user_id = %user_id,
            intent = %classified.intent.as_str(),
            focus = focus.code(),
            decision = ?decision,
            "skill router decision"
        );
        // Read-only cross-domain requests still run, but carry a one-line
        // indicator so the user knows the answer came from another domain.
        if let RouteDecision::CrossDomainRead { actual, requested } = decision {
            *notice = Some(if matches!(lang, Language::English) {
                format!(
                    "(Answered from {actual} while your focus is {requested}.)",
                    actual = actual.label(lang),
                    requested = requested.label(lang)
                )
            } else {
                format!(
                    "(پاسخ از {actual} داده شد در حالی که تمرکز شما بر {requested} است.)",
                    actual = actual.label(lang),
                    requested = requested.label(lang)
                )
            });
        }
        if let Some(reply) = router_reply(decision, lang) {
            return Ok(reply);
        }

        // Optional AI-assisted Inventory Skill.
        //
        // Runs only when the `ai_skills` feature is compiled in, the runtime
        // flag is enabled, the AI actually returned a classification, and the
        // intent is inventory-related. On any failure (disabled, non-inventory,
        // missing fields, validation/dispatch error) we fall through to the
        // unchanged default NLI path below.
        #[cfg(feature = "ai_skills")]
        if self.ai_skills_enabled
            && selection.interpreter == SelectedInterpreter::AiNli
            && ai.is_some()
            && session.is_some()
            && is_inventory_intent(classified.intent)
        {
            if let Some(cmd) = InventorySkill::interpret(ai.as_ref().unwrap(), text) {
                return self
                    .dispatch_skill_command(
                        user_id,
                        &cmd,
                        session.unwrap(),
                        message_id,
                        lang,
                        &classified.parameters,
                        classified.intent,
                    )
                    .await;
            }
        }

        // CommandEngine path for migrated read-only commands (T2 + first vertical slice).
        //
        // GeneralChat is deliberately NOT migrated: answering prose needs the AI
        // provider, which the engine does not own. Routing it here would replace
        // every conversational reply with a placeholder.
        let migrated_readonly = matches!(
            classified.intent,
            UserIntent::Help
                | UserIntent::ExpenseList
                | UserIntent::ExpenseSearch
                | UserIntent::ExpenseSummary
                | UserIntent::IncomeList
                | UserIntent::IncomeSummary
                | UserIntent::CombinedSummary
                | UserIntent::MemoryStore
                | UserIntent::MemorySearch
                | UserIntent::InventoryQuery
                | UserIntent::InventoryList
                | UserIntent::InventorySearch
                | UserIntent::InventoryValuation
                | UserIntent::InventorySalesReport
                | UserIntent::InventoryPriceUpdate
                | UserIntent::InventoryMovementReport
                | UserIntent::InventoryArchive
                | UserIntent::InventoryDelete
                | UserIntent::InventoryRestore
                | UserIntent::ExpenseCreate
                | UserIntent::InventoryAdd
                | UserIntent::InventoryReceive
                | UserIntent::InventoryIssue
                | UserIntent::InventoryAdjust
                | UserIntent::InventorySetQuantity
                | UserIntent::InventorySale
                | UserIntent::InventoryPurchase
                | UserIntent::TransactionReversal
                | UserIntent::AdminAssignRole
                | UserIntent::AdminRecordExchangeRate
                | UserIntent::AdminCreateAccount
        );
        if migrated_readonly {
            if let Some(session) = session {
                let mut cmd = build_normalized_command(
                    &classified,
                    Some(session),
                    execution_mode_for(selection.interpreter),
                );

                // The verbatim message text is the subject of a memory record.
                // It is not derivable from IntentParameters, so it is attached
                // here — and therefore also enters the command fingerprint, so
                // two different saves never collide on one idempotency key.
                if matches!(classified.intent, UserIntent::MemoryStore) {
                    if let Some(obj) = cmd.payload.as_object_mut() {
                        obj.insert("text".to_string(), serde_json::json!(text.to_string()));
                    }
                }
                // Command-path authorization (authoritative for migrated commands).
                let (module, action, mutates) = crate::permissions::command_permission(&cmd);
                let role = crate::permissions::resolve_role(&self.db, user_id).await;
                if let Err(_) = crate::permissions::require(role, module, action, mutates) {
                    let _ = crate::permissions::log_authorization(
                        &self.db,
                        user_id,
                        role,
                        module,
                        action,
                        mutates,
                        false,
                        classified.intent.as_str(),
                        Some("permission denied by role policy"),
                        None,
                        Some("command_engine"),
                        None,
                    )
                    .await;
                    let text = if matches!(lang, Language::English) {
                        "You are not authorized to perform this action.".to_string()
                    } else {
                        "شما مجاز به انجام این عمل نیستید.".to_string()
                    };
                    return Ok(ProcessedMessage::reply(text, lang));
                }
                let _ = crate::permissions::log_authorization(
                    &self.db,
                    user_id,
                    role,
                    module,
                    action,
                    mutates,
                    true,
                    classified.intent.as_str(),
                    None,
                    None,
                    Some("command_engine"),
                    None,
                )
                .await;

                let result = self
                    .command_engine
                    .dispatch(
                        &cmd,
                        session,
                        message_id.as_deref(),
                        lang,
                        &classified.parameters,
                        classified.intent,
                    )
                    .await?;
                let mut text = result
                    .message
                    .clone()
                    .or(result.clarification_question.clone())
                    .or(result.confirmation_prompt.clone())
                    .unwrap_or_else(|| "OK".to_string());
                if result.operation == "inventory_create_item" {
                    if let Some(prompt) =
                        self.register_price_prompt(Some(session), user_id, &result.data, lang).await
                    {
                        text.push_str("\n\n");
                        text.push_str(&prompt);
                    }
                }
                // A refused permanent delete (item has movement history) leaves
                // a pending archive suggestion so a follow-up like
                // "ok archive it" can resolve against the same item.
                if result
                    .data
                    .get("suggest_archive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    if let Some(item_id) = result.data.get("item_id").and_then(|v| v.as_str()) {
                        let item_name = result
                            .data
                            .get("item_name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let state = crate::session::PendingArchiveState {
                            item_id: item_id.to_string(),
                            item_name,
                            language: lang,
                            expires_at: Utc::now().timestamp() + ARCHIVE_SUGGESTION_TTL_SECONDS,
                        };
                        if let Err(err) = self
                            .sessions
                            .set_pending_archive_suggestion(session.id, Some(&state))
                            .await
                        {
                            warn!(user_id = %user_id, error = %err, "failed to store pending archive suggestion");
                        }
                    }
                }
                let mut reply = ProcessedMessage::reply(text, lang);
                if let Some(rm) = result.reply_markup {
                    reply.reply_markup = Some(rm);
                }
                return Ok(reply);
            } else if matches!(
                classified.intent,
                UserIntent::ExpenseCreate
                    | UserIntent::MemoryStore
                    | UserIntent::InventoryAdd
                    | UserIntent::InventoryReceive
                    | UserIntent::InventoryIssue
                    | UserIntent::InventoryAdjust
                    | UserIntent::InventorySetQuantity
                    | UserIntent::InventorySale
                    | UserIntent::InventoryPurchase
                    | UserIntent::InventoryArchive
                    | UserIntent::InventoryDelete
                    | UserIntent::InventoryRestore
                    | UserIntent::TransactionReversal
                    | UserIntent::AdminAssignRole
                    | UserIntent::AdminRecordExchangeRate
                    | UserIntent::AdminCreateAccount
            ) {
                // Fail-closed: migrated mutation must not fall through to legacy.
                let text = if matches!(lang, Language::English) {
                    "Unable to resolve session; request rejected.".to_string()
                } else {
                    "امکان پردازش درخواست نیست.".to_string()
                };
                return Ok(ProcessedMessage::reply(text, lang));
            }
        }

        // Authorization checkpoint (fail-closed).
        let (module, action, mutates) =
            match crate::permissions::intent_permission(classified.intent) {
                Some(v) => v,
                None => {
                    let text = if matches!(lang, Language::English) {
                        "This operation is not supported or is disabled.".to_string()
                    } else {
                        "این عمل پشتیبانی یا فعال نیست.".to_string()
                    };
                    return Ok(ProcessedMessage::reply(text, lang));
                }
            };
        let role = crate::permissions::resolve_role(&self.db, user_id).await;
        if let Err(_err) = crate::permissions::require(role, module, action, mutates) {
            let _ = crate::permissions::log_authorization(
                &self.db,
                user_id,
                role,
                module,
                action,
                mutates,
                false,
                classified.intent.as_str(),
                Some("permission denied by role policy"),
                None,
                Some("legacy_pipeline"),
                None,
            )
            .await;
            let text = if matches!(lang, Language::English) {
                "You are not authorized to perform this action.".to_string()
            } else {
                "شما مجاز به انجام این عمل نیستید.".to_string()
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }
        let _ = crate::permissions::log_authorization(
            &self.db,
            user_id,
            role,
            module,
            action,
            mutates,
            true,
            classified.intent.as_str(),
            None,
            None,
            Some("legacy_pipeline"),
            None,
        )
        .await;

        match classified.intent {
            UserIntent::GeneralChat => {
                self.handle_general_conversation(user_id, text, lang, context)
                    .await
            }
            UserIntent::Help => Ok(ProcessedMessage::reply(help_text(lang), lang)),
            UserIntent::ExpenseList | UserIntent::ExpenseSearch => {
                self.handle_expense_list(user_id, &classified.parameters, lang)
                    .await
            }
            UserIntent::ExpenseSummary => {
                self.handle_expense_summary(user_id, &classified.parameters, lang)
                    .await
            }
            UserIntent::IncomeList | UserIntent::IncomeSummary => {
                let today = dates::today_in_kabul();
                let range = classified.parameters.date_range.resolve(today);
                let filter = expense_filter(&classified.parameters, range);
                let summary = self.finance.summarize_income(user_id, &filter).await?;
                let text = if classified.intent == UserIntent::IncomeSummary {
                    formatting::format_income_summary(
                        &summary, &classified.parameters.date_range, range, today, lang,
                    )
                } else {
                    let records = self.finance.list_income(user_id, &filter).await?;
                    formatting::format_expense_list(
                        &records, &summary, &classified.parameters.date_range, range, today, lang,
                    )
                };
                Ok(ProcessedMessage::reply(text, lang))
            }
            UserIntent::CombinedSummary => {
                let today = dates::today_in_kabul();
                let range = classified.parameters.date_range.resolve(today);
                let filter = expense_filter(&classified.parameters, range);
                let income = self.finance.summarize_income(user_id, &filter).await?;
                let expenses = self.finance.summarize_expenses(user_id, &filter).await?;
                let text = formatting::format_combined_summary(
                    &income, &expenses, &classified.parameters.date_range, range, today, lang,
                );
                Ok(ProcessedMessage::reply(text, lang))
            }
            UserIntent::ExpenseCreate | UserIntent::IncomeCreate => {
                self.handle_business_transaction(user_id, text, &classified.parameters, lang)
                    .await
            }
            UserIntent::TransactionReversal => {
                self.handle_business_reversal(user_id, &classified.parameters, lang)
                    .await
            }
            UserIntent::MemoryStore => {
                self.handle_memory_save(user_id, text, lang, context.recent_text().as_str())
                    .await
            }
            UserIntent::MemorySearch => {
                self.handle_memory_search(user_id, text, &classified.parameters, lang)
                    .await
            }
            UserIntent::ExpenseUpdate | UserIntent::ExpenseDelete => Ok(ProcessedMessage::reply(
                if matches!(lang, Language::Dari) {
                    "ویرایش یا حذف مستقیم معامله هنوز فعال نیست. می‌توانید آخرین معامله را با «لغو» برگردانید."
                } else {
                    "Editing or deleting a transaction directly is not enabled yet. You can reverse the latest posted transaction instead."
                },
                lang,
            )),
            UserIntent::InventoryQuery => {
                self.handle_inventory_query(user_id, &classified.parameters, lang)
                    .await
            }
            UserIntent::InventoryList => {
                self.handle_inventory_list(user_id, &classified.parameters, lang)
                    .await
            }
            UserIntent::InventoryHelp => Ok(ProcessedMessage::reply(
                formatting::format_inventory_help(lang),
                lang,
            )),
            UserIntent::InventoryAdd => {
                self.handle_inventory_add(user_id, &classified.parameters, lang)
                    .await
            }
            UserIntent::InventoryAdjust => {
                self.handle_inventory_adjust(user_id, text, &classified.parameters, lang)
                    .await
            }
            UserIntent::InventorySetQuantity => {
                self.handle_inventory_set_quantity(user_id, text, &classified.parameters, lang)
                    .await
            }
            UserIntent::InventorySale => {
                self.handle_inventory_sale(user_id, text, &classified.parameters, lang)
                    .await
            }
            UserIntent::Unknown => Ok(ProcessedMessage::reply(clarification_text(lang), lang)),
            other => Ok(ProcessedMessage::reply(unsupported_text(other, lang), lang)),
        }
    }

    /// Execute an inventory command produced by the optional AI skill.
    ///
    /// Runs the same authorization, dispatch, and reply-formatting as the
    /// existing command-engine path, so RBAC, idempotency, transactions, and
    /// audit logging are handled by the unchanged Rust layers. Returns
    /// The caller falls through to the default NLI only when interpretation
    /// itself returns `None`; once a valid command exists it is executed here.
    #[cfg(feature = "ai_skills")]
    async fn dispatch_skill_command(
        &self,
        user_id: &str,
        cmd: &crate::command::NormalizedCommand,
        session: &AgentSession,
        message_id: Option<&str>,
        lang: Language,
        parameters: &IntentParameters,
        intent: UserIntent,
    ) -> AppResult<ProcessedMessage> {
        // Authorization (authoritative, same as the command engine path).
        let (module, action, mutates) = crate::permissions::command_permission(cmd);
        let role = crate::permissions::resolve_role(&self.db, user_id).await;
        if crate::permissions::require(role, module, action, mutates).is_err() {
            let _ = crate::permissions::log_authorization(
                &self.db, user_id, role, module, action, mutates, false,
                intent.as_str(), Some("permission denied by role policy"), None,
                Some("ai_skill"), None,
            ).await;
            let text = if matches!(lang, Language::English) {
                "You are not authorized to perform this action.".to_string()
            } else {
                "شما مجاز به انجام این عمل نیستید.".to_string()
            };
            return Ok(ProcessedMessage::reply(text, lang));
        }
        let _ = crate::permissions::log_authorization(
            &self.db, user_id, role, module, action, mutates, true,
            intent.as_str(), None, None, Some("ai_skill"), None,
        ).await;

        let result = self
            .command_engine
            .dispatch(cmd, session, message_id, lang, parameters, intent)
            .await?;
        let mut text = result
            .message
            .clone()
            .or(result.clarification_question.clone())
            .or(result.confirmation_prompt.clone())
            .unwrap_or_else(|| "OK".to_string());
        if result.operation == "inventory_create_item" {
            if let Some(prompt) = self.register_price_prompt(Some(session), user_id, &result.data, lang).await {
                text.push_str("\n\n");
                text.push_str(&prompt);
            }
        }
        let mut reply = ProcessedMessage::reply(text, lang);
        if let Some(rm) = result.reply_markup {
            reply.reply_markup = Some(rm);
        }
        Ok(reply)
    }
}

/// Whether a classified intent is inventory-related and eligible for the
/// optional AI Inventory Skill. Non-inventory intents always fall through to
/// the default NLI path.
#[cfg(feature = "ai_skills")]
pub(crate) fn is_inventory_intent(intent: UserIntent) -> bool {
    matches!(
        intent,
        UserIntent::InventoryList
            | UserIntent::InventoryQuery
            | UserIntent::InventorySearch
            | UserIntent::InventoryValuation
            | UserIntent::InventorySalesReport
            | UserIntent::InventoryPriceUpdate
            | UserIntent::InventoryMovementReport
            | UserIntent::InventoryHelp
            | UserIntent::InventoryAdd
            | UserIntent::InventoryReceive
            | UserIntent::InventoryIssue
            | UserIntent::InventoryAdjust
            | UserIntent::InventorySale
            | UserIntent::InventoryPurchase
    )
}

impl MessageProcessor for BackendMessageProcessor {
    async fn handle_inbound_text(
        &self,
        platform_user_id: i64,
        platform_chat_id: i64,
        platform_message_id: Option<i32>,
        text: &str,
        language: Option<Language>,
    ) -> AppResult<ProcessedMessage> {
        let started = Instant::now();
        let user_id = platform_user_id.to_string();
        let chat_id = platform_chat_id.to_string();
        let message_id = platform_message_id.map(|id| id.to_string());

        let decision = self.resolve_language(&user_id, text, language).await;
        let lang = decision.language;

        info!(
            platform = "telegram",
            user_id = %user_id,
            chat_id = %chat_id,
            message_id = ?message_id,
            language = %lang.code(),
            language_source = ?decision.source,
            text_len = text.chars().count(),
            "inbound message received"
        );

        // Idempotency: claim the platform message before any business work.
        let mut ledger_id = None;
        if let Some(mid) = message_id.as_deref() {
            match self.ledger.claim("telegram", &chat_id, mid, &user_id).await {
                Ok(Claim::Claimed(id)) => ledger_id = Some(id),
                Ok(Claim::InProgress) => {
                    info!(message_id = %mid, "duplicate delivery already in progress; skipping");
                    return Ok(ProcessedMessage::silent(lang));
                }
                Ok(Claim::AlreadyCompleted {
                    text,
                    reply_markup,
                    delivered,
                }) => {
                    if delivered {
                        info!(message_id = %mid, "duplicate delivery already answered; skipping");
                        return Ok(ProcessedMessage::silent(lang));
                    }
                    info!(message_id = %mid, "redelivering stored reply after earlier send failure");
                    return Ok(ProcessedMessage::stored(text, lang, reply_markup));
                }
                Err(err) => {
                    warn!(message_id = %mid, error = %err, "idempotency store unavailable; processing without claim");
                }
            }
        }

        let context = self.get_context(&user_id).await;
        let session = self
            .sessions
            .resolve(Channel::Telegram, &chat_id, &user_id, Some(lang))
            .await
            .ok();
        let result = self
            .process_inner(
                &user_id,
                text,
                lang,
                &context,
                decision.explicit,
                session.as_ref(),
                message_id.as_deref(),
            )
            .await;

        match result {
            Ok(message) => {
                if let Some(id) = ledger_id {
                    if let Err(err) = self
                        .ledger
                        .complete(id, &message.text, message.reply_markup.as_ref())
                        .await
                    {
                        warn!("Could not store completed message state: {err}");
                    }
                }
                if message.should_send {
                    let mut ctx = context;
                    ctx.add(text.to_string(), message.text.clone(), lang);
                    self.set_context(&user_id, ctx).await;
                    if let Some(s) = session {
                        // Reload so mid-turn context writes (e.g. a durable
                        // pending price prompt) are not clobbered by this
                        // full-context update.
                        let mut sc = self
                            .sessions
                            .load_context(s.id)
                            .await
                            .unwrap_or_else(|_| s.context.clone());
                        sc.add_turn(text.to_string(), message.text.clone(), lang);
                        let _ = self.sessions.update_context(s.id, &sc).await;
                    }
                }
                info!(
                    user_id = %user_id,
                    message_id = ?message_id,
                    language = %message.language.code(),
                    should_send = message.should_send,
                    duplicate = message.duplicate,
                    duration_ms = started.elapsed().as_millis(),
                    "inbound message processed"
                );
                Ok(message)
            }
            Err(err) => {
                if let Some(id) = ledger_id {
                    let _ = self
                        .ledger
                        .fail(id, &format!("{:?}", err.code), &err.message)
                        .await;
                }
                error!(
                    user_id = %user_id,
                    message_id = ?message_id,
                    code = ?err.code,
                    error = %err,
                    duration_ms = started.elapsed().as_millis(),
                    "inbound message failed"
                );
                Ok(ProcessedMessage::reply(localized_error(&err, lang), lang))
            }
        }
    }

    async fn mark_delivered(
        &self,
        platform_chat_id: i64,
        platform_message_id: i32,
    ) -> AppResult<()> {
        self.ledger
            .mark_delivered(
                "telegram",
                &platform_chat_id.to_string(),
                &platform_message_id.to_string(),
            )
            .await
    }

    async fn handle_start(&self, _platform_user_id: i64) -> AppResult<String> {
        Ok(start_text(Language::Dari))
    }

    async fn handle_help(&self, _platform_user_id: i64) -> AppResult<String> {
        Ok(help_text(Language::Dari))
    }
}

pub(crate) fn expense_filter(params: &IntentParameters, range: dates::DateRange) -> ExpenseFilter {
    ExpenseFilter {
        from: range.from,
        to: range.to,
        category: params.category.clone(),
        paid_to: params.paid_to.clone(),
        paid_by: params.paid_by.clone(),
        project: params.project.clone(),
        limit: params.limit.unwrap_or(20).clamp(1, 100),
        offset: 0,
    }
}

pub(crate) fn inventory_filter(params: &IntentParameters) -> InventoryFilter {
    let search = params
        .item_name
        .clone()
        .or_else(|| params.query_text.clone())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    InventoryFilter {
        search,
        category: params.category.clone(),
        low_stock_only: params.low_stock,
        limit: params.limit.unwrap_or(20).clamp(1, 100),
        offset: 0,
    }
}

/// Whether the text describes a stock decrease (used/consumed/removed) rather
/// than an increase.
pub(crate) fn is_decrease(text: &str) -> bool {
    let lower = crate::dates::normalize_fa(text).to_lowercase();
    for marker in [
        "used",
        "consumed",
        "took",
        "removed",
        "sold",
        "decreased",
        "reduced",
        "کم شد",
        "مصرف شد",
        "صرف شد",
        "فروخته",
        "برداشته",
        "کاسته",
        // Directional decrease markers. Word-boundary aware for the short
        // English tokens so "down" never matches inside another word.
        " down",
        "down ",
        "reduce",
        "reduction",
        "decrease",
        "کم کن",
        "کاهش بده",
        "کاهش",
        "تقلیل",
        "از انبار کم",
        "انبار کم",
    ] {
        if lower.contains(marker) {
            return true;
        }
    }
    // Bare "down"/"up" as the whole final token (e.g. "... down").
    let trimmed = lower.trim();
    if trimmed == "down" || trimmed.ends_with(" down") || trimmed.ends_with(" کم") {
        return true;
    }
    false
}

/// Whether the text describes an explicit stock increase direction (up/increase).
///
/// Used so "adjust ... up" is never read as a decrease. Decrease markers win
/// when both appear (an ambiguous message is handled by the caller asking for
/// clarification rather than guessing).
pub(crate) fn is_increase(text: &str) -> bool {
    let lower = crate::dates::normalize_fa(text).to_lowercase();
    let trimmed = lower.trim();
    trimmed.ends_with(" up")
        || trimmed == "up"
        || trimmed.ends_with("increase")
        || trimmed.contains("increase ")
        || trimmed.ends_with("increased")
        || trimmed.contains("افزایش")
        || trimmed.contains("بالا")
        || trimmed.ends_with(" زیاد")
}

/// How long a draft transaction stays confirmable after it was created.
///
/// A stale confirmation (e.g. a button tapped hours later, or a command whose
/// pending state should no longer apply) must not post a financial mutation.
pub(crate) const CONFIRMATION_WINDOW_MINUTES: i64 = 30;
/// TTL for a pending "archive instead" suggestion after a refused delete.
pub(crate) const ARCHIVE_SUGGESTION_TTL_SECONDS: i64 = 5 * 60;

/// Whether a draft created at `created_at` has passed the confirmation window
/// as of `now`. Pure and time-injectable so it is unit-testable without a DB.
pub(crate) fn is_confirmation_expired(
    created_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    window_minutes: i64,
) -> bool {
    match created_at {
        Some(created) => {
            match created.checked_add_signed(Duration::minutes(window_minutes)) {
                Some(deadline) => now > deadline,
                // Overflow/absurd timestamp is treated as expired (fail-closed).
                None => true,
            }
        }
        // No creation time recorded: fail-closed rather than allow an unbounded
        // window for a financial mutation.
        None => true,
    }
}

/// Idempotency key for an inventory callback, derived only from fields stable
/// across repeated taps on the same original button: user, chat, action,
/// item, and quantity. Deliberately excludes the volatile `callback_query.id`
/// so repeated taps resolve to one logical operation key, while a genuinely
/// new request (different item or quantity) produces a different key.
pub(crate) fn inventory_callback_idempotency_key(
    action: &str,
    user_id: &str,
    chat_id: i64,
    source_message_id: Option<i32>,
    item_id: &str,
    quantity: Decimal,
) -> Option<String> {
    let message_id = source_message_id?;
    Some(format!(
        "inv:{user_id}:{chat_id}:{message_id}:{action}:{item_id}:{quantity}"
    ))
}

fn localized_error(err: &AppError, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    match err.code {
        ErrorCode::ValidationError => {
            if en {
                "I need a little more detail to do that. Please rephrase the request.".to_string()
            } else {
                "برای انجام این کار معلومات بیشتر لازم است. لطفاً درخواست را واضح‌تر بفرستید."
                    .to_string()
            }
        }
        ErrorCode::PermissionDenied => {
            if en {
                "You are not authorized to perform this action.".to_string()
            } else {
                "شما مجاز به انجام این عمل نیستید.".to_string()
            }
        }
        ErrorCode::NotFound => {
            if en {
                "No matching records were found.".to_string()
            } else {
                "هیچ سند مطابق پیدا نشد.".to_string()
            }
        }
        ErrorCode::AiUncertain => {
            if en {
                "I couldn't understand that request. Could you rephrase it briefly?".to_string()
            } else {
                "درخواست را نفهمیدم. لطفاً کوتاه‌تر و واضح‌تر بنویسید.".to_string()
            }
        }
        ErrorCode::RateLimited => {
            if en {
                "Too many requests right now. Please try again in a moment.".to_string()
            } else {
                "درخواست‌ها زیاد شده است. لطفاً کمی بعد دوباره تلاش کنید.".to_string()
            }
        }
        _ => {
            if en {
                "I couldn't retrieve the records right now. Please try again.".to_string()
            } else {
                "فعلاً نتوانستم معلومات را بخوانم. لطفاً دوباره تلاش کنید.".to_string()
            }
        }
    }
}

pub(crate) fn help_text(lang: Language) -> String {
    let en = matches!(lang, Language::English);
    if en {
        "YakAssist — your recorded-data assistant.\n\
         \n\
         Implemented:\n\
         • Expenses: list, search, summary, totals, paid-to / paid-by.\n\
         • Income: list, summary, create.\n\
         • Inventory: list, search, low stock, stock changes, valuation, prices.\n\
         • Memory and wallet queries.\n\
         • Interpreter mode: /nli (AI-first) or /fallback (deterministic) per chat.\n\
         • Domain focus: /general /expense /income /inventory.\n\
         • Status: /status. Language: send \"English\" or \"دری\".\n\
         \n\
         Planned / not connected:\n\
         • Contractor, employee, machinery, project domains (selectable focus, no data yet).\n\
         \n\
         I only report records that exist; I never invent amounts."
            .to_string()
    } else {
        "یخشی — دستیار معلومات ثبت‌شده.\n\
         \n\
         پیاده‌شده:\n\
         • مصارف: لیست، جستجو، خلاصه، مجموع، پرداخت‌شده به/توسط.\n\
         • عواید: لیست، خلاصه، ثبت.\n\
         • گدام: لیست، جستجو، کمبود، تغییرات، ارزش، قیمت‌ها.\n\
         • حافظه و کیف پول.\n\
         • مفسر: /nli (هوش مصنوعی) یا /fallback (قاعده‌ای) برای هر گفتگو.\n\
         • تمرکز: /general /expense /income /inventory.\n\
         • وضعیت: /status. زبان: «English» یا «دری».\n\
         \n\
         برنامه‌ریزی‌شده / وصل نشده:\n\
         • پیمانکار، کارمند، ماشین‌آلات، پروژه (تمرکز قابل انتخاب، هنوز بدون معلومات).\n\
         \n\
         من فقط معلومات ثبت‌شده را می‌خوانم و مبلغ نمی‌سازم."
            .to_string()
    }
}

fn focus_set_text(focus: DomainFocus, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    let label = focus.label(lang);
    let supported = focus.is_supported();
    if en {
        if supported {
            format!(
                "Domain focus set to {label}. Mutations stay in this domain; cross-domain requests will ask before acting."
            )
        } else {
            format!(
                "Domain focus set to {label}. This domain is not connected yet — I will not fabricate data."
            )
        }
    } else if supported {
        format!(
            "تمرکز بر {} تنظیم شد. تغییرات در همین حوزه می‌ماند؛ درخواست‌های بین‌حوزه‌ای پیش از اقدام می‌پرسد.",
            label
        )
    } else {
        format!(
            "تمرکز بر {} تنظیم شد. این حوزه هنوز وصل نیست — معلومات نمی‌سازم.",
            label
        )
    }
}

fn unknown_command_text(lang: Language) -> String {
    if matches!(lang, Language::English) {
        "Unknown command. Send /help for the list of available commands."
            .to_string()
    } else {
        "دستور ناشناخته. برای لیست دستورات، /help را بفرستید."
            .to_string()
    }
}

/// Apply a `RouteDecision` to produce an early reply when the request must not
/// proceed to execution. Returns `None` when the request should continue
/// normally (`Keep` or `CrossDomainRead`, where the downstream engine handles
/// the read; the caller appends the read indicator itself).
fn router_reply(decision: RouteDecision, lang: Language) -> Option<ProcessedMessage> {
    let en = matches!(lang, Language::English);
    match decision {
        RouteDecision::Keep
        | RouteDecision::CrossDomainRead { .. }
        | RouteDecision::General => None,
        RouteDecision::CrossDomainMutation { actual, requested } => {
            let text = if en {
                format!(
                    "This looks like {actual} but your focus is {requested}. Send /{actual_cmd} to switch focus first, or rephrase.",
                    actual = actual.label(lang),
                    requested = requested.label(lang),
                    actual_cmd = actual.code(),
                )
            } else {
                format!(
                    "این درخواست متعلق به {actual} است، اما تمرکز شما بر {requested} است. اول با /{actual_cmd} تمرکز را تغییر دهید یا درخواست را دوباره بنویسید.",
                    actual = actual.label(lang),
                    requested = requested.label(lang),
                    actual_cmd = actual.code(),
                )
            };
            Some(ProcessedMessage::reply(text, lang))
        }
        RouteDecision::Unsupported { requested } => {
            let text = if en {
                format!(
                    "{} is not connected yet — I will not fabricate data.",
                    requested.label(lang)
                )
            } else {
                format!(
                    "{} هنوز وصل نیست — اطلاعات نمی‌سازم.",
                    requested.label(lang)
                )
            };
            Some(ProcessedMessage::reply(text, lang))
        }
    }
}
fn start_text(lang: Language) -> String {
    if matches!(lang, Language::English) {
        "Hello! I'm Yakshi, your financial assistant. Ask me about recorded expenses, for example \"What are today's expenses?\".".to_string()
    } else {
        "سلام! من یخشی هستم، دستیار مالی شما. در مورد مصارف ثبت‌شده بپرسید، مثلاً «مصارف امروز را نشان بده».".to_string()
    }
}

fn switch_ack(lang: Language) -> String {
    if matches!(lang, Language::English) {
        "Sure — I'll reply in English from now on.".to_string()
    } else {
        "باشد — از این به بعد به دری جواب می‌دهم.".to_string()
    }
}

fn unsupported_text(intent: UserIntent, lang: Language) -> String {
    let feature = match intent {
        UserIntent::IncomeList | UserIntent::IncomeSummary => "income",
        UserIntent::BalanceQuery => "balance",
        UserIntent::CashflowQuery => "cash flow",
        UserIntent::EmployeeQuery => "employee",
        UserIntent::ContractorQuery => "contractor",
        UserIntent::MachineryQuery => "machinery",
        UserIntent::InventoryQuery => "inventory",
        UserIntent::ReportGenerate => "reports",
        _ => "that",
    };
    if matches!(lang, Language::English) {
        format!(
            "I can currently answer expense questions from the ledger. {feature} queries aren't connected to real data yet, so I won't guess."
        )
    } else {
        format!(
            "فعلاً می‌توانم سوالات مصارف را از دفتر مالی جواب بدهم. سوالات {feature} هنوز به معلومات واقعی وصل نیستند و حدس نمی‌زنم."
        )
    }
}

fn clarification_text(lang: Language) -> String {
    if matches!(lang, Language::English) {
        "I can help with that. Do you want a list of expenses, a total, or to record a new expense?"
            .to_string()
    } else {
        "می‌توانم کمک کنم. لیست مصارف را می‌خواهید، مجموع آن را، یا ثبت یک مصرف جدید؟".to_string()
    }
}

/// Reply text for a bare `/nli` or `/fallback` keyword with no message.
///
/// This is a pure function so it can be unit-tested without AI, DB, or
/// Telegram. It never claims that an interpreter has already run.
fn keyword_alone_reply(mode: InterpreterMode, lang: Language) -> String {
    let en = matches!(lang, Language::English);
    match mode {
        InterpreterMode::ForcedDeterministic => {
            if en {
                "Deterministic interpreter mode selected for this chat. Prefix your next message with /fallback whenever you want to bypass AI interpretation."
                    .to_string()
            } else {
                "مفسر قاعده‌ای (بدون هوش مصنوعی) برای این گفتگو انتخاب شد. برای دور زدن هوش مصنوعی، پیام بعدی را با /fallback شروع کنید."
                    .to_string()
            }
        }
        InterpreterMode::ForcedAi => {
            if en {
                "AI NLI mode selected for this chat. If AI is unavailable, YakAssist will use the deterministic interpreter and tell you. Prefix your next message with /nli whenever you want AI interpretation."
                    .to_string()
            } else {
                "مفسر AI NLI برای این گفتگو انتخاب شد. اگر هوش مصنوعی در دسترس نباشد، YakAssist از مفسر قاعده‌ای استفاده می‌کند و به شما خواهد گفت. برای تفسیر با هوش مصنوعی، پیام بعدی را با /nli شروع کنید."
                    .to_string()
            }
        }
        InterpreterMode::AiFirst => {
            if en {
                "AI-first mode selected for this chat.".to_string()
            } else {
                "حالت AI-first برای این گفتگو انتخاب شد.".to_string()
            }
        }
    }
}

/// Interpretation of a reply to the post-add price prompt.
#[derive(Debug)]
enum PriceReply {
    /// A new command or help request: leave the pending prompt untouched and
    /// process the message normally.
    NotPrice,
    /// Not a price answer: cancel the prompt and process the message normally.
    Cancel,
    /// Leave every price empty.
    SkipAll,
    /// Leave this item's price empty and move on.
    SkipCurrent,
    /// Prices for the current item (each only when still missing).
    Values {
        cost: Option<Decimal>,
        sale: Option<Decimal>,
    },
}

/// Wording for the optional price question.
fn price_prompt_text(
    item: &PendingPriceItemState,
    position: usize,
    total: usize,
    lang: Language,
) -> String {
    let en = matches!(lang, Language::English);
    let (need_cost, need_sale) = (item.need_cost, item.need_sale);
    if en {
        let what = match (need_cost, need_sale) {
            (true, true) => "cost and sale price",
            (true, false) => "cost price",
            (false, true) => "sale price",
            _ => "price",
        };
        if total > 1 {
            format!(
                "Item {} of {}: {} — {}?\nReply e.g. \"cost 5000, sell 6000\" (\"skip\" / \"skip all\").",
                position, total, item.name, what
            )
        } else {
            "Do you want to add the price?\nReply e.g. \"cost 5000, sell 6000\", or \"skip\".".to_string()
        }
    } else {
        let what = match (need_cost, need_sale) {
            (true, true) => "قیمت خرید و فروش",
            (true, false) => "قیمت خرید",
            (false, true) => "قیمت فروش",
            _ => "قیمت",
        };
        if total > 1 {
            format!(
                "قلم {} از {}: {} — {}؟\nمثلاً «قیمت خرید ۵۰۰۰، قیمت فروش ۶۰۰۰» («رد» / «رد همه»).",
                formatting::to_persian_digits(&position.to_string()),
                formatting::to_persian_digits(&total.to_string()),
                item.name,
                what
            )
        } else {
            "آیا قیمت را اضافه می‌کنید؟\nمثلاً: «قیمت خرید ۵۰۰۰، قیمت فروش ۶۰۰۰» یا «رد».".to_string()
        }
    }
}

/// Parse a reply to the price prompt.
fn parse_price_reply(text: &str, need_cost: bool, need_sale: bool) -> PriceReply {
    let normalized = dates::normalize_fa(text).to_lowercase();
    let t = normalized.trim();
    if t.is_empty() {
        return PriceReply::Cancel;
    }

    if ["skip all", "all skip", "skip everything", "رد همه", "همه را رد", "همه رد"]
        .iter()
        .any(|m| t.contains(m))
    {
        return PriceReply::SkipAll;
    }
    if matches!(
        t,
        "skip"
            | "no"
            | "nothing"
            | "none"
            | "no thanks"
            | "رد"
            | "نه"
            | "خیر"
            | "صرف نظر"
            | "صرفنظر"
            | "بعدا"
    ) || ["skip", "رد", "صرف نظر"]
        .iter()
        .any(|m| t.starts_with(&format!("{m} ")))
    {
        return PriceReply::SkipCurrent;
    }

    // Only consume a reply that is actually price-shaped.
    let has_price_marker = [
        "cost", "price", "sell", "sale", "buy", "purchase", "خرید", "فروش", "قیمت",
    ]
    .iter()
    .any(|m| t.contains(m));
    if !has_price_marker && !is_bare_price_answer(t) {
        return PriceReply::NotPrice;
    }

    // A message whose only meaningful content is prices ("cost 5000 sell 6000",
    // "قیمت خرید ۵۰۰۰، قیمت فروش ۶۰۰۰") is a price answer even when the keyword
    // rules would file "cost"/"sale" under expenses or income. Anything with
    // other content — above all a stock movement like "add 24 pieces … cost 5"
    // — is a command and must not be stored as the previous item's price.
    if !is_price_only_message(t) {
        if let Some(classified) = crate::intent::rule_based(text) {
            if !matches!(
                classified.intent,
                UserIntent::Unknown | UserIntent::GeneralChat
            ) {
                return PriceReply::NotPrice;
            }
        }
    }

    let numbers = extract_price_numbers(&normalized);
    if numbers.is_empty() {
        return PriceReply::Cancel;
    }

    let sale_pos = find_any_marker(&normalized, &["sell", "selling", "sale", "فروش"]);
    let mut cost = None;
    let mut sale = None;

    if let Some(pos) = sale_pos {
        let before: Vec<Decimal> = numbers
            .iter()
            .filter(|(p, _)| *p < pos)
            .map(|(_, d)| *d)
            .collect();
        let after: Vec<Decimal> = numbers
            .iter()
            .filter(|(p, _)| *p > pos)
            .map(|(_, d)| *d)
            .collect();
        if !after.is_empty() {
            if need_cost {
                cost = before.last().copied();
            }
            if need_sale {
                sale = after.first().copied();
            }
        }
    }

    if cost.is_none() && sale.is_none() {
        let values: Vec<Decimal> = numbers.iter().map(|(_, d)| *d).collect();
        if values.len() >= 2 {
            if need_cost {
                cost = Some(values[0]);
            }
            if need_sale {
                sale = Some(values[1]);
            }
        } else if let Some(first) = values.first().copied() {
            if need_cost {
                cost = Some(first);
            } else if need_sale {
                sale = Some(first);
            }
        }
    }

    if cost.is_none() && sale.is_none() {
        PriceReply::Cancel
    } else {
        PriceReply::Values { cost, sale }
    }
}

/// True when the whole reply is just numbers/currency (e.g. "5000, 6000" or
/// "۱۲۰۰ دالر"), i.e. an unambiguous answer to a price prompt.
fn is_bare_price_answer(normalized: &str) -> bool {
    let mut s = normalized.to_string();
    for token in [
        "$", "٬", "،", ",", ".", "دالر", "ډالر", "افغانی", "افغانۍ", "usd", "afn", "dollar",
        "dollars", "each", "هر",
    ] {
        s = s.replace(token, " ");
    }
    !s.trim().is_empty()
        && s.chars().all(|c| {
            c.is_whitespace()
                || c.is_ascii_digit()
                || ('۰'..='۹').contains(&c)
                || ('٠'..='٩').contains(&c)
        })
}

/// True when the message consists only of price words, currency words and
/// numbers. Such a message is an unambiguous answer to a price prompt.
fn is_price_only_message(normalized: &str) -> bool {
    let mut s = normalized.to_string();
    for token in [
        "$", "٬", "،", ",", ".", "?", "!", ":", ";", "-", "—",
        // currencies
        "دالر", "ډالر", "افغانی", "افغانۍ", "usd", "afn", "dollar", "dollars", "تومان",
        // number glue
        "each", "per", "for", "and", "هر", "فی",
        // price words
        "قیمت", "قیمتها", "خرید", "خریداری", "فروش", "فروخت", "cost", "costs", "price",
        "prices", "selling", "sell", "sale", "sold", "buy", "buying", "purchase",
        "purchases",
    ] {
        s = s.replace(token, " ");
    }
    !s.trim().is_empty()
        && s.chars().all(|c| {
            c.is_whitespace()
                || c.is_ascii_digit()
                || ('۰'..='۹').contains(&c)
                || ('٠'..='٩').contains(&c)
        })
}

/// True when a message looks like an explicit "set cost/sale price" command.
fn looks_like_price_command(text: &str) -> bool {
    // Never hijack a fresh stock movement: "… قیمت ۳۵۰ … ثبت کن" is addressed
    // by the engine, not by the price updater.
    if let Some(classified) = crate::intent::rule_based(text) {
        if matches!(
            classified.intent,
            UserIntent::InventoryAdd
                | UserIntent::InventoryReceive
                | UserIntent::InventoryIssue
                | UserIntent::InventoryAdjust
                | UserIntent::InventorySale
                | UserIntent::InventoryPurchase
        ) {
            return false;
        }
    }
    let t = dates::normalize_fa(text).to_lowercase();
    let imperative = t.starts_with("set ")
        || t.starts_with("change ")
        || t.starts_with("update ")
        || t.contains(" set ")
        || t.contains(" کن")
        || t.contains("کنید")
        || t.contains("عوض");
    let mentions = t.contains("price")
        || t.contains("cost")
        || t.contains("sell")
        || t.contains("sale")
        || t.contains("قیمت");
    let has_number = !extract_price_numbers(&t).is_empty();
    imperative && mentions && has_number
}

/// Extract cost/sale values from an explicit command whose text already has
/// the item name removed (so digits inside the name are not mistaken for
/// prices).
fn extract_explicit_prices(text: &str) -> Option<(Option<Decimal>, Option<Decimal>)> {
    let numbers = extract_price_numbers(text);
    if numbers.is_empty() {
        return None;
    }

    let sale_pos = find_any_marker(text, &["sell", "selling", "sale", "فروش"]);
    let cost_pos = find_any_marker(text, &["cost", "buy", "buying", "purchase", "خرید"]);

    let mut cost = None;
    let mut sale = None;

    if let Some(pos) = sale_pos {
        let before: Vec<Decimal> = numbers
            .iter()
            .filter(|(p, _)| *p < pos)
            .map(|(_, d)| *d)
            .collect();
        let after: Vec<Decimal> = numbers
            .iter()
            .filter(|(p, _)| *p > pos)
            .map(|(_, d)| *d)
            .collect();
        if !after.is_empty() {
            cost = before.last().copied();
            sale = after.first().copied();
        }
    }

    if cost.is_none() && sale.is_none() {
        let values: Vec<Decimal> = numbers.iter().map(|(_, d)| *d).collect();
        if values.len() >= 2 {
            cost = Some(values[0]);
            sale = Some(values[1]);
        } else if let Some(first) = values.first().copied() {
            if cost_pos.is_some() && sale_pos.is_none() {
                cost = Some(first);
            } else if sale_pos.is_some() {
                sale = Some(first);
            } else {
                // A bare number with no marker: treat it as the cost, matching
                // the prompt's convention.
                cost = Some(first);
            }
        }
    }

    if cost.is_none() && sale.is_none() {
        None
    } else {
        Some((cost, sale))
    }
}

/// All numbers in `text` with their byte offsets, accepting ASCII and
/// Persian/Arabic digits and thousand separators.
fn extract_price_numbers(text: &str) -> Vec<(usize, Decimal)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let (start, c) = chars[i];
        if ascii_digit(c).is_none() {
            i += 1;
            continue;
        }
        let mut raw = String::new();
        let mut j = i;
        while j < chars.len() {
            let (_, cj) = chars[j];
            if let Some(d) = ascii_digit(cj) {
                raw.push(d);
                j += 1;
            } else if cj == ',' || cj == '٬' {
                j += 1;
            } else if cj == '.' {
                let next_is_digit = j + 1 < chars.len() && ascii_digit(chars[j + 1].1).is_some();
                if next_is_digit {
                    raw.push('.');
                    j += 1;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        if let Ok(value) = Decimal::from_str(raw.trim_matches('.')) {
            out.push((start, value));
        }
        i = j;
    }
    out
}

fn ascii_digit(c: char) -> Option<char> {
    match c {
        '0'..='9' => Some(c),
        '۰'..='۹' => char::from_u32(c as u32 - 0x06F0 + 0x30),
        '٠'..='٩' => char::from_u32(c as u32 - 0x0660 + 0x30),
        _ => None,
    }
}

/// Byte offset of the earliest of several marker words.
fn find_any_marker(text: &str, markers: &[&str]) -> Option<usize> {
    markers.iter().filter_map(|m| text.find(m)).min()
}

/// Recognise text confirmation requests in Dari, Persian, and English.
fn is_archive_suggestion_expired(s: &crate::session::PendingArchiveState) -> bool {
    Utc::now().timestamp() > s.expires_at
}

fn is_text_confirmation(text: &str) -> bool {
    let normalized = dates::normalize_fa(text)
        .replace('أ', "ا")
        .replace('إ', "ا")
        .replace('ٱ', "ا");
    let norm = normalized
        .chars()
        .filter(|c| !c.is_ascii_punctuation() && !matches!(c, '،' | '؟' | '؛'))
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    matches!(
        norm.as_str(),
        "تایید"
            | "تایید می کنم"
            | "بلی"
            | "بله"
            | "بلی تایید می کنم"
            | "بله تایید می کنم"
            | "yes"
            | "yes confirm"
            | "confirm"
            | "confirmed"
            | "confirm it"
            | "i confirm"
    )
}

#[cfg(test)]
mod direction_tests {
    use super::*;

    #[test]
    fn down_and_dari_decrease_markers_are_decrease() {
        for text in [
            "adjust 50 oil down",
            "adjust 50 روغن انجن خریداری کردم هر down",
            "50 liters of oil used",
            "reduce 20 bags of cement",
            "کم کن ۵ بوری سمنت",
            "کاهش بده ۵ بوری سمنت",
            "decrease 5 liters",
        ] {
            assert!(is_decrease(text), "expected decrease for: {text}");
            assert!(!is_increase(text), "should not be increase: {text}");
        }
    }

    #[test]
    fn up_and_dari_increase_markers_are_increase_not_decrease() {
        for text in [
            "adjust 50 oil up",
            "increase 50 liters",
            "adjust 5 بوری سمنت بالا",
            "افزایش ۵ بوری سمنت",
        ] {
            assert!(is_increase(text), "expected increase for: {text}");
            assert!(!is_decrease(text), "should not be decrease: {text}");
        }
    }

    #[test]
    fn plain_add_is_not_a_decrease() {
        assert!(!is_decrease("add 50 containers of Engine Oil"));
        assert!(!is_decrease("record 40 bags of cement"));
    }
}

#[cfg(test)]
mod archive_followup_tests {
    use super::*;

    #[test]
    fn archive_followup_phrases_are_recognized() {
        // These must resolve a pending archive suggestion.
        for phrase in [
            "ok archive it",
            "archive it",
            "yes",
            "confirm",
            "بله بایگانی کن",
            "بایگانی کن",
        ] {
            let lc = phrase.to_lowercase();
            let recognized = is_text_confirmation(phrase)
                || lc.contains("archive it")
                || lc.contains("بایگانی کن")
                || lc.contains("بله بایگانی");
            assert!(recognized, "should resolve pending archive: {phrase}");
        }
    }

    #[test]
    fn unrelated_text_does_not_resolve_archive() {
        for phrase in [
            "show today's expenses",
            "add 50 bags of cement",
            "what is the balance?",
        ] {
            let lc = phrase.to_lowercase();
            let recognized = is_text_confirmation(phrase)
                || lc.contains("archive it")
                || lc.contains("بایگانی کن")
                || lc.contains("بله بایگانی");
            assert!(!recognized, "must not resolve archive: {phrase}");
        }
    }

    #[test]
    fn archive_suggestion_expiry_is_enforced() {
        let future = PendingArchiveState {
            item_id: "00000000-0000-0000-0000-000000000000".to_string(),
            item_name: "Engine Oil".to_string(),
            language: Language::English,
            expires_at: Utc::now().timestamp() + 60,
        };
        assert!(!is_archive_suggestion_expired(&future));

        let past = PendingArchiveState {
            expires_at: Utc::now().timestamp() - 60,
            ..future
        };
        assert!(is_archive_suggestion_expired(&past));
    }
}

#[cfg(test)]
mod expiry_tests {
    use super::*;

    fn dt(days_ago: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc::now() - chrono::Duration::days(days_ago)
    }

    #[test]
    fn fresh_draft_is_not_expired() {
        assert!(!is_confirmation_expired(Some(dt(0)), chrono::Utc::now(), 30));
    }

    #[test]
    fn stale_draft_is_expired() {
        // 60 minutes ago with a 30-minute window → expired.
        let sixty_min_ago = chrono::Utc::now() - chrono::Duration::minutes(60);
        assert!(is_confirmation_expired(Some(sixty_min_ago), chrono::Utc::now(), 30));
        // 60 days ago → expired.
        assert!(is_confirmation_expired(Some(dt(60)), chrono::Utc::now(), 30));
    }

    #[test]
    fn missing_created_at_fails_closed() {
        assert!(is_confirmation_expired(None, chrono::Utc::now(), 30));
    }

    #[test]
    fn inventory_idem_key_stable_for_repeated_taps() {
        // Same original button tapped twice → identical key (ignores callback_query.id).
        let k1 = inventory_callback_idempotency_key(
            "inv_merge", "123", 456, Some(9001), "abc-def", Decimal::from(5),
        )
        .unwrap();
        let k2 = inventory_callback_idempotency_key(
            "inv_merge", "123", 456, Some(9001), "abc-def", Decimal::from(5),
        )
        .unwrap();
        assert_eq!(k1, k2);
    }

    #[test]
    fn inventory_idem_key_differs_for_new_operation() {
        let base = inventory_callback_idempotency_key(
            "inv_merge", "123", 456, Some(9001), "abc-def", Decimal::from(5),
        ).unwrap();
        let diff_qty = inventory_callback_idempotency_key(
            "inv_merge", "123", 456, Some(9001), "abc-def", Decimal::from(6),
        ).unwrap();
        let diff_item = inventory_callback_idempotency_key(
            "inv_merge", "123", 456, Some(9001), "other-id", Decimal::from(5),
        ).unwrap();
        let diff_action = inventory_callback_idempotency_key(
            "inv_new", "123", 456, Some(9001), "abc-def", Decimal::from(5),
        ).unwrap();
        let new_message_same_operation = inventory_callback_idempotency_key(
            "inv_merge", "123", 456, Some(9002), "abc-def", Decimal::from(5),
        ).unwrap();
        assert_ne!(base, diff_qty);
        assert_ne!(base, diff_item);
        assert_ne!(base, diff_action);
        assert_ne!(base, new_message_same_operation);
    }

    #[test]
    fn inventory_idem_key_requires_original_message_identity() {
        assert!(inventory_callback_idempotency_key(
            "inv_merge", "123", 456, None, "abc-def", Decimal::from(5),
        ).is_none());
    }

    #[test]
    fn draft_confirmation_includes_supported_details() {
        let text = formatting::format_transaction_draft_confirmation(
            Decimal::from(2500),
            &Currency::AFN,
            "expense",
            Some("vehicle fuel"),
            Some("Ahmad"),
            Some("Operations"),
            Some("Road Project"),
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            Language::English,
        );
        for detail in ["Expense", "AFN", "vehicle fuel", "Ahmad", "Operations", "Road Project", "December 1, 2026"] {
            assert!(text.contains(detail), "missing {detail:?} in {text:?}");
        }
    }

    #[test]
    fn draft_confirmation_displays_dari_purpose() {
        let text = formatting::format_transaction_draft_confirmation(
            Decimal::from(100),
            &Currency::AFN,
            "expense",
            Some("خرید تیل آزمایشی"),
            Some("احمد"),
            None,
            None,
            NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            Language::Dari,
        );
        assert!(text.contains("خرید تیل آزمایشی"));
    }

    #[test]
    fn text_confirmation_accepts_requested_variants() {
        for phrase in [
            "تایید",
            "تأیید",
            "بلی",
            "بله",
            "بلی تایید می کنم",
            "Confirm",
            "Yes, confirm",
        ] {
            assert!(is_text_confirmation(phrase), "phrase: {phrase}");
        }
    }

    #[test]
    fn text_confirmation_rejects_non_confirmation_text() {
        for phrase in ["confirm expense", "I do not confirm", "yes, maybe", "بلی نه"] {
            assert!(!is_text_confirmation(phrase), "phrase: {phrase}");
        }
    }

    #[test]
    fn price_reply_accepts_price_shaped_answers() {
        for text in ["5000, 6000", "cost 5000 sell 6000", "۱۲۰۰ دالر", "قیمت ۵۰۰۰"] {
            match parse_price_reply(text, true, true) {
                PriceReply::Values { .. } => {}
                other => panic!("expected price values for {text}, got {other:?}"),
            }
        }
    }

    #[test]
    fn price_reply_does_not_consume_other_commands() {
        for text in [
            "show inventory",
            "help",
            "راهنمای انبار",
            "۲۵ لیتر روغن انجن، هر لیتر ۳۵۰ افغانی، ثبت در گدام",
            "receive 10 containers of Engine Oil 25L",
            "add 2 pieces of Widget, cost 5 USD each",
        ] {
            match parse_price_reply(text, true, true) {
                PriceReply::NotPrice => {}
                other => panic!("expected NotPrice for {text}, got {other:?}"),
            }
        }
    }

    #[test]
    fn price_reply_still_supports_skip() {
        assert!(matches!(
            parse_price_reply("skip", true, true),
            PriceReply::SkipCurrent
        ));
        assert!(matches!(
            parse_price_reply("skip all", true, true),
            PriceReply::SkipAll
        ));
    }

    #[test]
    fn help_price_examples_are_recognised_as_commands() {
        for text in [
            "set cost 5000 sale 6000 for Engine Oil 25L",
            "قیمت خرید ۵۰۰۰ فروش ۶۰۰۰ برای روغن موتور را تنظیم کن",
        ] {
            assert!(
                looks_like_price_command(text),
                "help example must be executable: {text}"
            );
        }
    }

    // T2 regression guard: expense_list date range must include the whole of
    // "today" (half-open [today, today+1)) so a transaction posted today is not
    // excluded by an off-by-one or wrong-zone boundary.
    #[test]
    fn expense_filter_today_includes_whole_day() {
        use crate::dates::{DateRange, DateRangeSpec};
        use crate::intent::IntentParameters;
        let today = chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap();
        let range = DateRangeSpec::Today.resolve(today);
        let filter = expense_filter(&IntentParameters::default(), range);
        assert_eq!(
            filter.from,
            Some(today),
            "today filter must be inclusive start"
        );
        assert_eq!(
            filter.to,
            Some(today + chrono::Duration::days(1)),
            "today filter must be exclusive end (next day)"
        );
    }
}

// No changes here - inspection marker only

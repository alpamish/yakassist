//! AI interpreter parser (primary). Wraps CloudProvider::understand with
//! timeout + retry on malformed JSON + circuit breaker integration.

use crate::command::{NormalizedCommand, clean_item_name};
use crate::intent::{IntentParameters, UserIntent, classify as classify_intent};
use crate::parsers::build_normalized_command;
use crate::session::AgentSession;
use serde_json::Value;
use std::time::Duration;
use tokio::time::timeout;
use yakassist_ai::AiProvider;
use yakassist_ai::{CloudProvider, UnderstandRequest};
use yakassist_core::{AppError, AppResult, ErrorCode, ExecutionMode, Language, RecordId};

pub struct AiInterpreter {
    pub provider: CloudProvider,
    pub timeout: Duration,
}

impl AiInterpreter {
    pub fn new(provider: CloudProvider, timeout_secs: u64) -> Self {
        Self {
            provider,
            timeout: Duration::from_secs(timeout_secs),
        }
    }

    pub async fn parse(
        &self,
        text: &str,
        language: Language,
        session: &AgentSession,
        context_text: &str,
    ) -> AppResult<NormalizedCommand> {
        let prompt = if context_text.is_empty() {
            text.to_string()
        } else {
            format!(
                "Conversation context (recent turns):\n{}\n\nCurrent user message:\n{}",
                context_text, text
            )
        };

        let mut last_err: Option<AppError> = None;
        for _attempt in 0..2 {
            let fut = self.provider.understand(UnderstandRequest {
                text: prompt.clone(),
                language,
            });
            match timeout(self.timeout, fut).await {
                Ok(Ok(resp)) => {
                    // Converge: use the same classifier + builder as Direct mode,
                    // feeding the AI response as additional signal.
                    let classified = classify_intent(text, Some(&resp), language);
                    return Ok(build_normalized_command(
                        &classified,
                        Some(session),
                        ExecutionMode::AiInterpreter,
                    ));
                }
                Ok(Err(err)) => {
                    last_err = Some(err);
                }
                Err(_) => {
                    last_err = Some(AppError::new(ErrorCode::RateLimited, "AI timeout"));
                }
            }
        }
        Err(last_err.unwrap_or_else(|| AppError::new(ErrorCode::Internal, "AI failed")))
    }
}

fn normalize_from_ai(
    resp: &yakassist_ai::UnderstandResponse,
    session: &AgentSession,
    language: Language,
) -> Option<NormalizedCommand> {
    use yakassist_core::{Action, Domain, ExecutionMode};

    // Map intent string -> (domain, action)
    let (domain, action) = match resp.intent.as_str() {
        "inventory.list" | "inventory.query" => (Domain::Inventory, Action::List),
        "inventory.help" => (Domain::General, Action::Help),
        "inventory.add" | "inventory.create" | "inventory.store" => {
            (Domain::Inventory, Action::CreateItem)
        }
        "inventory.adjust" | "inventory.consume" | "inventory.update_stock" => {
            (Domain::Inventory, Action::Adjust)
        }
        "inventory.set_quantity" | "inventory.set_stock" => {
            (Domain::Inventory, Action::SetQuantity)
        }
        "inventory.sale" | "inventory.sell" => (Domain::Inventory, Action::Sale),
        "expense.list" | "business.query" => (Domain::Expense, Action::ListExpenses),
        "expense.summary" => (Domain::Expense, Action::ListExpenses),
        "income.list" => (Domain::Expense, Action::ListIncome),
        "income.summary" => (Domain::Expense, Action::SummarizeIncome),
        "expense.create" | "business.transaction" | "income.create" => {
            (Domain::Expense, Action::Create)
        }
        "expense.search" => (Domain::Expense, Action::SearchExpenses),
        "memory.store" | "memory.save" => (Domain::Memory, Action::Store),
        "memory.search" => (Domain::Memory, Action::SearchMemory),
        "help" => (Domain::General, Action::Help),
        "general.chat" => (Domain::General, Action::Chat),
        _ => return None,
    };

    let raw = if resp.parameters.is_object() {
        resp.parameters.clone()
    } else if resp.entities.is_object() {
        resp.entities.clone()
    } else {
        serde_json::json!({})
    };

    // Build payload, applying item-name cleaning for inventory.
    let mut payload = raw.clone();
    if let Some(obj) = payload.as_object_mut() {
        if let Some(v) = obj.get("item_name").and_then(|x| x.as_str()) {
            obj.insert(
                "item_name".to_string(),
                serde_json::json!(clean_item_name(v)),
            );
        }
        if let Some(items) = obj.get("items").cloned() {
            if let Some(arr) = items.as_array() {
                let cleaned: Vec<Value> = arr
                    .iter()
                    .map(|it| {
                        let mut it = it.clone();
                        if let Some(o) = it.as_object_mut() {
                            if let Some(n) = o.get("item_name").and_then(|x| x.as_str()) {
                                o.insert(
                                    "item_name".to_string(),
                                    serde_json::json!(clean_item_name(n)),
                                );
                            }
                        }
                        it
                    })
                    .collect();
                obj.insert("items".to_string(), Value::Array(cleaned));
            }
        }
        // normalize currency
        if let Some(c) = obj.get("currency").and_then(|x| x.as_str()) {
            obj.insert("currency".to_string(), serde_json::json!(c.to_uppercase()));
        }
        if let Some(c) = obj.get("inventory_currency").and_then(|x| x.as_str()) {
            obj.insert(
                "inventory_currency".to_string(),
                serde_json::json!(c.to_uppercase()),
            );
        }
    }

    // For sale/adjust with missing item_name but items present, promote.
    if payload.get("item_name").is_none()
        || payload
            .get("item_name")
            .map(|v| v.is_null())
            .unwrap_or(true)
    {
        let promoted_name = payload
            .get("items")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|f| f.get("item_name"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let promoted_qty = payload
            .get("items")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|f| f.get("quantity"))
            .cloned();
        if let Some(n) = promoted_name {
            if let Some(o) = payload.as_object_mut() {
                o.insert("item_name".to_string(), serde_json::json!(n));
            }
        }
        if (payload.get("quantity").is_none()
            || payload.get("quantity").map(|v| v.is_null()).unwrap_or(true))
            && promoted_qty.is_some()
        {
            if let Some(o) = payload.as_object_mut() {
                o.insert("quantity".to_string(), promoted_qty.unwrap());
            }
        }
    }

    let clarification_required = resp.clarification_needed;
    let clarification_question = resp.clarification_question.clone();

    Some(NormalizedCommand {
        request_id: RecordId::new(),
        session_id: session.id,
        domain,
        action,
        payload,
        confidence: Some(resp.confidence),
        clarification_required,
        clarification_question,
        execution_mode: ExecutionMode::AiInterpreter,
    })
}

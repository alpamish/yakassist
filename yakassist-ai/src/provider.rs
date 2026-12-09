//! AI provider trait and implementations.

use serde::{Deserialize, Serialize};
use yakassist_core::{AppError, AppResult, Language};

/// A request to understand user intent and extract entities.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnderstandRequest {
    pub text: String,
    pub language: Language,
}

/// Structured output from understanding.
///
/// `parameters` is the structured parameter object described in the classifier
/// prompt (date_range, category, paid_to, ...). `entities` is kept as a legacy
/// alias so older call sites keep working; when the model returns `parameters`
/// both fields point at the same JSON object.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnderstandResponse {
    pub intent: String,
    #[serde(default)]
    pub language: Option<Language>,
    pub confidence: f32,
    #[serde(default)]
    pub entities: serde_json::Value,
    #[serde(default)]
    pub parameters: serde_json::Value,
    #[serde(default)]
    pub requires_confirmation: bool,
    pub uncertain_fields: Vec<String>,
    pub clarification_needed: bool,
    #[serde(default)]
    pub clarification_question: Option<String>,
}

/// A transcription request for voice audio.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeRequest {
    pub audio_data: Vec<u8>,
    pub language: Language,
}

/// Transcription result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeResponse {
    pub text: String,
    pub confidence: f32,
    pub uncertain: bool,
}

/// A correction request for Dari writing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorrectRequest {
    pub original_text: String,
    pub language: Language,
}

/// Correction result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CorrectResponse {
    pub original_text: String,
    pub corrected_text: String,
    pub language: Language,
}

/// A response generation request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RespondRequest {
    pub prompt: String,
    pub language: Language,
}

/// Response generation result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RespondResponse {
    pub text: String,
    pub language: Language,
}

/// Health of the AI provider.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthResponse {
    pub healthy: bool,
    pub provider: String,
}

/// Request to OpenAI-compatible chat completions.
#[derive(Serialize)]
struct ChatCompletionRequest {
    model: String,
    messages: Vec<ChatMessage>,
    temperature: f32,
    max_tokens: Option<u32>,
}

#[derive(Serialize, Clone)]
struct ChatMessage {
    role: String,
    content: String,
}

/// Response from OpenAI-compatible chat completions.
#[derive(Deserialize)]
struct ChatCompletionResponse {
    choices: Vec<ChatChoice>,
}

#[derive(Deserialize)]
struct ChatChoice {
    message: ChatMessageResponse,
}

#[derive(Deserialize)]
struct ChatMessageResponse {
    content: String,
}

/// Abstraction over AI providers. Implementations are replaceable.
pub trait AiProvider: Send + Sync {
    fn provider_name(&self) -> &str;
    async fn understand(&self, req: UnderstandRequest) -> AppResult<UnderstandResponse>;
    async fn transcribe(&self, req: TranscribeRequest) -> AppResult<TranscribeResponse>;
    async fn correct(&self, req: CorrectRequest) -> AppResult<CorrectResponse>;
    async fn respond(&self, req: RespondRequest) -> AppResult<RespondResponse>;
    async fn health(&self) -> AppResult<HealthResponse>;
}

/// Cloud AI provider (OpenAI / Anthropic / Gemini compatible).
#[derive(Clone)]
pub struct CloudProvider {
    pub client: reqwest::Client,
    pub endpoint: String,
    pub model: String,
    pub api_key: String,
}

impl CloudProvider {
    pub fn new(endpoint: String, model: String, api_key: String) -> Self {
        Self {
            client: reqwest::Client::new(),
            endpoint,
            model,
            api_key,
        }
    }
}

impl Default for CloudProvider {
    fn default() -> Self {
        Self::new(String::new(), String::new(), String::new())
    }
}

/// Intent classifier prompt. Kept in one place so both languages share the
/// same schema; the user's profile language is only a hint, not a constraint.
fn classifier_prompt(profile_language: Language) -> String {
    let profile = match profile_language {
        Language::Dari => "fa-AF (Afghan Dari)",
        Language::English => "en (English)",
    };
    format!(
        r#"You are the intent classifier for Yakshi Assistant, an Afghan financial assistant used over Telegram.
Users write in English, Afghan Dari (Persian-Arabic script), or a mix of both. The Telegram profile language is {profile}; classify the actual message text, not the profile.

Return ONLY a JSON object (no markdown, no commentary) with exactly this shape:
{{
  "intent": "<one of the intents below>",
  "language": "fa-AF" or "en",
  "confidence": <number 0.0-1.0>,
  "parameters": {{
    "date_range": {{"type": "relative|month|year|absolute|all", "value": "<today|yesterday|this_week|last_week|this_month|last_month|this_year|last_year|all|january..december|hamal..hut|YYYY-MM-DD>"}},
    "category": <string or null>,
    "paid_to": <string or null>,
    "paid_by": <string or null>,
    "project": <string or null>,
    "limit": <integer or null>,
    "amount": <number or null>,
    "currency": <string or null>,
    "description": <string or null>,
    "transaction_type": <string or null>,
    "reference": <string or null>,
    "item_name": <string or null>,
    "unit": <string or null>,
    "quantity": <number or null>,
    "min_stock": <number or null>,
    "low_stock": <boolean or null>,
    "items": <array of {{item_name, unit, quantity, min_stock, unit_cost, selling_price, currency}} or null>,
    "report_metric": "quantity" | "revenue" | "by_item" | "summary" | null
  }},
  "requires_confirmation": <boolean>,
  "clarification_needed": <boolean>,
  "clarification_question": <string or null>
}}

Intents:
general.chat, expense.list, expense.summary, expense.create, expense.update, expense.delete, expense.search,
income.list, income.summary, income.create, balance.query, cashflow.query,
employee.query, contractor.query, machinery.query, inventory.query, inventory.list, inventory.help, inventory.add, inventory.adjust, inventory.set_quantity, inventory.sale, inventory.sales_report, inventory.price_update, inventory.movement_report, inventory.archive, inventory.delete, inventory.restore, report.generate,
memory.store, memory.search, help.

Rules:
- A question about recorded money is a financial intent even if phrased conversationally. "What are today's expenses?", "How much did we spend last month?", "مصارف امروز را نشان بده", and "امروز چقدر مصرف کرده ایم؟" are expense.summary or expense.list — never general.chat.
- Use expense.list when the user wants records ("show/list/display ... expenses"), expense.summary when they want a total or breakdown ("how much", "total", "چقدر", "مجموع").
- Use expense.search when they ask to find a specific expense by person/text.
- Use expense.create only when the user is recording a new expense/payment. Use income.* for receipts, sales and income. Never invent an amount: if it is missing, set amount to null and requires_confirmation false.
- Inventory: use inventory.query for list/low-stock ("show inventory", "low stock items", "انبار را نشان بده", "موجودی کم را نشان بده"), inventory.add when adding a new item with quantity+unit ("add 40 bags of cement", "ثبت ۴۰ بوری سمنت", "record these items: Engine Oil 25L 10 units, Engine Oil 5L 15 units"), inventory.adjust when changing stock ("10 bags of cement used", "۱۰ بوری سمنت مصرف شد"). For multiple items in one message, set `items` to an array of {{item_name, quantity, unit, min_stock, unit_cost, selling_price, currency}}. For each item extract unit_cost (cost per unit), selling_price (sale price per unit) and currency (USD/AFN) when stated. Different sizes (Engine Oil 25L vs 5L) are distinct products — never merge them. Never include price/quantity phrases inside item_name; strip \"each costs\", \"selling price\", \"cost $\", \"$\" from the name.
- Use inventory.sales_report for "show total items sold", "how many did we sell", "show sales this month", "total sales revenue" (set report_metric to quantity, revenue, by_item or summary; this is a report, not a movement). Use inventory.movement_report for "how much did we issue/use" (set transaction_type to issue). Use inventory.price_update for "set cost 5000 sale 6000 for Engine Oil 25L" (item_name plus unit_cost and/or selling_price).
- Item lifecycle: use inventory.archive to hide an item without losing its history ("archive item number 4", "archive Engine Oil 25L"), inventory.restore to bring an archived item back ("restore item number 4"), and inventory.delete only to permanently remove an item ("delete item number 4"). For all three, set `item_name` when the user names the item, or `position` (1-based number in the current listing) when they use a number. These never take a quantity.
- Never invent a quantity or unit: if missing, set them to null and let the rules fallback fill them.
- "سمنت" = cement; "بوری/bur" = bag; "کیلو/kg" = kilogram; "لیتر/liter" = liter; "عدد/piece" = piece.
- date_range: map "today/امروز" to today, "yesterday/دیروز" to yesterday, "last month/ماه گذشته" to last_month, "this month/این ماه/ماه جاری" to this_month, "all/تمام/همه" to all. If no date is stated, use {{"type":"all","value":"all"}} for list/summary.
- Afghan Shamsi month names are: حمل, ثور, جوزا, سرطان, اسد, سنبله, میزان, عقرب, قوس, جدی, دلو, حوت. Do not confuse them with Gregorian months.
- "تیل" means fuel; "معاش/معاشات" means salary; "ترانسپورت" means transport.
- paid_to is the person/company paid; paid_by is the payer. Use "me" when the user says "by me/توسط من".
- Never put prose outside the JSON. Never fabricate records or amounts."#
    )
}

/// Normalize `business_query` style names and dotted names to the dotted
/// intent vocabulary used by the backend.
fn normalize_intent_name(raw: &str) -> String {
    let s = raw
        .trim()
        .to_ascii_lowercase()
        .replace('_', ".")
        .replace(' ', ".");
    match s.as_str() {
        "general.conversation" | "general.chat" | "chat" | "smalltalk" => "general.chat",
        "memory.save" | "memory.store" => "memory.store",
        "memory.search" => "memory.search",
        "business.query" => "expense.list",
        "business.transaction" => "expense.create",
        "business.reversal" => "expense.delete",
        "expense.list" | "expense.summary" | "expense.create" | "expense.update"
        | "expense.delete" | "expense.search" | "income.list" | "income.summary"
        | "income.create" | "balance.query" | "cashflow.query" | "employee.query"
        | "contractor.query" | "machinery.query" | "inventory.query" | "inventory.list"
        | "inventory.help" | "inventory.add" | "inventory.adjust" | "inventory.sale"
        | "inventory.sales_report" | "inventory.price_update" | "inventory.movement_report"
        | "inventory.archive" | "inventory.delete" | "inventory.restore"
        | "report.generate" | "help" | "unknown" => return s,
        other => other,
    }
    .to_string()
}

/// Extract the first complete-looking JSON object from model output. Handles
/// ```json fences, leading prose, and trailing text.
fn extract_json_object(content: &str) -> Option<&str> {
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    if end <= start {
        return None;
    }
    Some(&content[start..=end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_name() {
        let p = CloudProvider::new(
            "https://api.openai.com/v1".into(),
            "gpt-4o-mini".into(),
            "key".into(),
        );
        assert_eq!(p.provider_name(), "cloud");
    }
}

impl AiProvider for CloudProvider {
    fn provider_name(&self) -> &str {
        "cloud"
    }

    async fn transcribe(&self, _req: TranscribeRequest) -> AppResult<TranscribeResponse> {
        Err(AppError::new(
            yakassist_core::ErrorCode::Internal,
            "cloud provider transcribe not yet implemented",
        ))
    }

    async fn understand(&self, req: UnderstandRequest) -> AppResult<UnderstandResponse> {
        if self.api_key.is_empty() || self.endpoint.is_empty() {
            return Err(AppError::new(
                yakassist_core::ErrorCode::Internal,
                "AI provider not configured: set AI_ENDPOINT and AI_API_KEY",
            ));
        }

        let system_prompt = classifier_prompt(req.language);

        let body = ChatCompletionRequest {
            model: self.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".to_string(),
                    content: system_prompt,
                },
                ChatMessage {
                    role: "user".to_string(),
                    content: req.text.clone(),
                },
            ],
            temperature: 0.0,
            max_tokens: Some(700),
        };

        let url = format!("{}/chat/completions", self.endpoint.trim_end_matches('/'));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                AppError::new(
                    yakassist_core::ErrorCode::Internal,
                    format!("AI request failed: {e}"),
                )
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            return Err(AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("AI provider returned {status}: {body_text}"),
            ));
        }

        let parsed: serde_json::Value = resp.json().await.map_err(|e| {
            AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("AI response parse failed: {e}"),
            )
        })?;

        let content = parsed
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .and_then(|c| c.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or("");

        // Malformed model output is surfaced as `unknown`/low-confidence, never
        // silently as a successful general conversation. The backend then runs
        // its deterministic rule-based fallback before asking a clarification.
        let Some(json_text) = extract_json_object(content) else {
            return Ok(UnderstandResponse {
                intent: "unknown".to_string(),
                language: None,
                confidence: 0.0,
                entities: serde_json::Value::Null,
                parameters: serde_json::Value::Null,
                requires_confirmation: false,
                uncertain_fields: vec!["model_output".to_string()],
                clarification_needed: true,
                clarification_question: None,
            });
        };

        let value: serde_json::Value = match serde_json::from_str(json_text) {
            Ok(v) => v,
            Err(_) => {
                return Ok(UnderstandResponse {
                    intent: "unknown".to_string(),
                    language: None,
                    confidence: 0.0,
                    entities: serde_json::Value::Null,
                    parameters: serde_json::Value::Null,
                    requires_confirmation: false,
                    uncertain_fields: vec!["model_output".to_string()],
                    clarification_needed: true,
                    clarification_question: None,
                });
            }
        };

        let intent = value
            .get("intent")
            .and_then(|v| v.as_str())
            .map(normalize_intent_name)
            .unwrap_or_else(|| "unknown".to_string());

        let language = value
            .get("language")
            .and_then(|v| v.as_str())
            .and_then(Language::from_code);

        let confidence = value
            .get("confidence")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0) as f32;

        let requires_confirmation = value
            .get("requires_confirmation")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let clarification_needed = value
            .get("clarification_needed")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let clarification_question = value
            .get("clarification_question")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        // Prefer the new `parameters` object, but accept the legacy `entities`
        // shape so a model that still emits it is not treated as a failure.
        let parameters = value
            .get("parameters")
            .filter(|v| v.is_object())
            .or_else(|| value.get("entities").filter(|v| v.is_object()))
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));

        Ok(UnderstandResponse {
            intent,
            language,
            confidence,
            entities: parameters.clone(),
            parameters,
            requires_confirmation,
            uncertain_fields: Vec::new(),
            clarification_needed,
            clarification_question,
        })
    }

    async fn respond(&self, req: RespondRequest) -> AppResult<RespondResponse> {
        if self.api_key.is_empty() || self.endpoint.is_empty() {
            return Err(AppError::new(
                yakassist_core::ErrorCode::Internal,
                "AI provider not configured: set AI_ENDPOINT and AI_API_KEY",
            ));
        }

        let system_prompt = match req.language {
            Language::Dari => {
                "You are Yakshi Assistant, a helpful conversational AI assistant for Afghan users. Reply ONLY in Afghan Dari (Persian-Arabic script), never in English unless the user explicitly asks for English. Answer naturally and intelligently. Do not invent facts or financial figures. If you don't know something, say so clearly. Keep the response concise. Produce exactly one answer: do not include alternative greetings or repeat the same answer in another language. Do not offer to save anything unless the user asks."
            }
            Language::English => {
                "You are Yakshi Assistant, a helpful conversational AI assistant. Reply ONLY in English, never in Dari unless the user explicitly asks for Dari. Answer naturally and intelligently. Do not invent facts or financial figures. If you don't know something, say so clearly. Keep the response concise. Produce exactly one answer: do not include alternative greetings or repeat the same answer in another language. Do not offer to save anything unless the user asks."
            }
        };

        let body = ChatCompletionRequest {
            model: self.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".to_string(),
                    content: system_prompt.to_string(),
                },
                ChatMessage {
                    role: "user".to_string(),
                    content: req.prompt.clone(),
                },
            ],
            temperature: 0.7,
            max_tokens: Some(1000),
        };

        let url = format!("{}/chat/completions", self.endpoint.trim_end_matches('/'));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                AppError::new(
                    yakassist_core::ErrorCode::Internal,
                    format!("AI request failed: {e}"),
                )
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            return Err(AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("AI provider returned {status}: {body_text}"),
            ));
        }

        let parsed: ChatCompletionResponse = resp.json().await.map_err(|e| {
            AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("AI response parse failed: {e}"),
            )
        })?;

        let text = parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content.trim().to_string())
            .unwrap_or_default();

        Ok(RespondResponse {
            text,
            language: req.language,
        })
    }

    async fn correct(&self, req: CorrectRequest) -> AppResult<CorrectResponse> {
        if self.api_key.is_empty() || self.endpoint.is_empty() {
            return Err(AppError::new(
                yakassist_core::ErrorCode::Internal,
                "AI provider not configured: set AI_ENDPOINT and AI_API_KEY",
            ));
        }

        let system_prompt = match req.language {
            Language::Dari => {
                "You are an expert Afghan Dari editor. Correct the user's Dari writing (Persian-Arabic script, informal Dari). Fix spelling, grammar, and punctuation while preserving the original meaning and tone. Do NOT translate to English. Return ONLY the corrected Dari text, no explanation, no quotes, no extra words."
            }
            Language::English => {
                "You are an expert editor. Correct the user's writing, fixing spelling, grammar, and punctuation while preserving meaning and tone. Return ONLY the corrected text, no explanation."
            }
        };

        let body = ChatCompletionRequest {
            model: self.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system".to_string(),
                    content: system_prompt.to_string(),
                },
                ChatMessage {
                    role: "user".to_string(),
                    content: req.original_text.clone(),
                },
            ],
            temperature: 0.3,
            max_tokens: Some(500),
        };

        let url = format!("{}/chat/completions", self.endpoint.trim_end_matches('/'));
        let resp = self
            .client
            .post(&url)
            .bearer_auth(&self.api_key)
            .json(&body)
            .send()
            .await
            .map_err(|e| {
                AppError::new(
                    yakassist_core::ErrorCode::Internal,
                    format!("AI request failed: {e}"),
                )
            })?;

        if !resp.status().is_success() {
            let status = resp.status();
            let body_text = resp.text().await.unwrap_or_default();
            return Err(AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("AI provider returned {status}: {body_text}"),
            ));
        }

        let parsed: ChatCompletionResponse = resp.json().await.map_err(|e| {
            AppError::new(
                yakassist_core::ErrorCode::Internal,
                format!("AI response parse failed: {e}"),
            )
        })?;

        let corrected_text = parsed
            .choices
            .into_iter()
            .next()
            .map(|c| c.message.content.trim().to_string())
            .unwrap_or(req.original_text.clone());

        Ok(CorrectResponse {
            original_text: req.original_text,
            corrected_text,
            language: req.language,
        })
    }

    async fn health(&self) -> AppResult<HealthResponse> {
        Ok(HealthResponse {
            healthy: !self.api_key.is_empty() && !self.endpoint.is_empty(),
            provider: self.provider_name().to_string(),
        })
    }
}

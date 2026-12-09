//! HTTP route handlers.

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    response::Json,
    routing::{get, post},
};
use reqwest::Client;
use serde::Serialize;
use tracing::{error, info, warn};
use yakassist_core::Language;
use yakassist_messaging::{MessageProcessor, Update};

use crate::state::AppState;
use crate::telegram_redact::redact_telegram_error;

const TELEGRAM_API: &str = "https://api.telegram.org/bot";

/// Constant-time byte comparison (no early exit).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Health check response.
#[derive(Debug, Serialize)]
pub struct HealthResponse {
    pub status: String,
    pub service: String,
    pub version: String,
    pub default_language: Language,
}

/// Health check endpoint.
pub async fn health(State(_state): State<AppState>) -> (StatusCode, Json<HealthResponse>) {
    let response = HealthResponse {
        status: "ok".to_string(),
        service: "yakassist-backend".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        default_language: Language::Dari,
    };
    (StatusCode::OK, Json(response))
}

/// Build the Axum router with all routes.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/health", get(health))
        .route("/api/v1/webhook/telegram", post(telegram_webhook))
        .with_state(state)
}

/// Send one text message to Telegram. Returns `true` only when Telegram
/// accepted it (`"ok": true`), so the caller can record delivery honestly.
/// `reply_markup` is forwarded when present (inline keyboard buttons).
async fn telegram_send_message(
    client: &Client,
    bot_token: &str,
    chat_id: i64,
    text: &str,
    reply_markup: Option<&serde_json::Value>,
) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    let url = format!("{}{}/sendMessage", TELEGRAM_API, bot_token);
    let mut body = serde_json::json!({
        "chat_id": chat_id,
        "text": text,
        "parse_mode": "HTML",
    });
    if let Some(markup) = reply_markup {
        body["reply_markup"] = markup.clone();
    }

    match client.post(&url).json(&body).send().await {
        Ok(resp) => {
            let status = resp.status();
            let payload: serde_json::Value = resp.json().await.unwrap_or_default();
            let ok = payload.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
            if !ok {
                let description = payload
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown Telegram error");
                error!(chat_id, status = %status, description, "Telegram sendMessage failed");
                return false;
            }
            true
        }
        Err(err) => {
            // Never log the raw reqwest::Error: its Display can embed the
            // full bot-token URL. Log only a redacted description.
            let redacted = redact_telegram_error(&err);
            error!(chat_id, error = %redacted, "Telegram sendMessage request failed");
            false
        }
    }
}

/// Telegram webhook endpoint.
///
/// Telegram expects an HTTP 200 for every webhook it delivers. We always return
/// 200 so Telegram does not retry an update we have already claimed; duplicate
/// protection lives in `processed_messages`, not in the HTTP status.
pub async fn telegram_webhook(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(update): Json<Update>,
) -> StatusCode {
    // Validate Telegram webhook secret if configured (constant-time).
    if let Some(expected) = &state.config.telegram_webhook_secret {
        let provided = headers
            .get("x-telegram-bot-api-secret-token")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
            warn!("webhook secret mismatch or missing; rejecting update");
            return StatusCode::FORBIDDEN;
        }
    }

    let bot_token = match &state.config.telegram_bot_token {
        Some(token) => token.clone(),
        None => {
            warn!("TELEGRAM_BOT_TOKEN not configured; cannot reply");
            return StatusCode::OK;
        }
    };

    // Handle callback queries (inline button presses: confirm/cancel/review).
    if let Some(query) = update.callback_query {
        let Some(ref from) = query.from else {
            return StatusCode::OK;
        };
        if !state.config.authorized_telegram_user_ids.contains(&from.id) {
            warn!(user_id = from.id, "unauthorized callback query ignored");
            return StatusCode::OK;
        }
        let chat_id = query
            .message
            .as_ref()
            .and_then(|m| m.chat.as_ref().map(|c| c.id))
            .unwrap_or(0);
        let data = query.data.as_deref().unwrap_or("");
        let source_message_id = query
            .message
            .as_ref()
            .map(|m| m.message_id);
        let lang = from
            .language_code
            .as_deref()
            .and_then(Language::from_code)
            .unwrap_or(Language::Dari);
        info!(user_id = from.id, data = %data, "callback_query received");
        if let Err(err) = state
            .processor
            .handle_callback_query_with_source_message(
                &from.id.to_string(),
                chat_id,
                source_message_id,
                data,
                &bot_token,
                lang,
            )
            .await
        {
            error!(user_id = from.id, error = %err, "callback_query failed");
        }
        return StatusCode::OK;
    }

    let Some(message) = update.message else {
        warn!("Telegram update without a message or callback query; ignoring");
        return StatusCode::OK;
    };

    let Some(ref from) = message.from else {
        warn!("Telegram message without a sender; ignoring");
        return StatusCode::OK;
    };

    // Authorization: authorized Telegram user ID allow-list.
    if !state.config.authorized_telegram_user_ids.contains(&from.id) {
        warn!(user_id = from.id, "unauthorized Telegram user ignored");
        return StatusCode::OK;
    }

    let chat_id = message.chat.as_ref().map(|c| c.id).unwrap_or(0);
    let message_id = message.message_id;

    // Only text messages carry a request we can understand. Stickers, photos and
    // other update types are acknowledged without a reply.
    let Some(text) = message.text.as_deref() else {
        info!(user_id = from.id, message_id, "non-text message ignored");
        return StatusCode::OK;
    };

    // Profile language is a fallback hint only; the message text decides.
    let profile_language = from.language_code.as_deref().and_then(Language::from_code);

    let result = state
        .processor
        .handle_inbound_text(from.id, chat_id, Some(message_id), text, profile_language)
        .await;

    match result {
        Ok(processed) => {
            info!(
                user_id = from.id,
                message_id,
                conversation_id = %processed.conversation_id,
                language = %processed.language.code(),
                should_send = processed.should_send,
                duplicate = processed.duplicate,
                "inbound message handled"
            );
            if processed.should_send {
                let delivered = telegram_send_message(
                    &Client::new(),
                    &bot_token,
                    chat_id,
                    &processed.text,
                    processed.reply_markup.as_ref(),
                )
                .await;
                if delivered {
                    if let Err(err) = state.processor.mark_delivered(chat_id, message_id).await {
                        warn!(message_id, error = %err, "could not record delivery");
                    }
                }
            }
            StatusCode::OK
        }
        Err(err) => {
            // The processor normally maps failures to a localized message; this
            // branch only runs for unexpected transport-level errors.
            error!(user_id = from.id, message_id, error = %err, "inbound message processing failed");
            let lang = profile_language.unwrap_or(Language::Dari);
            let text = if matches!(lang, Language::English) {
                "I couldn't process that request. Please try again."
            } else {
                "درخواست شما پردازش نشد. لطفاً دوباره تلاش کنید."
            };
            let _ = telegram_send_message(&Client::new(), &bot_token, chat_id, text, None).await;
            StatusCode::OK
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constant_time_eq_works() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"ab", b"abc"));
    }

    #[test]
    fn secret_policy_requires_exact_match() {
        let expected = "super-secret-token";
        let provided_ok = "super-secret-token";
        let provided_bad = "wrong";
        assert!(constant_time_eq(
            provided_ok.as_bytes(),
            expected.as_bytes()
        ));
        assert!(!constant_time_eq(
            provided_bad.as_bytes(),
            expected.as_bytes()
        ));
        assert!(!constant_time_eq("".as_bytes(), expected.as_bytes()));
    }
}

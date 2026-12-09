//! Redaction helpers for Telegram bot tokens in logs and errors.
//!
//! The bot token must never appear in full in HTTP URLs logged by reqwest,
//! tracing fields, error messages, or user-facing replies. These helpers
//! strip the token down to at most a short suffix so operators can correlate
//! failures without leaking credentials.

use reqwest::Error as ReqwestError;

const TELEGRAM_BOT_URL: &str = "api.telegram.org/bot";

/// Return a redacted representation of a Telegram bot token.
///
/// The full token is never returned. At most the last four characters are
/// shown, prefixed by `bot***`, so log lines remain searchable without
/// exposing the credential. If the token is too short to show anything
/// safely, only `bot***` is returned.
pub fn redact_bot_token(token: &str) -> String {
    let token = token.trim();
    if token.len() <= 4 {
        return "bot***".to_string();
    }
    let start = token.len() - 4;
    format!("bot***{}", &token[start..])
}

/// Return the last four digits of a chat id for correlation, never the full
/// chat id and never the bot token.
#[allow(dead_code)]
pub fn redact_chat_id(chat_id: i64) -> String {
    let s = chat_id.abs().to_string();
    if s.len() <= 4 {
        return "***".to_string();
    }
    format!("***{}", &s[s.len() - 4..])
}

/// Scrub every `api.telegram.org/bot<token>` occurrence from a message.
///
/// The token can contain any character that is valid in a URL path segment,
/// so the scrubber replaces the whole token segment up to the next `/` or
/// whitespace. This is deliberately aggressive: a generic error is better
/// than a leaked credential.
pub fn redact_telegram_error_message(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut rest = message;

    while let Some(pos) = rest.find(TELEGRAM_BOT_URL) {
        out.push_str(&rest[..pos]);
        out.push_str("api.telegram.org/bot***");
        let after = &rest[pos + TELEGRAM_BOT_URL.len()..];
        let end = after
            .find(|c: char| c == '/' || c.is_whitespace())
            .unwrap_or(after.len());
        rest = &after[end..];
    }

    out.push_str(rest);
    out
}

/// Return a redacted description of a reqwest error that never embeds a
/// Telegram URL or token. `reqwest::Error`'s `Display` implementation can
/// include the full request URL, which includes the bot token.
pub fn redact_telegram_error(err: &ReqwestError) -> String {
    redact_telegram_error_message(&err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE_TOKEN: &str = "123456789:ABCdefGHIjklMNOpqrsTUVwxyz";

    #[test]
    fn redact_token_never_contains_full_token() {
        let redacted = redact_bot_token(FAKE_TOKEN);
        assert_ne!(redacted, FAKE_TOKEN);
        assert!(!redacted.contains(FAKE_TOKEN));
        assert_eq!(redacted, "bot***wxyz");
    }

    #[test]
    fn redact_token_short_token_safe() {
        let redacted = redact_bot_token("abc");
        assert_eq!(redacted, "bot***");
        assert!(!redacted.contains("abc"));
    }

    #[test]
    fn redact_error_message_removes_full_url() {
        let message = format!(
            "error sending request for url (https://api.telegram.org/bot{FAKE_TOKEN}/sendMessage)"
        );
        let redacted = redact_telegram_error_message(&message);
        assert!(!redacted.contains(FAKE_TOKEN));
        assert!(redacted.contains("api.telegram.org/bot***"));
        assert!(redacted.contains("/sendMessage"));
    }

    #[test]
    fn redact_error_message_without_url_is_unchanged() {
        let message = "connection timed out";
        assert_eq!(redact_telegram_error_message(message), message);
    }

    #[test]
    fn redact_error_message_removes_multiple_occurrences() {
        let message = format!(
            "https://api.telegram.org/bot{FAKE_TOKEN}/sendMessage and https://api.telegram.org/bot{FAKE_TOKEN}/getMe"
        );
        let redacted = redact_telegram_error_message(&message);
        assert!(!redacted.contains(FAKE_TOKEN));
        assert_eq!(redacted.matches("bot***").count(), 2);
    }
}

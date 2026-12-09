//! Telegram Bot API adapter implementing MessagingAdapter.

use yakassist_core::AppResult;

/// Telegram bot adapter.
pub struct TelegramAdapter {
    pub bot_token: String,
}

impl TelegramAdapter {
    pub fn new(bot_token: String) -> Self {
        Self { bot_token }
    }
}

impl Default for TelegramAdapter {
    fn default() -> Self {
        Self::new(String::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_creation() {
        let adapter = TelegramAdapter::new("token".to_string());
        assert!(!adapter.bot_token.is_empty());
    }
}

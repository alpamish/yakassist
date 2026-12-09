-- Idempotency for inbound platform messages and per-user language preference.
--
-- Every Telegram update is claimed exactly once. A duplicate webhook delivery
-- (Telegram retry, double delivery, worker overlap) finds the existing row and
-- never re-runs the pipeline or sends a second reply.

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
);

CREATE INDEX IF NOT EXISTS idx_processed_messages_status
    ON processed_messages(status, started_at);

CREATE TABLE IF NOT EXISTS user_preferences (
    platform VARCHAR(32) NOT NULL,
    platform_user_id VARCHAR(128) NOT NULL,
    preferred_language VARCHAR(8) NOT NULL DEFAULT 'fa-AF',
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (platform, platform_user_id)
);

-- Expense list/summary queries filter by user, type, status and a half-open
-- date range.
CREATE INDEX IF NOT EXISTS idx_transactions_user_type_status_date
    ON transactions(user_id, transaction_type, status, transaction_date DESC);

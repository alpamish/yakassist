-- Pending commands: structured command lifecycle tracking.

CREATE TABLE IF NOT EXISTS pending_commands (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    session_id UUID NOT NULL REFERENCES agent_sessions(id) ON DELETE CASCADE,
    request_id UUID NOT NULL,
    idempotency_key VARCHAR(128) NOT NULL,
    domain VARCHAR(64) NOT NULL,
    action VARCHAR(64) NOT NULL,
    payload JSONB NOT NULL DEFAULT '{}',
    status VARCHAR(32) NOT NULL DEFAULT 'received',
    clarification_question TEXT,
    confirmation_expires_at TIMESTAMPTZ,
    result JSONB,
    execution_mode VARCHAR(32) NOT NULL DEFAULT 'DIRECT_RUST',
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (idempotency_key)
);

CREATE INDEX IF NOT EXISTS idx_pending_commands_session
    ON pending_commands(session_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_pending_commands_status
    ON pending_commands(status, created_at);

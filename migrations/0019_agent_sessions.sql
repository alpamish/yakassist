-- Agent sessions: one persistent session per (channel, chat).
-- Binds an authenticated user to a conversation context that survives restarts.

CREATE TABLE IF NOT EXISTS agent_sessions (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    channel VARCHAR(32) NOT NULL,
    channel_chat_id VARCHAR(128) NOT NULL,
    authenticated_user_id TEXT NOT NULL,
    company_id UUID,
    agent_profile VARCHAR(64) NOT NULL DEFAULT 'default',
    language VARCHAR(8),
    status VARCHAR(32) NOT NULL DEFAULT 'active',
    context JSONB NOT NULL DEFAULT '{}',
    pending_command_id UUID,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    last_activity_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    UNIQUE (channel, channel_chat_id)
);

CREATE INDEX IF NOT EXISTS idx_agent_sessions_user
    ON agent_sessions(authenticated_user_id, status);
CREATE INDEX IF NOT EXISTS idx_agent_sessions_last_activity
    ON agent_sessions(last_activity_at);

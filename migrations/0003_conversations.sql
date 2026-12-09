-- Conversations and messages (documents table is created in 0004; message_attachments comes after).

CREATE TABLE conversations (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id          UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    platform         VARCHAR(32) NOT NULL,    -- telegram, whatsapp
    platform_chat_id VARCHAR(128) NOT NULL,
    platform_user_id VARCHAR(128),
    title            VARCHAR(256),
    started_at       TIMESTAMPTZ DEFAULT NOW(),
    last_activity_at TIMESTAMPTZ DEFAULT NOW()
);

-- Idempotency: one conversation per (platform, chat).
CREATE UNIQUE INDEX idx_conversations_platform_chat
    ON conversations(platform, platform_chat_id);

CREATE TABLE messages (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    conversation_id    UUID NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    user_id            UUID REFERENCES users(id) ON DELETE SET NULL,
    direction          VARCHAR(16) NOT NULL,   -- inbound, outbound
    message_type       VARCHAR(32) NOT NULL,   -- text, voice, image, document, audio, video, forwarded
    original_text      TEXT,
    corrected_text     TEXT,
    language           VARCHAR(8),
    platform_message_id VARCHAR(128),
    sender_id          VARCHAR(128),
    sender_name        VARCHAR(256),
    original_timestamp TIMESTAMPTZ,            -- when originally sent on platform
    received_at        TIMESTAMPTZ DEFAULT NOW(),
    forwarding_timestamp TIMESTAMPTZ,
    is_forwarded       BOOLEAN DEFAULT FALSE,
    forward_from_id    VARCHAR(128),
    forward_from_name  VARCHAR(256),
    comment            TEXT,
    ai_intent          VARCHAR(64),
    ai_entities        JSONB,                  -- extracted entities (amount, date, person, etc.)
    status             VARCHAR(32) DEFAULT 'active',
    created_at         TIMESTAMPTZ DEFAULT NOW()
);

-- Idempotency: dedupe by (conversation, platform_message_id).
CREATE UNIQUE INDEX idx_messages_platform_msg
    ON messages(conversation_id, platform_message_id)
    WHERE platform_message_id IS NOT NULL;

CREATE INDEX idx_messages_conversation ON messages(conversation_id);
CREATE INDEX idx_messages_received ON messages(received_at);

CREATE TABLE forwarded_messages (
    id                   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    message_id           UUID NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    original_platform    VARCHAR(32),
    original_message_id  VARCHAR(128),
    original_sender_id   VARCHAR(128),
    original_timestamp   TIMESTAMPTZ,
    forwarding_user_id   UUID REFERENCES users(id),
    forwarding_timestamp TIMESTAMPTZ DEFAULT NOW()
);

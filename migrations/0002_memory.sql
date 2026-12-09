-- Universal memory: categories, tags, records, relationships.

CREATE TABLE memory_categories (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name       VARCHAR(128) NOT NULL,
    name_dari  VARCHAR(128),
    slug       VARCHAR(128) UNIQUE NOT NULL,
    parent_id  UUID REFERENCES memory_categories(id) ON DELETE SET NULL,
    is_custom  BOOLEAN DEFAULT FALSE,
    created_at TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE memory_tags (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name       VARCHAR(128) NOT NULL,
    slug       VARCHAR(128) UNIQUE NOT NULL,
    color      VARCHAR(16),
    created_at TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE memory_records (
    id                     UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id                UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    category_id            UUID REFERENCES memory_categories(id) ON DELETE SET NULL,
    original_text          TEXT NOT NULL,
    corrected_text         TEXT,
    approved_text          TEXT,
    language               VARCHAR(8) NOT NULL,        -- fa-AF, en, mixed
    correction_status      VARCHAR(32) DEFAULT 'pending', -- pending, approved, rejected, none
    source_type            VARCHAR(32) NOT NULL,       -- telegram, whatsapp, import
    source_platform        VARCHAR(32),                -- telegram, whatsapp
    source_message_id      VARCHAR(128),
    source_conversation_id VARCHAR(128),
    sender_id              VARCHAR(128),
    sender_name            VARCHAR(256),
    original_timestamp     TIMESTAMPTZ,                -- when the message was originally sent
    received_at            TIMESTAMPTZ DEFAULT NOW(),  -- when Yakhshi Assistant received it
    forwarding_timestamp   TIMESTAMPTZ,                -- if forwarded, when forwarded
    comment                TEXT,
    ai_summary             TEXT,
    status                 VARCHAR(32) DEFAULT 'active', -- active, archived, deleted
    created_at             TIMESTAMPTZ DEFAULT NOW(),
    updated_at             TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE memory_record_tags (
    memory_record_id UUID NOT NULL REFERENCES memory_records(id) ON DELETE CASCADE,
    memory_tag_id    UUID NOT NULL REFERENCES memory_tags(id) ON DELETE CASCADE,
    PRIMARY KEY (memory_record_id, memory_tag_id)
);

CREATE TABLE memory_relationships (
    id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    from_record_id    UUID NOT NULL REFERENCES memory_records(id) ON DELETE CASCADE,
    to_record_id      UUID NOT NULL REFERENCES memory_records(id) ON DELETE CASCADE,
    relationship_type VARCHAR(64) NOT NULL, -- related_to, part_of, decision_for, transaction_for
    created_at        TIMESTAMPTZ DEFAULT NOW(),
    CONSTRAINT no_self_ref CHECK (from_record_id <> to_record_id)
);

CREATE INDEX idx_memory_records_user ON memory_records(user_id);
CREATE INDEX idx_memory_records_category ON memory_records(category_id);
CREATE INDEX idx_memory_records_lang ON memory_records(language);
CREATE INDEX idx_memory_records_created ON memory_records(created_at);
-- Full-text search over original + corrected text (simple config handles Dari script reasonably).
CREATE INDEX idx_memory_records_fts ON memory_records
    USING GIN (to_tsvector('simple', original_text || ' ' || coalesce(corrected_text, '')));

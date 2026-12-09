-- AI & corrections. pgvector is optional; embedding_records uses it only if available.

CREATE TABLE ai_provider_settings (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    provider_name VARCHAR(64) NOT NULL, -- openai, anthropic, ollama, gemini
    is_active     BOOLEAN DEFAULT FALSE,
    config        JSONB,                -- endpoint, model (secrets live outside the DB in env)
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE ai_extractions (
    id         UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    message_id UUID REFERENCES messages(id) ON DELETE SET NULL,
    intent     VARCHAR(64),
    entities   JSONB,          -- structured extracted fields
    confidence NUMERIC(3,2),   -- 0.00–1.00
    model_used VARCHAR(128),
    created_at TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE ai_corrections (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    message_id       UUID REFERENCES messages(id) ON DELETE SET NULL,
    memory_record_id UUID REFERENCES memory_records(id) ON DELETE SET NULL,
    original_text    TEXT NOT NULL,
    corrected_text   TEXT NOT NULL,
    language         VARCHAR(8),
    status           VARCHAR(32) DEFAULT 'pending', -- pending, approved, rejected
    approved_by      UUID REFERENCES users(id),
    approved_at      TIMESTAMPTZ,
    model_used       VARCHAR(128),
    created_at       TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE ai_summaries (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    source_table     VARCHAR(64) NOT NULL,
    source_record_id UUID NOT NULL,
    summary_text     TEXT,
    model_used       VARCHAR(128),
    created_at       TIMESTAMPTZ DEFAULT NOW()
);

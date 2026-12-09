-- Documents: uploads, comments, links, versions.

CREATE TABLE documents (
    id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id           UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    title             VARCHAR(256),
    original_filename VARCHAR(256) NOT NULL,
    storage_key       VARCHAR(512) NOT NULL,
    mime_type         VARCHAR(128),
    file_size_bytes   BIGINT,
    checksum_sha256   VARCHAR(64),
    category          VARCHAR(128),
    uploaded_at       TIMESTAMPTZ DEFAULT NOW(),
    status            VARCHAR(32) DEFAULT 'active',
    ocr_status        VARCHAR(32) DEFAULT 'not_requested', -- not_requested, pending, completed, failed
    ocr_text          TEXT,
    ai_summary        TEXT,
    created_at        TIMESTAMPTZ DEFAULT NOW(),
    updated_at        TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE document_comments (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    document_id UUID NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    user_id     UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    comment     TEXT NOT NULL,
    created_at  TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE document_links (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    document_id      UUID NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    linked_table     VARCHAR(64) NOT NULL, -- memory_records, transactions, decisions, etc.
    linked_record_id UUID NOT NULL,
    link_type        VARCHAR(64),          -- evidence, reference, attachment
    created_at       TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE document_versions (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    document_id UUID NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
    storage_key VARCHAR(512) NOT NULL,
    version_no  INTEGER NOT NULL,
    changed_by  UUID REFERENCES users(id),
    changed_at  TIMESTAMPTZ DEFAULT NOW(),
    change_note TEXT
);

CREATE INDEX idx_documents_user ON documents(user_id);
CREATE INDEX idx_documents_category ON documents(category);
CREATE INDEX idx_document_links_table_record ON document_links(linked_table, linked_record_id);

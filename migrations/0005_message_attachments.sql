-- Message attachments: files attached to a message; may be promoted to a document.

CREATE TABLE message_attachments (
    id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    message_id        UUID NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    document_id       UUID REFERENCES documents(id) ON DELETE SET NULL,
    storage_key       VARCHAR(512) NOT NULL,   -- object storage path
    original_filename VARCHAR(256) NOT NULL,
    mime_type         VARCHAR(128),
    file_size_bytes   BIGINT,
    checksum_sha256   VARCHAR(64),             -- integrity check
    width             INTEGER,                 -- for images/video
    height            INTEGER,
    duration_seconds  INTEGER,                 -- for audio/voice
    created_at        TIMESTAMPTZ DEFAULT NOW()
);

CREATE INDEX idx_message_attachments_message ON message_attachments(message_id);

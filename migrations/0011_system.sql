-- System: audit logs, notifications, integrations.

CREATE TABLE audit_logs (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       UUID REFERENCES users(id),
    entity_type   VARCHAR(64) NOT NULL,
    entity_id     UUID NOT NULL,
    action        VARCHAR(64) NOT NULL, -- create, update, delete, post, reverse, approve
    before_values JSONB,
    after_values  JSONB,
    details       TEXT,
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE notifications (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id      UUID NOT NULL REFERENCES users(id),
    channel      VARCHAR(32) NOT NULL, -- telegram, email, in_app
    title        VARCHAR(256),
    message      TEXT,
    message_dari TEXT,
    status       VARCHAR(32) DEFAULT 'pending', -- pending, sent, failed, read
    sent_at      TIMESTAMPTZ,
    created_at   TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE integration_connections (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    integration_type VARCHAR(64) NOT NULL, -- yakhshi_ledger, erpnext, whatsapp
    config           JSONB,
    is_active        BOOLEAN DEFAULT TRUE,
    last_sync_at     TIMESTAMPTZ,
    created_at       TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE synchronization_events (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    integration_id UUID REFERENCES integration_connections(id),
    entity_type    VARCHAR(64),
    entity_id      UUID,
    direction      VARCHAR(16), -- inbound, outbound
    status         VARCHAR(32), -- success, failed, pending
    error_message  TEXT,
    created_at     TIMESTAMPTZ DEFAULT NOW()
);

CREATE INDEX idx_audit_logs_entity ON audit_logs(entity_type, entity_id);
CREATE INDEX idx_audit_logs_created ON audit_logs(created_at);
CREATE INDEX idx_notifications_user_status ON notifications(user_id, status);

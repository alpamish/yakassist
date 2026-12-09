-- Granular roles and audit trail for authorization decisions.

CREATE TABLE IF NOT EXISTS user_roles (
    user_id TEXT PRIMARY KEY,
    role VARCHAR(32) NOT NULL DEFAULT 'read_only',
    company_id UUID,
    display_name TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_user_roles_role ON user_roles(role);

CREATE TABLE IF NOT EXISTS authorization_audit (
    id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id TEXT NOT NULL,
    role VARCHAR(32) NOT NULL,
    module VARCHAR(64) NOT NULL,
    action VARCHAR(64) NOT NULL,
    mutates BOOLEAN NOT NULL,
    allowed BOOLEAN NOT NULL,
    intent VARCHAR(96),
    execution_mode VARCHAR(32),
    request_id UUID,
    reason TEXT,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_authz_audit_user ON authorization_audit(user_id, created_at DESC);
CREATE INDEX IF NOT EXISTS idx_authz_audit_denied ON authorization_audit(allowed, created_at DESC);

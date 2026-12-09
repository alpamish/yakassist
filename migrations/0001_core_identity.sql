-- Core identity tables: users, sessions, and the authorized Telegram allow-list.

CREATE TABLE users (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    telegram_id     BIGINT UNIQUE,                 -- nullable for service-only users
    username        VARCHAR(128),
    first_name      VARCHAR(128),
    last_name       VARCHAR(128),
    phone           VARCHAR(64),
    preferred_lang  VARCHAR(8) DEFAULT 'fa-AF',    -- Dari default
    role            VARCHAR(32) DEFAULT 'USER',    -- ADMIN, MANAGER, USER, VIEWER
    is_active       BOOLEAN DEFAULT TRUE,
    created_at      TIMESTAMPTZ DEFAULT NOW(),
    updated_at      TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE user_sessions (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    user_id       UUID NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    refresh_token VARCHAR(512),
    expires_at    TIMESTAMPTZ NOT NULL,
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

-- Authorized Telegram user IDs (allow-list for bot access).
CREATE TABLE authorized_telegram_users (
    telegram_id BIGINT PRIMARY KEY,
    user_id     UUID REFERENCES users(id) ON DELETE SET NULL,
    added_by    UUID REFERENCES users(id),
    added_at    TIMESTAMPTZ DEFAULT NOW(),
    is_active   BOOLEAN DEFAULT TRUE
);

CREATE INDEX idx_users_telegram_id ON users(telegram_id);

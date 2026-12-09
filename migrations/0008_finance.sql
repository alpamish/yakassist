-- Finance / ledger. Exchange rates and accounts before transactions (FK dependencies).

CREATE TABLE exchange_rates (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    from_currency VARCHAR(8) NOT NULL,
    to_currency   VARCHAR(8) NOT NULL,
    rate          NUMERIC(18,8) NOT NULL,
    source        VARCHAR(128),
    rate_date     DATE NOT NULL,
    direction     VARCHAR(16) NOT NULL, -- buy, sell, mid
    recorded_by   UUID REFERENCES users(id),
    recorded_at   TIMESTAMPTZ DEFAULT NOW()
);

CREATE INDEX idx_exchange_rates_currencies ON exchange_rates(from_currency, to_currency, rate_date);

CREATE TABLE financial_accounts (
    id           UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name         VARCHAR(256) NOT NULL,
    name_dari    VARCHAR(256),
    account_type VARCHAR(32) NOT NULL, -- cash, bank, wallet, receivable, payable, expense, income
    currency     VARCHAR(8) NOT NULL DEFAULT 'AFN',
    is_active    BOOLEAN DEFAULT TRUE,
    created_at   TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE transactions (
    id                   UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    reference            VARCHAR(64) UNIQUE NOT NULL, -- TXN-#####
    user_id              UUID NOT NULL REFERENCES users(id),
    financial_account_id UUID REFERENCES financial_accounts(id),
    contact_id           UUID REFERENCES contacts(id),
    project_id           UUID REFERENCES projects(id),
    transaction_type     VARCHAR(32) NOT NULL, -- expense, payment, receipt, salary, advance, purchase, sale, transfer, other
    amount               NUMERIC(18,4) NOT NULL, -- exact decimal
    currency             VARCHAR(8) NOT NULL DEFAULT 'AFN',
    exchange_rate_id     UUID REFERENCES exchange_rates(id),
    converted_amount     NUMERIC(18,4),          -- amount in account currency
    description          TEXT,
    description_dari     TEXT,
    original_message_id  UUID REFERENCES messages(id),
    original_text        TEXT,                   -- preserve user's original wording
    status               VARCHAR(32) NOT NULL DEFAULT 'draft', -- draft, pending_confirmation, confirmed, posted, reversed
    transaction_date     DATE NOT NULL,          -- Gregorian date for DB ops
    shamsi_date_text     VARCHAR(64),            -- original Shamsi text preserved
    shamsi_year          INTEGER,
    shamsi_month         INTEGER,
    shamsi_day           INTEGER,
    confirmation_required BOOLEAN DEFAULT TRUE,
    confirmed_by         UUID REFERENCES users(id),
    confirmed_at         TIMESTAMPTZ,
    posted_at            TIMESTAMPTZ,
    reversed_at          TIMESTAMPTZ,
    reversal_of_id       UUID REFERENCES transactions(id),
    created_at           TIMESTAMPTZ DEFAULT NOW(),
    updated_at           TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE transaction_lines (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    transaction_id UUID NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    line_number    INTEGER NOT NULL,
    account_id     UUID NOT NULL REFERENCES financial_accounts(id),
    debit          NUMERIC(18,4) DEFAULT 0,
    credit         NUMERIC(18,4) DEFAULT 0,
    amount         NUMERIC(18,4),
    currency       VARCHAR(8) DEFAULT 'AFN',
    description    TEXT,
    created_at     TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE ledger_entries (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    transaction_id UUID NOT NULL REFERENCES transactions(id) ON DELETE CASCADE,
    account_id     UUID NOT NULL REFERENCES financial_accounts(id),
    debit          NUMERIC(18,4) DEFAULT 0,
    credit         NUMERIC(18,4) DEFAULT 0,
    balance_after  NUMERIC(18,4),
    occurred_at    TIMESTAMPTZ NOT NULL,
    reference      VARCHAR(128),
    created_by     UUID REFERENCES users(id),
    created_at     TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE approvals (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    entity_type   VARCHAR(64) NOT NULL, -- transaction, claim, payment, decision
    entity_id     UUID NOT NULL,
    status        VARCHAR(32) NOT NULL DEFAULT 'pending', -- pending, approved, rejected
    approved_by   UUID REFERENCES users(id),
    approved_at   TIMESTAMPTZ,
    approval_note TEXT,
    created_by    UUID REFERENCES users(id),
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

CREATE INDEX idx_transactions_ref ON transactions(reference);
CREATE INDEX idx_transactions_user ON transactions(user_id);
CREATE INDEX idx_transactions_date ON transactions(transaction_date);
CREATE INDEX idx_transactions_status ON transactions(status);
CREATE INDEX idx_transactions_currency ON transactions(currency);
CREATE INDEX idx_ledger_entries_account_date ON ledger_entries(account_id, occurred_at);
CREATE INDEX idx_transaction_lines_txn ON transaction_lines(transaction_id);

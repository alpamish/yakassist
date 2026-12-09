-- Business entities: contacts as party hub, with role-specific extensions.

CREATE TABLE contacts (
    id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    contact_type      VARCHAR(32) NOT NULL, -- employee, contractor, supplier, customer, other
    name              VARCHAR(256) NOT NULL,
    name_dari         VARCHAR(256),
    father_name       VARCHAR(256),
    phone             VARCHAR(64),
    alternative_phone VARCHAR(64),
    email             VARCHAR(256),
    address           TEXT,
    national_id       VARCHAR(64),
    status            VARCHAR(32) DEFAULT 'active', -- active, inactive, suspended, blacklisted, archived
    created_by        UUID REFERENCES users(id),
    created_at        TIMESTAMPTZ DEFAULT NOW(),
    updated_at        TIMESTAMPTZ DEFAULT NOW()
);

CREATE INDEX idx_contacts_type ON contacts(contact_type);
CREATE INDEX idx_contacts_phone ON contacts(phone);

CREATE TABLE employees (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    contact_id      UUID NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    job_title       VARCHAR(128),
    department      VARCHAR(64),
    employment_type VARCHAR(32), -- full_time, part_time, contract
    salary_amount   NUMERIC(18,4),
    salary_currency VARCHAR(8) DEFAULT 'AFN',
    hire_date       DATE,
    bank_account    VARCHAR(128),
    created_at      TIMESTAMPTZ DEFAULT NOW(),
    updated_at      TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE contractors (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    contact_id      UUID NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    contractor_type VARCHAR(64), -- machinery, transportation, labor, material_supplier, other
    company_name    VARCHAR(256),
    license_number  VARCHAR(128),
    status          VARCHAR(32) DEFAULT 'active',
    created_at      TIMESTAMPTZ DEFAULT NOW(),
    updated_at      TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE suppliers (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    contact_id  UUID NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    supply_type VARCHAR(64),
    status      VARCHAR(32) DEFAULT 'active',
    created_at  TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE customers (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    contact_id    UUID NOT NULL REFERENCES contacts(id) ON DELETE CASCADE,
    customer_type VARCHAR(64),
    status        VARCHAR(32) DEFAULT 'active',
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

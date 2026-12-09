-- Decisions, commitments, reminders.

CREATE TABLE decisions (
    id                 UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    title              VARCHAR(256) NOT NULL,
    title_dari         VARCHAR(256),
    description        TEXT,
    description_dari   TEXT,
    decision_type      VARCHAR(32), -- discussion, proposal, instruction, confirmed_decision
    status             VARCHAR(32) DEFAULT 'pending', -- pending, confirmed, cancelled, completed
    decision_date      DATE,
    effective_date     DATE,
    due_date           DATE,
    related_project_id UUID REFERENCES projects(id),
    related_subject    VARCHAR(256),
    created_by         UUID REFERENCES users(id),
    created_at         TIMESTAMPTZ DEFAULT NOW(),
    updated_at         TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE commitments (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    decision_id UUID REFERENCES decisions(id) ON DELETE CASCADE,
    title       VARCHAR(256),
    description TEXT,
    owner_id    UUID REFERENCES contacts(id),
    due_date    DATE,
    status      VARCHAR(32) DEFAULT 'open', -- open, in_progress, completed, overdue
    created_at  TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE reminders (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    decision_id   UUID REFERENCES decisions(id) ON DELETE CASCADE,
    commitment_id UUID REFERENCES commitments(id),
    reminder_date TIMESTAMPTZ NOT NULL,
    message       TEXT,
    sent          BOOLEAN DEFAULT FALSE,
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

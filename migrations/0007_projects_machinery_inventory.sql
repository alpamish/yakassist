-- Projects, machinery, inventory.

CREATE TABLE projects (
    id          UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name        VARCHAR(256) NOT NULL,
    name_dari   VARCHAR(256),
    description TEXT,
    location    VARCHAR(256),
    start_date  DATE,
    end_date    DATE,
    status      VARCHAR(32) DEFAULT 'active',
    created_by  UUID REFERENCES users(id),
    created_at  TIMESTAMPTZ DEFAULT NOW(),
    updated_at  TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE machinery (
    id               UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name             VARCHAR(256) NOT NULL,
    name_dari        VARCHAR(256),
    type             VARCHAR(128), -- excavator, dump truck, loader, etc.
    plate_number     VARCHAR(64),
    model            VARCHAR(128),
    owner_type       VARCHAR(32),  -- company, contractor_owned, rented, leased
    owner_contact_id UUID REFERENCES contacts(id),
    status           VARCHAR(32) DEFAULT 'operational', -- operational, under_maintenance, out_of_service
    fuel_type        VARCHAR(32),
    hourly_rate      NUMERIC(18,4),
    daily_rate       NUMERIC(18,4),
    currency         VARCHAR(8) DEFAULT 'AFN',
    created_at       TIMESTAMPTZ DEFAULT NOW(),
    updated_at       TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE machinery_assignments (
    id             UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    machinery_id   UUID NOT NULL REFERENCES machinery(id) ON DELETE CASCADE,
    contractor_id  UUID REFERENCES contractors(id) ON DELETE SET NULL,
    project_id     UUID REFERENCES projects(id) ON DELETE SET NULL,
    assigned_from  DATE,
    assigned_to    DATE,
    transferred_by UUID REFERENCES users(id),
    created_at     TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE inventory_items (
    id              UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name            VARCHAR(256) NOT NULL,
    name_dari       VARCHAR(256),
    category        VARCHAR(64), -- engine_oil, oil_filter, fuel_filter, spare_part, kitchen_consumable, other
    unit            VARCHAR(32), -- liter, piece, kilogram, etc.
    current_stock   NUMERIC(18,4) DEFAULT 0,
    min_stock_level NUMERIC(18,4) DEFAULT 0,
    unit_cost       NUMERIC(18,4),
    currency        VARCHAR(8) DEFAULT 'AFN',
    is_consumable   BOOLEAN DEFAULT TRUE,
    status          VARCHAR(32) DEFAULT 'active',
    created_at      TIMESTAMPTZ DEFAULT NOW(),
    updated_at      TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE stock_locations (
    id            UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    name          VARCHAR(256) NOT NULL,
    location_type VARCHAR(64), -- warehouse, vehicle, site, office
    created_at    TIMESTAMPTZ DEFAULT NOW()
);

CREATE TABLE inventory_movements (
    id                UUID PRIMARY KEY DEFAULT gen_random_uuid(),
    inventory_item_id UUID NOT NULL REFERENCES inventory_items(id) ON DELETE CASCADE,
    movement_type     VARCHAR(32) NOT NULL, -- issue, receipt, adjustment, return
    quantity          NUMERIC(18,4) NOT NULL,
    unit_cost         NUMERIC(18,4),
    from_location_id  UUID REFERENCES stock_locations(id),
    to_location_id    UUID REFERENCES stock_locations(id),
    machinery_id      UUID REFERENCES machinery(id),
    contractor_id     UUID REFERENCES contractors(id),
    reference_type    VARCHAR(64), -- machinery_issue, purchase, etc.
    reference_id      UUID,
    notes             TEXT,
    created_by        UUID REFERENCES users(id),
    created_at        TIMESTAMPTZ DEFAULT NOW()
);

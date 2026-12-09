-- Strengthen inventory schema: SKU, description, auditable stock transactions.

ALTER TABLE inventory_items
    ADD COLUMN IF NOT EXISTS sku VARCHAR(128),
    ADD COLUMN IF NOT EXISTS description TEXT,
    ADD COLUMN IF NOT EXISTS created_by TEXT;

ALTER TABLE inventory_movements
    ADD COLUMN IF NOT EXISTS transaction_type VARCHAR(32) NOT NULL DEFAULT 'adjustment',
    ADD COLUMN IF NOT EXISTS total_cost NUMERIC(18,4),
    ADD COLUMN IF NOT EXISTS currency VARCHAR(8) NOT NULL DEFAULT 'AFN',
    ADD COLUMN IF NOT EXISTS transaction_date TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    ADD COLUMN IF NOT EXISTS reference VARCHAR(128),
    ADD COLUMN IF NOT EXISTS created_by_user TEXT;

CREATE INDEX IF NOT EXISTS idx_inventory_movements_item_date
    ON inventory_movements(inventory_item_id, transaction_date DESC);
CREATE INDEX IF NOT EXISTS idx_inventory_movements_type
    ON inventory_movements(transaction_type);
CREATE INDEX IF NOT EXISTS idx_inventory_items_sku
    ON inventory_items(sku);

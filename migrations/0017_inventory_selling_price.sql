-- Add selling price to inventory items (separate from unit_cost).
ALTER TABLE inventory_items ADD COLUMN IF NOT EXISTS selling_price NUMERIC(18,4);

-- Per-user inventory ownership.
--
-- inventory_items previously had no owner column. Add a nullable user_id so a
-- Telegram user can register items that belong to them, while keeping
-- pre-existing/global items (user_id IS NULL) visible to everyone.

ALTER TABLE inventory_items ADD COLUMN IF NOT EXISTS user_id TEXT;
ALTER TABLE inventory_items ADD COLUMN IF NOT EXISTS created_via VARCHAR(32);

CREATE INDEX IF NOT EXISTS idx_inventory_items_user_status
    ON inventory_items(user_id, status);

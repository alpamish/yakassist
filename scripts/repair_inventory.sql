-- Inventory repair for user 6727939292.
-- Mode: apply. For a dry run, wrap in BEGIN ... ROLLBACK instead of COMMIT.

BEGIN;

-- Before: snapshot of corrupt rows.
CREATE TEMP TABLE _repair_before AS
SELECT id, name, unit, current_stock, unit_cost, selling_price, currency, status, created_at
FROM inventory_items
WHERE user_id = '6727939292';

-- 1. Clean leaked price phrases from names (no prices are invented).
UPDATE inventory_items
SET name = 'Engine Oil 25L', updated_at = NOW()
WHERE id = 'fc438169-8d7b-4bd8-a092-b47f7241304b';

UPDATE inventory_items
SET name = 'Engine Oil 5L', updated_at = NOW()
WHERE id = 'ca6198d6-4866-4cde-8b11-deb6dfb9bb29';

-- 2. Soft-delete the three buggy rows so fresh, costed records can be created
--    by the agent. Audit history is preserved (rows remain, status only changes).
UPDATE inventory_items
SET status = 'inactive', updated_at = NOW()
WHERE user_id = '6727939292';

COMMIT;

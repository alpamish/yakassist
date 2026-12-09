-- DRY RUN: shows what the repair WOULD do, without committing.
BEGIN;
SELECT id, name, unit, current_stock, unit_cost, selling_price, currency, status
FROM inventory_items WHERE user_id = '6727939292' ORDER BY created_at;
-- Proposed name cleanup (preview only):
SELECT id,
       name AS current_name,
       CASE
         WHEN id = 'fc438169-8d7b-4bd8-a092-b47f7241304b' THEN 'Engine Oil 25L'
         WHEN id = 'ca6198d6-4866-4cde-8b11-deb6dfb9bb29' THEN 'Engine Oil 5L'
         ELSE name
       END AS proposed_name
FROM inventory_items WHERE user_id = '6727939292';
-- Proposed soft-delete (status -> inactive) for all three buggy rows.
ROLLBACK;

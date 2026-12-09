-- Fix user_id type in transactions table: platform user IDs (e.g. Telegram chat IDs) are text, not UUIDs.
-- This makes transactions.user_id consistent with conversations.user_id, messages.user_id, and
-- memory_records.user_id (all converted to TEXT in migration 0013).

-- Step 1: Drop foreign key constraint first.
ALTER TABLE transactions DROP CONSTRAINT IF EXISTS transactions_user_id_fkey;

-- Step 2: Drop indexes on user_id.
DROP INDEX IF EXISTS idx_transactions_user;

-- Step 3: Alter user_id column from UUID to TEXT.
ALTER TABLE transactions ALTER COLUMN user_id TYPE TEXT USING user_id::TEXT;

-- Step 4: Recreate index on user_id (text).
CREATE INDEX IF NOT EXISTS idx_transactions_user ON transactions(user_id);

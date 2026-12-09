-- Fix user_id type: platform user IDs (e.g. Telegram chat IDs) are text, not UUIDs.
-- Step 1: Drop foreign key constraints first.
ALTER TABLE conversations DROP CONSTRAINT IF EXISTS conversations_user_id_fkey;
ALTER TABLE messages DROP CONSTRAINT IF EXISTS messages_user_id_fkey;
ALTER TABLE memory_records DROP CONSTRAINT IF EXISTS memory_records_user_id_fkey;

-- Step 2: Alter user_id columns from UUID to TEXT.
ALTER TABLE conversations ALTER COLUMN user_id TYPE TEXT USING user_id::TEXT;
ALTER TABLE messages ALTER COLUMN user_id TYPE TEXT USING user_id::TEXT;
ALTER TABLE memory_records ALTER COLUMN user_id TYPE TEXT USING user_id::TEXT;

-- Step 3: Recreate indexes on user_id (text).
CREATE INDEX IF NOT EXISTS idx_conversations_user ON conversations(user_id);
CREATE INDEX IF NOT EXISTS idx_messages_user ON messages(user_id);
CREATE INDEX IF NOT EXISTS idx_memory_records_user ON memory_records(user_id);

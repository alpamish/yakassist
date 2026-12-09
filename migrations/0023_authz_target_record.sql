-- Add target record tracking and audit metadata completeness.

ALTER TABLE authorization_audit
    ADD COLUMN IF NOT EXISTS target_record_id TEXT;

-- Ensure request_id can be stored as provided (keep UUID but allow cast).
-- No breaking change: existing rows remain valid.
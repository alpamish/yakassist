# Phase 3 Checkpoint — Financial Authorization & Idempotency Hardening

Status: completed

## Scope
- Service-level authorization (defense-in-depth) for finance and inventory mutations.
- Role-based access control (admin/accountant/operator/read-only) shared via yakassist-core.
- Authorization audit logging.
- Operation-level idempotency keys for create/confirm/reverse transactions.
- Idempotency key ownership and payload fingerprint validation.
- Stale claim recovery for expired in-progress keys.
- Trusted actor identity used instead of AI/user-supplied input.
- Updated backend call sites (confirm/reverse callbacks and draft creation).
- Concurrent confirm/reverse single-post/single-reversal guards.

## Security decisions
- Authorization is evaluated before any idempotency claim or replay.
- Trusted actor_user_id is used for user_id ownership and idempotency ownership; input.user_id is never trusted.
- Idempotency keys are scoped to (key, user_id, command_fingerprint); cross-user or cross-payload reuse is rejected.
- Expired claimed keys may be recovered and re-claimed safely.
- Confirm and reverse operations complete their idempotency keys after commit so duplicates replay the stored result.
- Inventory mutations enforce role authorization and per-user ownership scoping.

## Files changed (Phase 3)
- yakassist-core/src/authz.rs
- yakassist-core/src/lib.rs
- yakassist-backend/src/permissions.rs
- yakassist-backend/src/message_processor.rs
- yakassist-finance/src/service.rs
- migrations/0021_idempotency_keys.sql
- migrations/0022_rbac.sql
- migrations/0023_authz_target_record.sql
- .env.example
- .gitignore

## Verification commands
- cargo fmt --check
- cargo check --workspace
- cargo test --workspace (with DATABASE_URL set)

## Actual test results
- cargo fmt --check: PASS
- cargo check --workspace: PASS (warnings only)
- cargo test --workspace: PASS
  - yakassist-backend: 72 tests passed
  - yakassist-finance: 8 database tests passed
  - yakassist-backend dedup: 2 database tests passed
  - yakassist-backend permissions: 3 tests passed
  - yakassist-core / messaging / others: 0 failures

## Known limitations
- CommandEngine/AI interpreter intentionally not enabled.
- Idempotency completion happens after transaction commit; a crash between commit and completion leaves a claimed key that recovers after expiry.
- No HTTP integration tests present in yakassist-backend/tests (directory empty).
- Database must have migrations 0021-0023 applied.

## Status
completed

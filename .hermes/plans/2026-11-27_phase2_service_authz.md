# YakAssist Security Stabilization — Phase 2 (Service-Level Authorization & Hardening)

## Scope
Close the remaining architectural gaps identified in the gap report:
1. Service-level authorization (defense-in-depth).
2. Operation-level idempotency scaffolding.
3. HTTP-level webhook/callback integration tests.
4. Credential rotation documentation.

## Phase A — Service-Level Authorization (highest priority)
Move `Role` to `yakassist-core` so both backend and finance share one policy.
Add an `Actor` context (user_id + role) passed into sensitive service methods.
Finance: confirm, reverse, cancel, create, exchange rate, account creation.
Inventory: item creation, stock transaction, adjustment, purchase, sale.
Each method enforces role permission before mutation; ownership preserved.

## Phase B — Operation-Level Idempotency
Add `idempotency_keys` usage for financial create/confirm/reverse.
Detect possible duplicates (same user, amount, type, date within window) and return a
"possible duplicate — confirm?" response instead of blindly creating.

## Phase C — HTTP Webhook/Callback Integration Tests
Add integration tests in yakassist-backend/tests using axum test utilities:
valid secret, invalid secret, missing secret (dev/prod), unauthorized user, unauthorized callback.

## Phase D — Credential Rotation & Deployment
Document rotation steps; verify no secrets in logs.

## Constraints
- Keep CommandEngine disabled.
- Preserve legacy pipeline.
- No unrelated refactoring.
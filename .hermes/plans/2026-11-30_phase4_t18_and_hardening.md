# Phase 4 — T18 + Shared Hardening Execution Plan

Date: 2026-11-30. Supersedes the "remaining tasks" section of
`phase4_completion_roadmap.md`.

Baseline: T17 complete (MemoryStore migrated, unknown-action default fail-closed).
92 backend tests green at HEAD.

## Scope

| # | Task | Outcome |
|---|---|---|
| 1 | T18 — administrative operations | `assign_role`, `record_exchange_rate`, `create_account` reachable through CommandEngine, admin-only |
| 2 | Pending-command expiry enforcement | Expired confirmation is rejected in the callback path |
| 3 | Service-level authz review | Confirm every admin service method denies non-admin actors |
| 4 | Stuck "processing" recovery | A crashed claim cannot permanently block a retry |
| 5 | Regression tests | T18 + expiry + recovery tests in DB-backed modules |
| 6 | Documentation | Roadmap status matrix updated with evidence |

## 1. T18 — Administrative operations

### Design decisions

- New `Domain::Admin` plus `Action::{AssignRole, RecordExchangeRate, CreateAccount}`.
  Keeping admin commands in their own domain avoids overloading `Expense`/`General`.
- Command permission maps all three to module `admin`; only `Role::Admin` is
  granted that module, so non-admins are denied at the command checkpoint
  before any pending row is created.
- Service methods keep their existing defense-in-depth checks
  (`finance/update`, `finance/create`, `users/assign_role`). The command gate is
  stricter than the service gate on purpose.
- Parsing stays deterministic-first: explicit `assign role`, `exchange rate`,
  `create account` phrasings. AI intent names are mapped for parity.

### Files

- `yakassist-core/src/lib.rs` — Domain/Action variants + Display.
- `yakassist-core/src/authz.rs` — `admin` module grant for Admin.
- `yakassist-backend/src/command.rs` — catalog entries (required fields).
- `yakassist-backend/src/permissions.rs` — module list, command_permission,
  intent_permission.
- `yakassist-backend/src/intent.rs` — new intents, parameters, rules, AI mapping.
- `yakassist-backend/src/parsers/mod.rs` — command build + payload + clarification.
- `yakassist-backend/src/command_engine.rs` — routes to service methods.
- `yakassist-backend/src/message_processor.rs` — add to migrated set.
- `yakassist-backend/src/phase4_t18_tests.rs` — new test module.

### Acceptance

- Admin can assign a role / record a rate / create an account via the pipeline.
- Operator, Accountant, ReadOnly are denied and create no pending row.
- Every attempted admin command writes an `authorization_audit` row with
  `execution_mode = 'command_engine'`.

## 2. Pending-command expiry enforcement

Problem: `mark_waiting` sets `confirmation_expires_at` only for clarification
rows, and nothing reads it. Confirmation rows are stored as `completed` with no
expiry, so a stale button stays live forever.

### Design

- `dispatch` stamps `confirmation_expires_at = NOW() + interval` on any result
  that `requires_confirmation` (stored with the completed result).
- `CommandEngine::find_pending_for_transaction(txn_id)` resolves the pending row
  that produced a transaction, by `result->>'transaction_id'`.
- `confirm_txn` and `reverse_txn` callbacks reject an expired pending row,
  reply "expired, please resubmit", and do not touch the transaction.
- Missing pending row (legacy draft created before T14) is allowed to proceed:
  the draft status guard in the finance service still protects it.

### Acceptance

- Forcing `confirmation_expires_at` into the past makes the confirm callback
  refuse and leaves the transaction in `draft`.

## 3. Service-level authorization review

Verify `record_exchange_rate`, `create_account`, `assign_role` deny
non-admin actors directly (not only through the command gate). Add unit-level
DB tests when a gap appears.

## 4. Stuck "processing" recovery

- Add `CommandEngine::release_stale_processing(key, older_than)` — marks rows
  stuck in `processing` past the window as `failed` with a retryable code.
- Call it from `dispatch` when a replay hits a `processing` row so the next
  attempt can re-execute instead of blocking forever.

### Acceptance

- A row left in `processing` with an old `updated_at` no longer blocks the
  following dispatch of the same key.

## 5. Tests

One module per task area, all DB-backed and skipping nothing when
`DATABASE_URL` is set:
`phase4_t18_tests.rs` (T18), `phase4_t19_tests.rs` (expiry + recovery).

## 6. Verification gate

- `cargo check --workspace`
- `cargo test -p yakassist-backend` (full module, DATABASE_URL sourced from .env)
- `cargo test --workspace`

## Order

1 → 2 → 3 → 4 → 5 → 6. Each step lands with its tests before the next begins.

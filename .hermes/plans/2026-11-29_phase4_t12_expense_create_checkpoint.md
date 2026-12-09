# Phase 4 T12 Checkpoint — EXPENSE_CREATE CommandEngine Migration

Status: complete. Baseline c336215 (T11 audit) stable.

## 1. Objective and scope

Migrate EXPENSE_CREATE into the Phase 4 CommandEngine architecture as the first
controlled financial mutation migration. Scope limited to expense creation only.

## 2. Starting commit

c336215 (Phase 4 T11 mutation readiness audit).

## 3. Final commit

See git log (committed on top of c336215).

## 4. Architecture and routing changes

### Routing (message_processor.rs)
- Added `UserIntent::ExpenseCreate` to the `migrated_readonly` match set.
- Migrated branch now handles ExpenseCreate alongside read-only commands.
- On success, reply_markup (confirm/cancel/review inline buttons) propagated to ProcessedMessage.
- Fail-closed: if no session resolves, ExpenseCreate returns rejection instead of falling through to legacy.

### CommandEngine (command_engine.rs)
- Added `(Domain::Expense, Action::Create)` arm in `route()`.
- Creates draft transaction via `finance.create_transaction(user_id, input, Some(idempotency_key))`.
- Returns StructuredResult with reply_markup for inline confirmation buttons.
- `StructuredResult` gained a `reply_markup: Option<Value>` field.

### Trusted identity
- Actor identity from `session.authenticated_user_id` (server-derived from platform user id).
- `build_normalized_command` binds session; payload user_id never consulted.
- `finance.create_transaction` receives `&user_id` from session.

## 5. Files changed

- yakassist-backend/src/command_engine.rs (117 insertions: StructuredResult reply_markup field + Expense Create route)
- yakassist-backend/src/main.rs (2 insertions: test module registration)
- yakassist-backend/src/message_processor.rs (13 insertions: ExpenseCreate in migrated set, reply_markup propagation, fail-closed no-session arm)
- yakassist-backend/src/phase4_t12_tests.rs (new: 7 DB-backed tests)

No changes to finance service, core authz, permissions, or migrations.

## 6. Authorization implementation

- Command path: `command_permission` → `("expense", "create", true)` → `require(role, "expense", "create", true)`.
- Service level: `finance.create_transaction` calls `resolve_role` + `require` before idempotency.
- ReadOnly users denied at both layers. Verified by T12 test #2.
- Fail-closed: unknown intent → "not supported"; missing session → rejection.

## 7. Trusted identity implementation

- `session.authenticated_user_id` propagated to route() as `user_id`.
- Idempotency key computed from session identity + fingerprint.
- Payload `user_id` injection ignored (verified by T10 #4).
- Audit actor = trusted identity (verified by T12 audit test).

## 8. Draft and confirmation lifecycle

- ExpenseCreate creates a draft transaction (status='draft', confirmation_required=true).
- Reply includes inline buttons: confirm_txn, cancel_txn, review_txn.
- Confirmation handled by existing callback path (handle_callback_query) — unchanged.
- Cancel handled by cancel_draft.
- Draft scoped to user_id (find_draft_by_id(user_id, txn_id)).

## 9. Idempotency implementation and guarantees

- Every expense-create execution passes `operation_key=Some(idempotency_key)`.
- Key = `session.authenticated_user_id:telegram:chat_id:message_id:fingerprint`.
- Fingerprint = FNV-1a over domain:action:sorted payload (includes amount, currency, date, type).
- Service-level: `claim_idempotency_key` → if existing, return stored transaction ref.
- Complete key after successful creation.
- Duplicate message (same message_id) → MessageLedger returns silent (no reprocessing).
- Verified by T12 idempotent replay test and concurrent test.

## 10. Legacy fallback protections

- ExpenseCreate added to migrated set; no fall-through to `handle_business_transaction`.
- No-session case returns explicit rejection.
- Authorization denial returns before dispatch (no legacy handler invoked).
- Verified by T12 denied test (0 transactions, 0 pending commands).

## 11. Parsing/validation behavior

- Reuses existing `intent::classify` + `build_normalized_command`.
- Amount required (clarification if missing).
- Currency defaults to AFN.
- Date from params or today.
- Description from params.
- No changes to business logic or parsing rules.

## 12. Database transaction behavior

- `finance.create_transaction` inserts transaction row + completes idempotency key.
- Service-level authorization before idempotency claim.
- Failed authorization does not claim or consume a key.
- No schema changes.

## 13. Tests added (7 tests, all passing)

1. t12_expense_create_authorized_creates_draft
2. t12_expense_create_readonly_denied
3. t12_expense_create_idempotent_replay
4. t12_expense_create_audit_verification
5. t12_expense_create_denied_audit_verification
6. t12_expense_create_concurrent_idempotency
7. t12_phase3_baseline_marker

## 14. Commands run and actual results

- cargo fmt --check: PASS
- cargo check --workspace: PASS
- T12 focused: 7 passed, 0 failed
- T10 regression: 9 passed, 0 failed
- All backend tests: 88 passed, 0 failed, 0 ignored
- Workspace tests: all crates pass

## 15. Security review findings

- No authorization bypass identified.
- Trusted identity non-spoofable (session-bound).
- Legacy fallback blocked (fail-closed no-session arm).
- Idempotency enforced at service boundary.
- Audit logging verified (actor, operation, allowed, mode).
- Remaining: pending-command expiry (pre-existing, medium), command_permission permissive default (pre-existing, medium).

## 16. Remaining risks

- Concurrent idempotency tested at message level only; command-level ON CONFLICT not tested concurrently (infrastructure exists).
- Cross-user confirmation not tested end-to-end (source-verified by user_id scoping).
- Payload tampering on callback not tested (source-verified: uses persisted draft).
- Pending-command expiry still unimplemented (pre-existing gap).

## 17. Known limitations

- Confirmation flow still uses legacy callback handler (not yet migrated through CommandEngine).
- IncomeCreate not migrated (remains legacy).
- No changes to confirmation UX.

## 18. Confirmation that out-of-scope mutations were not migrated

- Expense edit/delete: not migrated.
- Income creation: not migrated.
- Payroll/salary/employee/contractor/settlement: not migrated.
- Inventory mutations: not migrated.
- Exchange-rate/account creation/role admin: not migrated.
- Memory store: not migrated.

## 19. Recommended next migration task

T13: Wire confirm/cancel callbacks through CommandEngine with operation keys.
Baseline: this commit. Do not start until independently reviewed.
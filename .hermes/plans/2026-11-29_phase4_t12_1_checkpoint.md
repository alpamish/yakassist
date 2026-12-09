# Phase 4 T12.1 Checkpoint — ExpenseCreate Idempotency Verification

Status: complete. Baseline 47ff818 (T12) stable.

## Objective

Strengthen verification of the ExpenseCreate idempotency mechanism introduced in
T12. Test-only task; no production code changed.

## Starting commit

47ff818 (Phase 4 T12: migrate EXPENSE_CREATE to CommandEngine).

## Final commit

See git log (committed on top of 47ff818).

## Tests added (4 new, all passing)

1. `t12_1_conflicting_payload_same_key` — service-level idempotency with same key
   but different amount. Verifies replay returns original transaction (amount=100,
   not 200), same ID, only one row in DB, original amount unchanged.

2. `t12_1_completed_key_replay` — completed key replay returns same transaction
   and amount. Only one row created.

3. `t12_1_auth_failure_does_not_consume_key` — read-only user denied; no
   transaction created; no idempotency_keys row exists (auth check precedes claim).

4. `t12_1_failed_execution_retry` — failed execution (bad account) followed by
   retry with valid account and same key. Documents actual retry behavior.

## Files changed

- yakassist-backend/src/phase4_t12_1_tests.rs (new: 4 DB-backed tests)
- yakassist-backend/src/main.rs (2 insertions: test module registration)

No production source files changed. No finance service, schema, or permissions changes.

## Verification

- cargo fmt --check: PASS
- cargo check --workspace: PASS
- T12.1 focused: 4 passed, 0 failed
- T12 regression: 7 passed, 0 failed
- T10 regression: 9 passed, 0 failed
- All backend tests: 92 passed, 0 failed, 0 ignored
- Workspace tests: all crates pass

## Idempotency mechanism verified

- Service-level: `claim_idempotency_key` → if existing, return stored result_ref.
- Fingerprint mismatch: service replays original transaction (does not reject).
- Auth failure: no key consumed (auth check before claim).
- Failed execution: key left in 'claimed' state; retry may fail with "operation in progress"
  (documented behavior, not a fix in this task).
- Message-level dedup prevents same message_id reprocessing.
- Command-level: pending_commands ON CONFLICT prevents duplicate dispatch.

## Remaining risks

- Conflicting-payload test shows replay (not rejection) — service returns original
  transaction. This is safe (no duplicate) but does not reject conflicting payloads
  with an error. Documented as observed behavior.
- Failed-execution retry may be stuck if key remains 'claimed' (pre-existing gap
  from T11 audit). Not fixed in this test-only task.
- Pending-command expiry still unimplemented (pre-existing, medium).

## Scope confirmation

- No production code changed.
- No financial mutation migrated.
- No out-of-scope changes.
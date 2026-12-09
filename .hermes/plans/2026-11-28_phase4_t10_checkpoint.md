# Phase 4 T10 Checkpoint — CommandEngine Integration & Security Tests

Status: complete. Baseline commit f5b013f (Phase 4 T2) remains stable.
T10 commit: created on top of f5b013f (see git log).

## Scope

T10 is a testing and audit task only. No financial mutations migrated, no T3 work,
no new AI capabilities, no changes to finance service code. It adds end-to-end
tests exercising `BackendMessageProcessor::handle_inbound_text` and fixes two
latent defects discovered while running them.

## Changed files

- yakassist-backend/src/phase4_t10_tests.rs (new) — 9 DB-backed integration tests.
- yakassist-backend/src/main.rs — register test module.
- yakassist-backend/src/permissions.rs — UUID bind fix in log_authorization.
- yakassist-core/src/authz.rs — same UUID bind fix.
- yakassist-backend/src/intent.rs — ExpenseDelete classification fix.

## Tests (81 backend tests pass)

1. t10_readonly_can_query — read-only user can list inventory / today's expenses.
2. t10_readonly_cannot_mutate — 5 mutating phrases create no inventory/transaction/pending_command rows.
3. t10_authz_failure_no_legacy_fallback — denied expense create creates no transaction and no pending command.
4. t10_trusted_identity_not_spoofable — idempotency key scoped to session identity; payload user_id ignored.
5. t10_session_context_isolation — two chats keep distinct session context.
6. t10_migrated_readonly_uses_command_engine — migrated read-only creates authorization_audit + pending_commands rows.
7. t10_unsupported_uses_legacy_path — unsupported command uses legacy_pipeline and no pending command.
8. t10_unknown_does_not_mutate — gibberish creates no rows.
9. t10_phase3_baseline_marker — compile-time marker.

## Defect 1: authorization audit silently dropped (UUID binding)

- Location: permissions::log_authorization and yakassist_core::authz::log_authorization.
- Root cause: request_id (Option<&str>) bound directly to a UUID column; Postgres rejected even NULL, so .execute failed and every audit insert was dropped.
- Fix: parse to Option<Uuid>, store NULL for non-UUID ids.
- Evidence: t10_migrated_readonly_uses_command_engine asserts authorization_audit count >= 1 and now passes.

## Defect 2: "delete ... expense" misclassified as read-only

- Location: intent::rule_based.
- Root cause: "delete the last expense" contains expense keywords, so it was classified ExpenseList (read-only) and bypassed the delete authorization path, creating a pending command.
- Fix: add a rule returning ExpenseDelete when delete/remove co-occurs with expense/transaction vocabulary.
- Evidence: t10_readonly_cannot_mutate now passes for that phrase.

## Verification

- cargo fmt --check: pass
- cargo check --workspace: pass
- cargo test --workspace: pass (81 backend + finance/permission tests)

## Limitations / remaining risks

- t10_trusted_identity_not_spoofable is unit-level (does not dispatch); engine uses session.authenticated_user_id in route() — verified by code inspection.
- T10 tests require DATABASE_URL; skipped otherwise.
- Mutation migration (T3+) not started; financial mutations still use legacy handlers.
- Audit rows are cleaned up by tests (no production data impact).
- No changes to finance/inventory security code.
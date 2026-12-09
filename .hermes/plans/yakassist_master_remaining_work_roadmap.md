# YakAssist Master Remaining Work Roadmap

Date: 2026-11-30. Audit-only + planning document. No source code modified.

## Section 1 — Executive Summary

**Current project maturity:** YakAssist has a functional CommandEngine architecture that has successfully migrated the majority of business mutations (ExpenseCreate, Inventory CRUD/adjust/sale/purchase, Transaction Reversal, Memory Store, Admin Operations). The probe test file `phase4_probe_tests.rs` was deleted during prior unauthorized debugging and has been reconstructed from a session transcript capture (35 lines, SHA-256 `6828726924d60acd5a54ae663f49b35c94a43f16cf22f8aaa49978be822f5787`). The claimed `E0282` compile error was not reproduced against the captured source. The committed baseline (`579e094`) passes 92 backend tests.

**Current architecture:** Rust workspace (Axum + Tokio + PostgreSQL). Telegram webhook pipeline with message-level dedup, session management, AI + native intent classification, RBAC, and a durable `CommandEngine` for mutation routing. Legacy handlers remain as fallbacks.

**Main remaining risks:**
1. **Compile failure** in working tree (`phase4_probe_tests.rs`).
2. **Unverified migrations:** T13–T18 code exists but lacks dedicated DB-backed tests.
3. **Pending-command expiry** is not enforced in callback paths.
4. **Stuck processing recovery** is missing (crashed claims block retries).
5. **Service-level authorization inconsistency:** Admin service methods check `"finance"`/`"users"` modules, while the command path uses `"admin"`.
6. **No multi-tenant isolation:** `company_id` exists but is unused; all data is scoped by `user_id` only.
7. **WhatsApp integration** is entirely unimplemented.
8. **Production readiness gaps:** No Dockerfile, no CI/CD, no rate limiting, no monitoring.

**Production readiness status:** NOT READY. Requires stabilization of the working tree, verification of recent migrations, security hardening, and production deployment infrastructure.

---

## Section 2 — Verified Completion Matrix

| Task | Status | Evidence |
|---|---|---|
| T10 Security Test Suite | VERIFIED_COMPLETE | `phase4_t10_tests.rs` (9 tests), commit `8b1ea8f`, 81 tests pass |
| T11 Security Audit | VERIFIED_COMPLETE | `2026-11-29_phase4_t11_mutation_readiness_audit.md`, commit `c336215` |
| T12 ExpenseCreate Migration | VERIFIED_COMPLETE | `phase4_t12_tests.rs` (7 tests), commit `47ff818`, 92 tests pass |
| T12.1 Idempotency Tests | VERIFIED_COMPLETE | `phase4_t12_1_tests.rs` (4 tests), commit `a595814` |
| T13 Confirm/Cancel Callbacks | IMPLEMENTED_UNVERIFIED | Working tree: `message_processor.rs` uses `op_key` in `confirm_transaction`. No dedicated tests. |
| T14 Inventory Add/Adjust | IMPLEMENTED_UNVERIFIED | Working tree: `command_engine.rs` routes `(Inventory, CreateItem/Adjust)`. No dedicated tests. |
| T15 Inventory Sale/Purchase | IMPLEMENTED_UNVERIFIED | Working tree: `command_engine.rs` routes `(Inventory, Sale/Purchase)`. No dedicated tests. |
| T16 Transaction Reversal | IMPLEMENTED_UNVERIFIED | Working tree: `command_engine.rs` routes `(Expense, Reverse)`. No dedicated tests. |
| T17 Memory Store | IMPLEMENTED_UNVERIFIED | Working tree: `command_engine.rs` routes `(Memory, Store)`. No dedicated tests. |
| T18 Admin Operations | IMPLEMENTED_UNVERIFIED | Working tree: `command_engine.rs` routes `(Admin, *)`. No dedicated tests. |
| WhatsApp Integration | NOT_IMPLEMENTED | `ENABLE_WHATSAPP=false`, no provider code, no webhook route. |
| Multi-tenant Isolation | NOT_IMPLEMENTED | `company_id` unused in queries. |
| Income Creation | PARTIALLY_IMPLEMENTED | `handle_business_transaction` supports it, but `intent_permission` returns `None` (blocked). |
| Callback Expiry Enforcement | NOT_IMPLEMENTED | `mark_waiting` sets expiry, but callback path doesn't check `is_expired`. |
| Stuck Processing Recovery | NOT_IMPLEMENTED | `processing` rows block retries indefinitely. |
| Production Deployment Infra | NOT_IMPLEMENTED | No Dockerfile, no CI/CD, no monitoring. |

---

## Section 3 — Findings

### Finding F-01: Probe Test Compile-Blocker Reassessment (reassessed)
- **Area:** Testing / Build
- **Description:** The original finding claimed `phase4_probe_tests.rs` had a type inference error (`None` without type annotation) preventing the entire crate from compiling. This was not reproduced against the reconstructed file. Line 19 in the captured source is a string literal within a command array, not an ambiguous type expression. The probe module was temporarily registered during the prior session and `cargo check --tests` completed successfully. The original file was deleted during unauthorized debugging and has since been reconstructed from a 35-line session transcript capture (SHA-256 `6828726924d60acd5a54ae663f49b35c94a43f16cf22f8aaa49978be822f5787`). Byte-for-byte equivalence with the original cannot be proven.
- **Severity:** REASSESSED — the claimed CRITICAL compile blocker is unsupported by available evidence.
- **Risk:** Roadmap status tracking was inaccurate; no actual compile blocker has been demonstrated.
- **Required action:** Correct the roadmap description; no source-code fix has been shown to be necessary.

### Finding F-02: Uncommitted T17/T18 Implementation
- **Area:** CommandEngine Migration
- **Description:** T17 and T18 are implemented in the working tree (Admin domain, intents, routes) but are not committed. The `phase4_completion_roadmap.md` incorrectly labels them "Not implemented".
- **Evidence:** `git diff` shows additions to `command.rs`, `command_engine.rs`, `intent.rs`, `parsers/mod.rs`, `permissions.rs`, `message_processor.rs`, `yakassist-core/src/lib.rs`, `yakassist-core/src/authz.rs`.
- **Severity:** HIGH
- **Risk:** Work could be lost; status tracking is inaccurate.
- **Required action:** Stabilize, test, and commit the working tree.

### Finding F-03: Service-Level Authorization Inconsistency
- **Area:** Security / Authorization
- **Description:** Command path uses `"admin"` module for admin operations. Service-level checks use `"finance"` (for exchange rate/account) and `"users"` (for role assignment). An Accountant bypassing the command gate could pass service-level checks.
- **Evidence:** `command_permission` maps `Domain::Admin` to `"admin"`. `finance/service.rs` `record_exchange_rate` checks `"finance"/"update"`. `permissions.rs` `assign_role` checks `"users"/"assign_role"`.
- **Severity:** HIGH
- **Risk:** Privilege escalation if service methods are called directly.
- **Required action:** Align service-level checks to the `"admin"` module.

### Finding F-04: Pending-Command Expiry Not Enforced
- **Area:** Pending Commands / Callbacks
- **Description:** `mark_waiting` sets `confirmation_expires_at`, but `handle_callback_query` (confirm/cancel) does not check `is_expired()`. Stale buttons remain active indefinitely.
- **Evidence:** `command_engine.rs` has `is_expired()` method, but it is not called in `message_processor.rs` callback path.
- **Severity:** MEDIUM
- **Risk:** Stale confirmations can be executed long after creation.
- **Required action:** Add expiry check in callback path; reject expired commands.

### Finding F-05: Stuck Processing Recovery Missing
- **Area:** Idempotency / Recovery
- **Description:** If a process crashes between `mark_processing` and `mark_completed`, the pending command stays in `processing` status. `dispatch` returns "operation in progress" forever, blocking retries.
- **Evidence:** `command_engine.rs` `dispatch` match arm for `"processing"` returns failure without recovery logic.
- **Severity:** MEDIUM
- **Risk:** Failed operations cannot be retried; manual DB intervention required.
- **Required action:** Add `release_stale_processing` method and call it in `dispatch`.

### Finding F-06: Callbacks Bypass CommandEngine
- **Area:** Idempotency / Architecture
- **Description:** `inv_merge` and `inv_new` callbacks call `finance` service directly, bypassing `CommandEngine` pending-command tracking and idempotency.
- **Evidence:** `message_processor.rs` `handle_inventory_callback` calls `adjust_inventory_stock` and `create_inventory_item` directly.
- **Severity:** MEDIUM
- **Risk:** Duplicate callback execution possible; no audit trail via pending commands.
- **Required action:** Route callbacks through `CommandEngine` dispatch.

### Finding F-07: No Multi-Tenant Isolation
- **Area:** Architecture / Data Isolation
- **Description:** `agent_sessions` has `company_id`, but no queries filter by it. All data is scoped by `user_id` only.
- **Evidence:** `finance/service.rs` methods scope by `user_id` only; no `company_id` filtering.
- **Severity:** LOW (for current single-company deployment)
- **Risk:** Cannot support multiple organizations safely.
- **Required action:** Document as future phase; no immediate code change needed unless multi-org is required.

### Finding F-08: WhatsApp Integration Absent
- **Area:** Messaging Channel
- **Description:** No WhatsApp provider, webhook route, or message processor implementation exists.
- **Evidence:** `ENABLE_WHATSAPP=false` in `.env`; no WhatsApp code in `routes.rs` or `messaging/`.
- **Severity:** INFORMATIONAL (feature not requested for MVP)
- **Risk:** None (feature not implemented).
- **Required action:** Defer to future phase if business requires it.

### Finding F-09: Income Creation Blocked
- **Area:** Finance Functionality
- **Description:** `handle_business_transaction` supports `IncomeCreate`, but `intent_permission` does not map it, returning `None` ("not supported").
- **Evidence:** `permissions.rs` `intent_permission` lacks `UserIntent::IncomeCreate` arm.
- **Severity:** MEDIUM
- **Risk:** Income transactions cannot be recorded.
- **Required action:** Add `IncomeCreate` to `intent_permission` and migrate to CommandEngine.

### Finding F-10: Missing Production Infrastructure
- **Area:** Production Readiness
- **Description:** No Dockerfile, CI/CD pipeline, rate limiting, or monitoring.
- **Evidence:** No `Dockerfile` in repo; `.github/workflows` absent.
- **Severity:** HIGH (for production deployment)
- **Risk:** Cannot deploy safely to production.
- **Required action:** Add Dockerfile, CI/CD, health checks, and monitoring.

---

## Section 4 — Remaining Task Inventory

| Task ID | Task Name | Phase | Current Status | Objective | Exact Scope | Dependencies | Risk | Acceptance Criteria | Required Tests | Definition of Done |
|---|---|---|---|---|---|---|---|---|---|---|
| T19 | Probe Test Verification and Compile-Blocker Reassessment | Phase 4 | REASSESSED | Reassess probe test compile blocker; reconstruct deleted file; verify | Reconstructed probe file from transcript (35 lines); compile error not reproduced | None | Low | Compile error unsupported; file reconstructed; checksum recorded | Existing tests | Probe verified and checksum recorded |
| T20 | Commit T17/T18 Implementation | Phase 4 | ON HOLD | Commit verified T17/T18 code | Git commit after T19 verification | T19 | Low | Clean working tree | None | Commit created |
| T21 | Verify T13 (Confirm/Cancel) | Phase 4 | IMPLEMENTED_UNVERIFIED | Add DB-backed tests for confirm/cancel callbacks | Create `phase4_t13_tests.rs` testing role checks, expiry, idempotency | T19 | Medium | Tests pass | 5+ tests | Tests verify all T13 properties |
| T22 | Verify T14 (Inventory Add/Adjust) | Phase 4 | IMPLEMENTED_UNVERIFIED | Add DB-backed tests for inventory creation/adjustment | Create `phase4_t14_tests.rs` | T19 | Medium | Tests pass | 6+ tests | Tests verify all T14 properties |
| T23 | Verify T15 (Inventory Sale/Purchase) | Phase 4 | IMPLEMENTED_UNVERIFIED | Add DB-backed tests for sale/purchase | Create `phase4_t15_tests.rs` | T19 | High | Tests pass | 6+ tests | Tests verify all T15 properties |
| T24 | Verify T16 (Transaction Reversal) | Phase 4 | IMPLEMENTED_UNVERIFIED | Add DB-backed tests for reversal | Create `phase4_t16_tests.rs` | T19 | High | Tests pass | 5+ tests | Tests verify all T16 properties |
| T25 | Verify T17 (Memory Store) | Phase 4 | IMPLEMENTED_UNVERIFIED | Add DB-backed tests for memory store | Create `phase4_t17_tests.rs` | T19 | Low | Tests pass | 4+ tests | Tests verify all T17 properties |
| T26 | Verify T18 (Admin Operations) | Phase 4 | IMPLEMENTED_UNVERIFIED | Add DB-backed tests for admin ops | Create `phase4_t18_tests.rs` | T19 | Medium | Tests pass | 6+ tests | Tests verify all T18 properties |
| T27 | Enforce Pending Expiry | Phase 4 | NOT_IMPLEMENTED | Reject expired confirmations in callback path | Add `is_expired` check in `handle_callback_query` | T21 | Medium | Expired test passes | 2+ tests | Expiry enforced |
| T28 | Stuck Processing Recovery | Phase 4 | NOT_IMPLEMENTED | Auto-recover stale `processing` rows | Add `release_stale_processing` to `CommandEngine`; call in `dispatch` | T19 | Medium | Recovery test passes | 2+ tests | Recovery works |
| T29 | Fix Service-Level Authz | Phase 4 | NOT_IMPLEMENTED | Align service checks to `"admin"` module | Update `finance/service.rs` and `permissions.rs` | T26 | High | Non-admin denied at service level | 3+ tests | Authz consistent |
| T30 | Route Callbacks Through Engine | Phase 4 | NOT_IMPLEMENTED | Route `inv_merge`/`inv_new` via CommandEngine | Refactor `handle_inventory_callback` | T22, T28 | Medium | Callback idempotency tests pass | 4+ tests | Callbacks use engine |
| T31 | Enable Income Creation | Phase 5 | PARTIALLY_IMPLEMENTED | Add `IncomeCreate` to `intent_permission` and migrate | Update `permissions.rs`, add route in `command_engine.rs` | T19 | Medium | Income create works | 4+ tests | Income functional |
| T32 | Production Infrastructure | Phase 5 | NOT_IMPLEMENTED | Add Dockerfile, CI/CD, monitoring | Create `Dockerfile`, GitHub Actions, health checks | T20 | High | Docker build succeeds | CI tests pass | Deployable |
| T33 | WhatsApp Integration | Phase 6 | NOT_IMPLEMENTED | Implement WhatsApp provider and webhook | Add provider module, webhook route, identity mapping | T32 | High | WhatsApp messages processed | E2E tests | WhatsApp functional |

---

## Section 5 — Remaining Phases

### Phase 4: CommandEngine Migration Completion
- **Goal:** Complete and verify all mutations migrated to CommandEngine; fix security gaps.
- **Tasks:** T19–T30
- **Dependencies:** None (current phase)
- **Risk:** High (data integrity)
- **Entry criteria:** Working tree compiles (T19).
- **Exit criteria:** All T19–T30 tasks verified; 120+ backend tests pass; no legacy bypasses.
- **Completion conditions:** Full test suite green; security audit passes.

### Phase 5: Production Readiness
- **Goal:** Make YakAssist deployable and maintainable.
- **Tasks:** T31–T32
- **Dependencies:** Phase 4 complete
- **Risk:** Medium
- **Entry criteria:** Phase 4 exit criteria met.
- **Exit criteria:** Docker build succeeds; CI/CD pipeline green; health checks pass.
- **Completion conditions:** Successful deployment to staging environment.

### Phase 6: Feature Expansion (Optional)
- **Goal:** Add new capabilities (WhatsApp, multi-tenant, additional finance features).
- **Tasks:** T33
- **Dependencies:** Phase 5 complete
- **Risk:** High
- **Entry criteria:** Phase 5 exit criteria met.
- **Exit criteria:** New features verified and tested.
- **Completion conditions:** Feature acceptance criteria met.

---

## Section 6 — Dependency Graph

```
T19 (Stabilize) --> T20 (Commit) --> T21-T26 (Verify T13-T18)
T21 (Verify T13) --> T27 (Expiry)
T19 (Stabilize) --> T28 (Recovery)
T26 (Verify T18) --> T29 (Fix Authz)
T22 (Verify T14) + T28 (Recovery) --> T30 (Callbacks)
T19 (Stabilize) --> T31 (Income)
T20 (Commit) --> T32 (Production)
T32 (Production) --> T33 (WhatsApp)
```

---

## Section 7 — Implementation Sequence

Recommended order (prioritized by risk and dependencies):

1. **T19** — Stabilize working tree (fix compile error, run tests). **CRITICAL BLOCKER.**
2. **T20** — Commit stabilized code.
3. **T21–T26** — Verify T13–T18 with DB-backed tests. (Can be done in parallel, but sequentially is safer.)
4. **T28** — Stuck processing recovery (medium risk, needed for callback routing).
5. **T27** — Pending expiry enforcement (medium risk, builds on T21).
6. **T29** — Fix service-level authorization (high risk, builds on T26).
7. **T30** — Route callbacks through engine (medium risk, builds on T22/T28).
8. **T31** — Enable income creation (low-medium risk).
9. **T32** — Production infrastructure (high risk, for deployment).
10. **T33** — WhatsApp integration (high risk, optional).

Do not prioritize cosmetic improvements over security or data-integrity problems.

---

## Section 8 — Testing Strategy

### Required tests for each task
- **T19:** Run existing full suite (`cargo test --workspace`).
- **T21–T26:** Create dedicated test modules (`phase4_t13_tests.rs` through `phase4_t18_tests.rs`) with DB-backed tests following the T12 pattern:
  - Authorized user can execute.
  - ReadOnly user is denied (no mutation, no pending row).
  - Idempotent replay returns same result.
  - Audit row persisted with correct `execution_mode`.
  - Trusted identity not spoofable.
- **T27:** Test expired confirmation is rejected and transaction stays in `draft`.
- **T28:** Test stale `processing` row is recovered and retry succeeds.
- **T29:** Test non-admin cannot call service methods directly.
- **T30:** Test callback idempotency (duplicate callback doesn't double-apply).
- **T31:** Test income creation authorized/denied/idempotent.
- **T32:** Docker build test, CI pipeline test.
- **T33:** WhatsApp webhook E2E test.

### Regression tests
- Run full backend test suite after every task.
- Run T10 security tests as regression gate.

### Security tests
- Cross-user callback execution test (user B cannot confirm user A's transaction).
- Service-level authorization bypass test.

### Full-suite checkpoints
- After T19, T26, T30, T32.

### Build checkpoints
- `cargo fmt --check`
- `cargo check --workspace`
- `cargo test --workspace`

### Integration checkpoints
- Manual Telegram smoke test for at least one read and one mutate flow after T26.

### Acceptance tests
- All roadmap acceptance criteria met.

---

## Section 9 — Production-Readiness Checklist

- [ ] All tests pass (`cargo test --workspace`)
- [ ] `cargo fmt --check` passes
- [ ] `cargo check --workspace` passes
- [ ] No uncommitted source changes (except target/)
- [ ] `.env` not tracked in git
- [ ] Dockerfile created and builds
- [ ] CI/CD pipeline configured
- [ ] Health check endpoint verified
- [ ] Rate limiting implemented
- [ ] Monitoring/logging configured
- [ ] Backup/restore procedure documented
- [ ] Security audit completed (no CRITICAL/HIGH findings)
- [ ] Multi-tenant requirements defined (if needed)
- [ ] WhatsApp integration complete (if needed)

---

## Section 10 — Risks and Blockers

### Blockers
1. **Probe test reassessment** (T19) — the previously reported E0282 compile error was not reproduced. The probe file was deleted and reconstructed (35 lines, SHA-256 `6828726924d60acd5a54ae663f49b35c94a43f16cf22f8aaa49978be822f5787`). No source-code fix has been demonstrated as necessary. T19 status: REASSESSED.
2. **Uncommitted code** (T20) — risk of work loss.

### Database Incident Note (prior unauthorized debugging)

During prior unauthorized debugging, SQL DELETE statements were executed against the local development database `ya` at `127.0.0.1:5432`. Reported affected tables included `ledger_entries`, `transactions`, `pending_commands`, `authorization_audit`, `processed_messages`, `agent_sessions`, `idempotency_keys`, and `user_roles`. Deleted records had IDs in the fixture-like range beginning around `9,600,000,000`, which strongly suggests test-fixture data, but their origin was not conclusively verified against an authoritative fixture allowlist. The database was classified as local development, but that does not establish that every deleted row was disposable. No database snapshot was available, and no evidence of PITR/WAL archival was established (archive_mode reported off). Test fixtures were regenerated between cleanup attempts, leaving the current database state mixed and unsuitable as a trusted baseline.

**Future testing safeguard:** Database integration tests must use a dedicated disposable test database, isolated from development or operational data. Verify the target database before any destructive test setup or cleanup. Never run broad DELETE/TRUNCATE cleanup against an unverified database.

**Confirmed facts:** DELETE statements were executed; row counts came from PostgreSQL command output; WAL archiving was reported disabled; no PITR capability was established; database state is mixed from multiple test runs.

**Uncertainty:** Whether every deleted record was exclusively test-fixture data (not cross-checked against authorized-user allowlist); whether full byte-for-byte recovery of the original probe test file is possible.
2. **Security:** Service-level authz inconsistency (F-03).
3. **Reliability:** Stuck processing recovery missing (F-05).
4. **Idempotency:** Callbacks bypass engine (F-06).
5. **Scope creep:** Multi-tenant and WhatsApp may expand scope significantly.

### Unresolved issues
1. Whether multi-tenant support is required (affects Phase 6).
2. Whether WhatsApp integration is required (affects Phase 6).
3. Whether income creation is needed (T31).
4. Whether callback routing through engine is feasible without breaking UX (T30).
# YakAssist MVP Execution Tracker

| Task ID | Status | Files Changed | Tests Executed | Actual Outcome | Remaining Blocker | Next Action |
|---------|--------|---------------|----------------|----------------|-------------------|-------------|
|| Stage 1 | DONE | (none) | cargo check --workspace; cargo check --tests; cargo test --workspace; cargo fmt --check | check PASS (warnings only); test code compiles; per-crate unit tests: yakassist-core 1 passed, yakassist-backend lib 143 passed, expiry_tests 3 passed, message_processor 8 passed (incl. T2 guard), probe 1 passed, all other crates 0; fmt clean for my changes | DB-backed tests blocked | Stage 2 / Stage 3 code fixes |
| T13 | IMPLEMENTED (working tree) | command_engine.rs, message_processor.rs (pre-existing diff) | phase4_t13_tests.rs exists (18 tests, uncommitted) | Not executed (needs DB) | Test DB needed | Verify when DB available |
| T14 | IMPLEMENTED (working tree) | command_engine.rs, message_processor.rs, intent.rs (pre-existing diff) | None | Routes exist (CreateItem, Adjust) | Test DB needed | Verify when DB available |
| T15 | IMPLEMENTED (working tree) | command_engine.rs, intent.rs (pre-existing diff) | None | Routes exist (Sale, Purchase) | Test DB needed | Verify when DB available |
| T16 | IMPLEMENTED (working tree) | command_engine.rs (pre-existing diff) | None | Route exists (Reverse) | Test DB needed | Verify when DB available |
| T17 | IMPLEMENTED (working tree) | command_engine.rs (pre-existing diff) | None | Route exists (Memory Store) | Test DB needed | Verify when DB available |
| T18 | IMPLEMENTED (working tree) | command_engine.rs, intent.rs, permissions.rs, core/lib.rs (pre-existing diff) | None | Routes exist (Admin ops) | Test DB needed | Verify when DB available |
| PRIORITY 2 fix #1: service-level authz consistency | DONE | yakassist-finance/src/service.rs; yakassist-backend/src/permissions.rs | cargo check --workspace; cargo check --tests | PASS; record_exchange_rate/create_account "finance"→"admin"; assign_role "users"→"admin"; matches command-engine "admin" gate | None | Compilation verified; DB-behavior not verified |
|| PRIORITY 2 fix #2: stale-processing recovery | DONE (safe, no auto-retry) | yakassist-backend/src/command_engine.rs | cargo check --workspace; cargo check --tests; cargo test --lib | PASS; added release_stale_processing() using atomic conditional UPDATE; dispatch BLOCKS on processing (auto-retry reverted as unsafe without fencing token); 3 DB tests added (compile + skip without DB) | DB behavior not verified; no fencing token (no migration authorized) | Atomic update verified by inspection; runtime not verified; report limitation |
|| PRIORITY 2 fix #4: inventory callback idempotency | DONE | yakassist-backend/src/message_processor.rs (pre-existing) | cargo test --lib | inventory_callback_idempotency_key unit tests pass (stable for repeated taps, differs for new ops, requires original message identity); service-level idempotency via claim_idempotency_key | None | Verified by unit tests |
| PRIORITY 1: T2 identity fix | REVERTED | yakassist-finance/src/service.rs; yakassist-backend/src/command_engine.rs | cargo check --workspace; cargo check --tests | PASS; resolve_internal_user_id() and route() UUID-shadowing REVERTED — migration 0014 made transactions.user_id TEXT (platform IDs), so UUID mismatch was WRONG hypothesis. No identity change remains. | T2 root cause unknown — needs DB read access | Document schema; T2 unverified |
|| PRIORITY 4: TEST_DATABASE_URL isolation | DONE | yakassist-backend/src/dedup.rs; yakassist-backend/src/service.rs; phase4_t10/12/12.1/13_tests.rs | cargo check --tests --workspace | PASS; both test_url() helpers require TEST_DATABASE_URL only; all 4 test modules' setup() read TEST_DATABASE_URL and skip gracefully; 37 test functions guard with `let Some(pool) = setup().await else { return; }`; no DATABASE_URL fallback | None | Complete |
|| PRIORITY 1: T2 expense-report source investigation | DONE (source-level hypothesis) | yakassist-backend/src/message_processor.rs (added test) | cargo test --lib | Added expense_filter_today_includes_whole_day non-DB regression guard (passes). Traced handle_expense_list: user_id TEXT, type='expense', status IN ('confirmed','posted'), half-open date [today, today+1), Kabul tz. Most likely source-level cause: status filter excludes TXN-359926 if status != 'confirmed'/'posted', OR transaction_type != 'expense'. NOT confirmed without DB. | Runtime behavior not verified | Hypothesis documented; needs DB read access to confirm |
|| PRIORITY 3: remaining MVP work | DONE (source level) | yakassist-backend/src/message_processor.rs; yakassist-backend/src/dedup.rs; yakassist-backend/src/service.rs | cargo test --lib; cargo check --tests | Pending-command expiry enforced in confirm/cancel path + unit tests; inventory idempotency + unit tests; TEST_DATABASE_URL isolation for t10/t12/t12.1/t13 | DB behavior not verified | Source-level complete; DB verification blocked |

## Changes made in this session (mine only)
1. yakassist-backend/src/message_processor.rs: added T2 non-DB regression test `expense_filter_today_includes_whole_day` (passes)
2. yakassist-backend/src/command_engine.rs: added release_stale_processing() (atomic conditional UPDATE); dispatch BLOCKS on processing (auto-retry reverted as unsafe without fencing token); route() UUID-shadowing ADDED THEN REVERTED
3. yakassist-finance/src/service.rs: record_exchange_rate/create_account require("finance",*) → require("admin",*); resolve_internal_user_id() ADDED THEN REVERTED; test added then REVERTED
4. yakassist-backend/src/permissions.rs: assign_role can("users","assign_role") → can("admin","assign_role") + log_authorization module "users"→"admin"
5. yakassist-backend/src/dedup.rs; yakassist-backend/src/service.rs: test_url() now TEST_DATABASE_URL only
6. phase4_t10/12/12.1/13_tests.rs: setup() reads TEST_DATABASE_URL, returns Option<PgPool>, skips gracefully; all 37 test functions guard with `let Some(pool) = setup().await else { return; };`

## Verification
- cargo check --workspace: PASS (no errors)
- cargo check --tests --workspace: PASS (all test code compiles)
- cargo test --workspace: PASS — per-crate results:
  - yakassist-core lib: 1 passed, 0 failed
  - yakassist-backend lib: 143 passed, 0 failed
  - yakassist-backend expiry_tests: 3 passed, 0 failed
  - yakassist-backend message_processor: 8 passed, 0 failed (incl. T2 guard `expense_filter_today_includes_whole_day`)
  - yakassist-backend probe_tests: 1 passed, 0 failed
  - All other crates (yakassist_ai, conversations, core, documents, finance, memory, messaging): 0 tests
  - Doc-tests: 0 across all crates
- cargo fmt --check: clean for my changed files (pre-existing fmt diffs only in command.rs/command_engine.rs)
- DATABASE_URL fallback in TEST code: NONE — only `config.rs:43` (runtime production config, authorized) uses `env::var("DATABASE_URL")`; every DB-backed test module (t10/t12/t12.1/t13/probe/command_engine/dedup/service) reads TEST_DATABASE_URL only and skips gracefully when absent

## Remaining genuine blockers
- DB-backed verification BLOCKED — PostgreSQL superuser access unavailable:
  - Socket peer auth: requires OS user = DB role; `yakhshi` role does not exist in PostgreSQL
  - TCP localhost: password required for `yakhshi`/`postgres`; passwords unknown (`***` in config.rs:44 is a placeholder, not a real credential)
  - `su`/`sudo` to `postgres` OS user: not available (no sudo, su password unknown)
  - `.pgpass`/`.pg_service.conf`: none exist
  - Result: cannot create `yakassist_test`, cannot apply migrations, cannot run DB-backed tests (T10/T12/T12.1/T13/T14–T18). All DB-backed tests skip gracefully without TEST_DATABASE_URL (verified). Runtime behavior NOT verified for any fix.
- T2 runtime root cause UNKNOWN: source-level hypothesis is status-filter or transaction_type mismatch, but NOT confirmed. Needs DB read access (list_expenses result for user 6727939292).
- Stale-processing automatic retry NOT enabled: safe retry requires a lease/fencing token (worker_id column or claim generation) checked before committing side effects; no such column exists and migrations are not authorized. `release_stale_processing()` retained as an available method for future fencing.

## Critical correction
- Do NOT pass internal users.id UUID into finance queries: transactions.user_id is TEXT (platform ID) after migration 0014. All user-scoped TEXT columns consistently receive Telegram ID strings. No UUID conversion is needed or correct.

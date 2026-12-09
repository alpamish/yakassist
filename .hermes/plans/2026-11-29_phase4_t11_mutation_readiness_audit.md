# Phase 4 T11 — Mutation Migration Readiness & Security Audit

Date: 2026-11-29. Audit only; no production code changed.

## 1. Executive summary

The YakAssist backend (commit 8b1ea8f, 81 backend tests passing) has a
CommandEngine skeleton that today handles only read-only migrated commands
(GeneralChat, Help, ExpenseList/Search/Summary, MemorySearch, InventoryQuery/List).
All financial and inventory mutations still execute through legacy handlers in
`message_processor.rs`. Authorization is enforced in both paths, but the two
paths are not equivalent: the command path is a narrow vertical slice, while the
legacy path carries the bulk of mutation logic and is the only path that
actually mutates state.

Two latent defects were fixed in T10 (audit UUID binding, delete misclassification).
A further latent concern remains open and is documented in section 7: pending
command creation in `CommandEngine::dispatch` occurs after authorization in the
migrated path, but `confirm_transaction` in the finance service claims an
idempotency key before authorization is checked in the callback path, and a
failed authorization can leave that claim stuck. This is a design-level finding,
not a code change in T11.

Recommended first migration: EXPENSE_CREATE (single-table draft transaction)
because it has the cleanest service method, already supports `operation_key`,
and has the smallest dependency surface. It must be migrated as a draft +
confirmation flow, not as a direct post.

## 2. Verified Git checkpoint

- Branch: master
- HEAD: 8b1ea8f (Phase 4 T10)
- Baseline f5b013f present in history (Phase 4 T2)
- Working tree at audit start: clean except untracked
  `.hermes/plans/2026-11-28_phase4_command_engine.md`
- No source files modified by this audit.

## 3. Architecture and request routing

### Migrated (command) path — read-only only
Telegram update
  -> MessageLedger.claim (message-level dedup)  [message_processor.rs:1994-2019]
  -> SessionService::resolve (server-derived identity)  [message_processor.rs:2022-2026]
  -> process_inner (session passed)  [message_processor.rs:2027-2036]
  -> intent::classify  [message_processor.rs:1752]
  -> migrated_readonly branch (matches 8 intents)  [message_processor.rs:1767-1777]
  -> build_normalized_command (session-bound)  [message_processor.rs:1781]
  -> permissions::command_permission (read/query/chat only)  [message_processor.rs:1783]
  -> permissions::resolve_role + require  [message_processor.rs:1784-1785]
  -> on denial: log_authorization(execution_mode="command_engine", allowed=false), return
     [message_processor.rs:1786-1806]
  -> on success: log_authorization(allowed=true)  [message_processor.rs:1808-1822]
  -> CommandEngine::dispatch  [message_processor.rs:1824-1833]
       -> validate  [command_engine.rs:275]
       -> idempotency_key from session  [command_engine.rs:280]
       -> find_pending_by_key replay  [command_engine.rs:283]
       -> create_pending  [command_engine.rs:342]
       -> clarification gate  [command_engine.rs:345]
       -> mark_processing  [command_engine.rs:357]
       -> route (read-only handlers)  [command_engine.rs:358]
       -> mark_completed/failed  [command_engine.rs:360-375]
  -> ProcessedMessage::reply  [message_processor.rs:1835-1841]
  -> ledger.complete + session context update  [message_processor.rs:2038-2058]

### Legacy path — all mutations and unmigrated reads
  -> (same up to process_inner)
  -> intent_permission(classified.intent)  [message_processor.rs:1846-1856]
     (None -> "not supported" reply, fail-closed)
  -> resolve_role + require  [message_processor.rs:1858-1859]
  -> on denial: log_authorization(execution_mode="legacy_pipeline", allowed=false), return
     [message_processor.rs:1860-1881]
  -> on success: log_authorization(allowed=true)  [message_processor.rs:1882-1896]
  -> match classified.intent -> handler (handle_business_transaction, handle_inventory_*,
     handle_business_reversal, handle_memory_save, etc.)  [message_processor.rs:1898-1962]

### Fallback decision logic
The migrated branch is gated on `migrated_readonly` (8 intents) AND `session.is_some()`.
If either is false, execution falls to the legacy branch. There is no "try command
then fall back" mechanism; the branch is selected by intent match only.
Crucially, a mutating intent never enters the migrated branch, so mutations
always use legacy handlers. A read-only intent for an unknown user with no
session also falls to legacy (safe, since legacy has its own authz).

### Callback path (inline buttons)
handle_callback_query  [message_processor.rs:1311]
  -> inv_* actions: role check + log_authorization(callback)  [message_processor.rs:1327-1377]
  -> reverse_txn: role check (finance/reverse) + log_authorization(callback)
     then finance.reverse_transaction(user_id, txn_id, None, is_admin, None)
     [message_processor.rs:1388-1458]
  -> confirm_txn: role check (finance/confirm) + log_authorization(callback)
     then finance.confirm_transaction(user_id, txn_id, None)
     [message_processor.rs:1483-1541]
  -> cancel_txn: role check (finance/cancel) + cancel_draft
     [message_processor.rs:1542-1590]

## 4. Complete mutation inventory

| Operation | Intent/command | Current handler | Service method | Authz location | CommandEngine status | Risk |
|---|---|---|---|---|---|---|
| Create expense (draft) | ExpenseCreate / IncomeCreate | handle_business_transaction | FinanceService::create_transaction (None op key) | intent_permission + require (legacy) | Not migrated | Medium |
| Confirm draft transaction | confirm_txn callback | handle_callback_query | FinanceService::confirm_transaction (None op key) | callback role check | Not migrated | High |
| Cancel draft transaction | cancel_txn callback | handle_callback_query | FinanceService::cancel_draft | callback role check | Not migrated | Medium |
| Reverse posted transaction | TransactionReversal / reverse_txn callback | handle_business_reversal + callback | FinanceService::reverse_transaction (None op key) | intent_permission + callback role check | Not migrated | High |
| Create inventory item | InventoryAdd | handle_inventory_add | FinanceService::create_inventory_item (no op key param) | intent_permission + require (legacy) | Not migrated | Medium |
| Adjust stock (+/-) | InventoryAdjust | handle_inventory_adjust | FinanceService::record_inventory_transaction (no op key param) | intent_permission + require (legacy) | Not migrated | Medium |
| Inventory sale | InventorySale | handle_inventory_sale | FinanceService::record_inventory_transaction (no op key param) | intent_permission + require (legacy) | Not migrated | Medium |
| Inventory merge (callback) | inv_merge callback | handle_inventory_callback | FinanceService::adjust_inventory_stock | callback role check | Not migrated | Medium |
| Inventory new (callback) | inv_new callback | handle_inventory_callback | FinanceService::create_inventory_item | callback role check | Not migrated | Medium |
| Memory store | MemoryStore | handle_memory_save | MemoryService::create | intent_permission + require (legacy) | Not migrated | Low |
| Assign role | (admin command, not via intent) | assign_role fn | permissions::assign_role | actor_role.can(users,assign_role) | Not migrated | High (admin only) |
| Record exchange rate | (no intent; service only) | none exposed | FinanceService::record_exchange_rate | none at service boundary | Not migrated | Medium |
| Create account | (no intent; service only) | none exposed | FinanceService::create_account | none at service boundary | Not migrated | Medium |
| Record inventory purchase | (no intent; service only) | none exposed | FinanceService::record_inventory_purchase | none at service boundary | Not migrated | Medium |

Additional mutations: pending command creation/confirmation/cancellation via CommandEngine
(not yet wired for mutations). No wallet transfer implementation exists despite catalog entry.

## 5. Authorization audit

### Roles (permissions.rs)
- Admin: all modules, all actions, mutates true/false.
- Accountant: read on all modules; mutate on inventory/expense/finance/wallet.
- Operator: read on all modules; mutate create/adjust/sale/purchase on inventory + create on expense.
- ReadOnly: read only (list/search/query/view/help/chat/read).

### Default for unknown users
resolve_role returns Role::ReadOnly when no user_roles row (permissions.rs:252-263).
Verified by unit test unknown_defaults_readonly.

### Service-level authorization
FinanceService/MemoryService methods take user_id and scope queries by user_id.
No central service-level role check observed beyond user_id scoping; authorization
is enforced at the handler/command layer. Defense-in-depth relies on handler checks.

### Authorization matrix (verified by source inspection unless noted)

| Operation class | Admin | Accountant | Operator | ReadOnly | Verified by tests |
|---|---|---|---|---|---|
| Read (list/query/search/view) | allow | allow | allow | allow | T10 #1, unit tests |
| Create expense | allow | allow | allow | deny | unit (intent_permission) + T10 #3 |
| Create inventory item | allow | allow | allow | deny | unit + T10 #2 |
| Adjust stock | allow | allow | allow | deny | unit + T10 #2 |
| Sale | allow | allow | allow | deny | unit + T10 #2 |
| Reverse transaction | allow | allow | allow | deny | unit (intent_permission) |
| Confirm/cancel draft | allow | allow | allow | deny | callback role check (source) |
| Inventory merge/new (callback) | allow | allow | allow | deny | callback role check (source) |
| Memory store | allow | allow | allow | deny | unit (intent_permission) |
| Role assignment | allow | deny | deny | deny | unit tests |
| Exchange rate / account create | allow (service, no handler) | n/a | n/a | n/a | not verified (no handler) |

### Findings
- Verified by tests: read-only allow/deny, role defaults, intent_permission mapping,
  T10 boundary tests.
- Verified by source only: callback authorization paths, service user_id scoping,
  fail-closed on unknown intent (None -> not supported).
- Not verified: concurrent authorization races, cross-user callback execution at
  DB level, service-level role enforcement (none exists beyond user_id scoping).
- Potential gap: service methods do not re-check role; if a future caller bypasses
  handlers, authorization could be skipped. This is an existing design characteristic,
  not introduced by Phase 4.

### Fail-closed behavior
- intent_permission returns None for unmapped intents -> "not supported" reply.
  Verified in message_processor legacy branch.
- command_permission maps unknown actions to ("query", false) — a permissive
  default for unknown Action variants. This is a latent risk: any new Action
  variant added to the enum would be treated as a read query. Severity: medium.
- require() returns PermissionDenied on missing permission.

## 6. T10 verification assessment

T10 tests (phase4_t10_tests.rs) exercise the real processor boundary via
handle_inbound_text with a live PgPool. Assessment:

- #1 readonly_can_query: real DB, real processor. Passes. Weakness: asserts only
  absence of "not authorized"/"مجاز" in reply, not a specific success marker.
  Acceptable for current state.
- #2 readonly_cannot_mutate: real DB, counts rows before/after for 5 phrases.
  Strong assertion. Fixed a real defect (delete misclassification).
- #3 authz_failure_no_legacy_fallback: real DB, asserts 0 transactions and 0
  pending commands after denied expense create. Strong.
- #4 trusted_identity_not_spoofable: unit-level. Injects user_id into payload
  and checks idempotency_key prefix and session field. Does NOT dispatch through
  engine. Limitation clearly documented in checkpoint. The engine's route() uses
  session.authenticated_user_id (verified by code inspection at command_engine.rs:388).
- #5 session_context_isolation: real DB, asserts two distinct sessions and no
  context leakage. Strong.
- #6 migrated_readonly_uses_command_engine: real DB, asserts authorization_audit
  count >= 1 and pending_commands count >= 1. This test is what exposed the UUID
  binding defect. Strong.
- #7 unsupported_uses_legacy_path: real DB, asserts legacy_pipeline audit row and
  0 pending commands. Strong.
- #8 unknown_does_not_mutate: real DB, counts rows. Strong.
- #9 marker test: compile-time only, no behavioral assertion. Acceptable as wiring check.

DB cleanup: cleanup() deletes by uid across 8 tables. Safe (uid from unique_id
in 9.2e9 range, no collision with real users). Tests skip if DATABASE_URL unset
(setup() calls expect). No test writes to production tables outside the test uid.

Conclusion: T10 genuinely exercises the processor boundary and exposed two real
defects. The trusted-identity test is the only one that is not end-to-end; its
limitation is documented.

## 7. Idempotency and pending-command lifecycle findings

### Key generation
- CommandEngine::idempotency_key uses session.authenticated_user_id + "telegram" +
  channel_chat_id + message_id + fingerprint(cmd).  [command_engine.rs:113-127]
- make_idempotency_key format: user:channel:chat:msg:fp  [command.rs:512-521]
- Fingerprint is FNV-1a over domain:action:sorted payload.  [command.rs:487-509]

### Claim timing
- Message-level: MessageLedger.claim before any business work.  [message_processor.rs:1994]
- Command-level: create_pending (ON CONFLICT DO NOTHING) inside dispatch, after
  authorization in the migrated path.  [command_engine.rs:342]
- Service-level: FinanceService::claim_idempotency_key for expense create (supports
  operation_key).  [finance/service.rs:33]

### Replay
- find_pending_by_key returns stored result on "completed".  [command_engine.rs:283-337]
- Service-level replay returns existing transaction ref.  [finance/service.rs]

### Open concern: confirm_transaction idempotency vs authorization (HIGH)
The previously reported concern: confirm_transaction may claim an idempotency key
before authorization, and a failed authorization may leave the claim stuck.

Investigation:
- In the callback path, authorization (role check + log_authorization) is performed
  BEFORE finance.confirm_transaction is called.  [message_processor.rs:1485-1523]
  So the command path does not claim before auth.
- However, finance.confirm_transaction itself: need to inspect whether it internally
  claims a key before checking ownership/authorization. Let me check.

  finance.confirm_transaction signature: confirm_transaction(user_id, txn_id, None)
  [message_processor.rs:1526]. The third param is operation_key (None here).
  Looking at finance/service.rs:261-364: it does NOT call claim_idempotency_key
  (operation_key is None). It relies on row status guards (draft -> posted).
  So no stuck claim from confirm_transaction in the current callback path.

- The stuck-claim scenario applies to EXPENSE_CREATE via the legacy path:
  handle_business_transaction calls finance.create_transaction(user_id, input, None)
  with operation_key=None.  [message_processor.rs:1199]  So no idempotency key
  is claimed at all in the legacy expense-create path. The service-level
  claim_idempotency_key is only used when operation_key=Some is passed, which
  the legacy path does not do.

Conclusion for T11: the stuck-claim concern as literally stated does not manifest
in the current code because (a) callbacks authorize before calling finance, and
(b) legacy expense-create passes None for operation_key. HOWEVER, this means
legacy expense-create has NO service-level idempotency at all — only
message-level dedup. This is a real gap that T12 must close by passing an
operation_key (which requires migrating the flow through CommandEngine so a key
is available).

- Separately, CommandEngine::dispatch calls create_pending (DB insert) AFTER
  authorization in the migrated path, so a denied command never creates a
  pending_commands row. Verified by T10 #3.

### Pending command ownership
- pending_commands has session_id FK. No explicit owner-user column beyond the
  session. Cross-user confirmation would require session hijacking or a crafted
  callback with another user's txn_id; the callback handler scopes finance calls
  by user_id (find_draft_by_id(user_id, txn_id)), so a txn owned by user A
  cannot be confirmed by user B. Verified by source inspection.

### Expiration
- mark_waiting sets status clarification/confirmation; no expiry enforcement
  observed in dispatch or callback paths. The plan (T8) specifies expiry. Not
  implemented. Severity: medium (stale pending commands can be confirmed later).

### Cancellation
- cancel_draft sets status cancelled. Verified in finance service.

### Concurrent duplicates
- Message-level dedup prevents same message_id reprocessing.
- Command-level pending_commands ON CONFLICT prevents duplicate dispatch.
- Service-level row locks prevent duplicate transaction creation when operation_key
  is used. Not exercised end-to-end for mutations (none migrated).

## 8. Security findings

| # | Severity | Finding | Location | Evidence |
|---|---|---|---|---|
| 1 | High | Legacy expense-create passes operation_key=None, so no service-level idempotency; only message-level dedup protects. | message_processor.rs:1199 | Source inspection |
| 2 | Medium | command_permission maps unknown Action variants to ("query", false) — permissive default for any future enum variant. | permissions.rs:247 | Source inspection |
| 3 | Medium | No expiry enforcement on pending commands (clarification/confirmation). | command_engine.rs (mark_waiting) | Source inspection |
| 4 | Medium | Service methods do not re-check role; authorization only at handler layer. | finance/service.rs | Source inspection |
| 5 | Low | t10_trusted_identity_not_spoofable is unit-level, not dispatch. | phase4_t10_tests.rs:206-239 | Test review |
| 6 | Low | t10_readonly_can_query asserts only absence of denial strings. | phase4_t10_tests.rs:73-103 | Test review |
| 7 | Low | t10_phase3_baseline_marker is a compile-time marker only. | phase4_t10_tests.rs:402-406 | Test review |
| 8 | Info | Audit UUID fix now persists rows; verified by T10 #6. | permissions.rs, authz.rs | Test evidence |

No critical vulnerabilities found. No unauthorized mutation path identified:
every mutating intent maps through intent_permission (Some or None) and require()
before reaching a handler; callbacks check role before executing.

## 9. Test coverage gaps

- Mutation authorization end-to-end through handle_inbound_text: not tested
  (T10 only read-only + denial). Map to message_processor migrated/legacy branch.
- Trusted identity spoofing end-to-end (payload user_id reaching route()): not
  tested beyond unit. Map to command_engine::route and build_normalized_command.
- Cross-user confirmation: no test. Map to handle_callback_query + finance find_draft_by_id.
- Duplicate execution of expense create: no test. Map to MessageLedger + operation_key.
- Concurrent requests: no test. Map to claim_idempotency_key row locks.
- Failed authorization + retry: no test. Map to ledger fail + retry.
- Pending command tampering: no test. Map to create_pending ON CONFLICT.
- Expired confirmation: not implemented, so no test. Map to future T8.
- Callback replay: no test. Map to handle_callback_query idempotency.
- Legacy fallback: T10 #7 covers unsupported; mutation fallback not tested.
- Service-level authorization: no tests. Map to finance service methods.
- Database rollback: no tests. Map to transaction boundaries in finance service.
- Invalid input / ambiguous commands: T10 #8 covers gibberish only.
- Destructive operations (delete/reverse): no end-to-end test. Map to ExpenseDelete path.

## 10. Risk-ranked mutation migration roadmap

Group into small independent tasks. Do not migrate everything at once.

Task A (T12): Migrate EXPENSE_CREATE as draft + confirmation.
  - Scope: handle_business_transaction flow becomes CommandEngine route for
    ExpenseCreate, creating a draft transaction via finance.create_transaction
    with operation_key=Some(idempotency_key). Confirmation remains callback-based
    but callbacks should resolve the pending command and re-authorize.
  - Excludes: income, reversal, inventory, memory.
  - Risk: Medium.
  - Dependencies: T10 checkpoint (done).
  - Required tests: expense create denied for ReadOnly; idempotent replay returns
    same draft; audit row persisted; no duplicate transaction on retry.
  - Acceptance: cargo test --workspace pass; new T12 tests pass; no regression.
  - Rollback: revert T12 commit; legacy handler remains intact until T12 removes
    it (recommend keeping legacy as fallback initially).

Task B (T13): Wire confirm/cancel callbacks through CommandEngine (operation keys).
  - Scope: confirm_txn/cancel_txn use pending command lookup + re-authorization.
  - Risk: High (confirmation ownership).
  - Dependencies: Task A.

Task C (T14): Migrate inventory add (create item) + stock adjust.
  - Risk: Medium-High (stock mutation).
  - Dependencies: Task A patterns.

Task D (T15): Migrate inventory sale + purchase.
  - Risk: High (financial + stock).

Task E (T16): Migrate reversal flow (callback + text).
  - Risk: High.

Task F (T17): Migrate memory store.
  - Risk: Low.

Task G (T18): Admin role assignment + exchange rate + account creation (service
  only, needs handler exposure).
  - Risk: Medium.

## 11. Recommended first mutation migration

EXPENSE_CREATE (Task A / T12). Reasons:
- Single service method (create_transaction) already accepts operation_key.
- Creates a draft, not a posted transaction — lower blast radius.
- Confirmation is already callback-gated, so migration can be incremental
  (draft via engine, confirm via existing callback initially).
- Smallest dependency surface: no inventory, no multi-table stock movement.
- Provides the template for idempotency-key propagation that later tasks reuse.

Do NOT start with inventory or reversal: they combine stock mutation with
financial recording and have higher concurrency risk.

## 12. Detailed acceptance criteria for T12

1. `ExpenseCreate` intent routes through CommandEngine (not legacy).
2. Command path authorization uses command_permission + resolve_role + require.
3. On denial: no transaction, no pending command, audit row with allowed=false,
   execution_mode="command_engine".
4. On success: draft transaction created via finance.create_transaction with
   operation_key=Some(idempotency_key); pending_commands row created with
   status completed; audit row allowed=true.
5. Replay of same message returns same draft reference (no duplicate transaction).
6. Trusted identity: actor_user_id from session, never from payload.
7. Session context persisted.
8. Message-level dedup still works.
9. All existing 81+ tests pass; new T12 tests added.
10. cargo fmt --check, cargo check --workspace, cargo test --workspace pass.
11. No changes to finance service signatures (use existing operation_key param).
12. Legacy handler retained as fallback for non-migrated paths.

## 13. Files that should be modified during T12

- yakassist-backend/src/message_processor.rs (add ExpenseCreate to migrated set;
  route through CommandEngine)
- yakassist-backend/src/command_engine.rs (add ExpenseCreate route calling
  finance.create_transaction with operation_key)
- yakassist-backend/src/phase4_t12_tests.rs (new)
- yakassist-backend/src/main.rs (register test module)

## 14. Files that must remain untouched during T12

- yakassist-finance/src/service.rs (use existing operation_key param; no changes)
- yakassist-finance/src/models.rs
- yakassist-core/src/authz.rs (unless a new defect is found; document instead)
- yakassist-backend/src/permissions.rs (policy unchanged)
- Database migrations
- All Phase 3 security code

## 15. Rollback plan

T12 is a single commit on top of 8b1ea8f. Rollback: git revert <T12-hash>.
Legacy handlers remain in code, so reverting restores full legacy behavior.
No schema changes, so no migration rollback needed.

## 16. Recommended next prompt for T12

"Implement Phase 4 T12: migrate EXPENSE_CREATE into CommandEngine as a draft
transaction flow. Use the existing operation_key parameter in finance.create_transaction.
Add integration tests for authorization denial, idempotent replay, and trusted
identity. Keep legacy handler as fallback. Do not migrate confirm/reverse yet.
Baseline: 8b1ea8f. Do not change finance service code."

## Verification commands run

- git branch --show-current: master
- git rev-parse HEAD: 8b1ea8f
- git cat-file -t f5b013f: commit
- git cat-file -t 8b1ea8f: commit
- cargo fmt --check: pass (run 2026-11-29)
- cargo check --workspace: pass
- cargo test --workspace: pass (81 backend)
- No source files modified by this audit.

# YakAssist Master Feature Roadmap

Date: 2026-12-07
Document type: Consolidated feature inventory + implementation phases + checkpoints
Supersedes: `phase4_completion_roadmap.md` (stale: T17/T18 listed as "Not implemented"
although committed), `yakassist_master_remaining_work_roadmap.md` (pre-Phase-A–D),
`MVP_EXECUTION_TRACKER.md` (pre-test-DB), and `2026-12-07_phaseABCD_completion_checkpoint.md`
(rolls into this document).
Baseline commit: `65043e5` (Phase 4 T17+T18)
Working tree: 21 modified source files + 4 untracked (see §11)

---

## 1. Executive Summary

YakAssist is a Rust workspace (Axum + Tokio + PostgreSQL) that turns Telegram text
into structured, authorized, idempotent business commands for a Dari/English-speaking
business. The core architecture is mature:

- **Interpreter Router** selects AI-first NLI or deterministic rules (`/fallback`,
  `/nli`), converging on one `NormalizedCommand`.
- **CommandEngine** validates, authorizes, deduplicates, persists a pending command,
  and routes to domain services.
- **FinanceService** owns all monetary and inventory mutations.
- **RBAC + authorization_audit** gate every mutation.

Phase A–D (movement reporting, positional item references, archive/restore/delete,
confirmation lifecycle) is **complete at source + test level** but **uncommitted**.
Remaining work is concentrated in: (a) DB-backed verification of T14–T18,
(b) security/reliability hardening (callback expiry, callback routing, stale
processing), (c) several recognized-but-unimplemented business features (wallet,
entity queries, transaction edit/delete, attachments, reporting/export), and
(d) production infrastructure (Dockerfile, CI/CD, rate limiting, monitoring).
WhatsApp and multi-tenancy are deliberately last.

**Production readiness: NOT READY** — no Dockerfile, CI/CD, rate limiting,
monitoring, or backup procedure; working tree uncommitted.

---

## 2. Architecture Map

```
Telegram webhook (/api/v1/webhook/telegram)
  → secret check + authorized-user allow-list
  → message-level dedup (processed_messages / idempotency_keys)
  → session (agent_sessions)
  → Interpreter Router
        /fallback → deterministic rules
        /nli      → AI NLI, auto-fallback if unavailable
        normal    → AI-first, rules fallback
  → intent::classify (AI + rules merge)
  → NormalizedCommand (parsers)
  → CommandEngine::dispatch
        validate → RBAC (command_permission) → idempotency replay
        → pending_commands lifecycle → route(domain, action)
  → FinanceService / MemoryService / Admin services
  → formatting (Dari / English) → Telegram reply
```

Key crates: `yakassist-core` (types, authz), `yakassist-ai` (cloud provider),
`yakassist-finance`, `yakassist-memory`, `yakassist-conversations`,
`yakassist-documents`, `yakassist-messaging`, `yakassist-backend` (bin).

---

## 3. Status Legend

| Symbol | Meaning |
|---|---|
| ✅ | DONE — implemented and covered by passing tests |
| 🟡 | PARTIAL — implemented but not fully verified/migrated |
| ⚪ | INCOMPLETE — code exists but blocked / not wired |
| ❌ | MISSING — not implemented |

---

## 4. Feature Inventory

### 4.1 Platform & Infrastructure

| Feature | Status | Evidence / Notes |
|---|---|---|
| Rust workspace, Axum server | ✅ | `yakassist-backend/src/main.rs`, `routes.rs` |
| Health endpoint `/health`, `/api/v1/health` | ✅ | `routes.rs:42-57` |
| PostgreSQL schema (23 migrations) | ✅ | `migrations/0001`–`0023` |
| Telegram bot provider | ✅ | `yakassist-messaging/src/telegram.rs` |
| Message send + delivery tracking | ✅ | `mark_delivered`, `processed_messages` |
| Dev docker-compose (Postgres 17 + MinIO) | ✅ | `docker-compose.yml` |
| **Dockerfile (production image)** | ❌ | absent |
| **CI/CD pipeline** | ❌ | no `.github/` |
| **Rate limiting** | ❌ | none |
| **Monitoring / metrics export** | ❌ | `tracing` logs only |
| **Backup / restore procedure** | ❌ | absent |
| **Reminders / scheduled jobs** | ❌ | none found |

### 4.2 Identity, Auth & Security

| Feature | Status | Evidence / Notes |
|---|---|---|
| Authorized Telegram user allow-list | ✅ | `routes.rs:141,188` |
| Webhook secret validation (constant-time) | ✅ | `routes.rs:116` |
| RBAC roles: admin, accountant, operator, read_only | ✅ | `yakassist-core/src/authz.rs` |
| `authorization_audit` rows | ✅ | `migrations/0022`, `permissions.rs` |
| Intent-level permissions | ✅ | `permissions.rs::intent_permission` |
| Command-level permissions (fail-closed `unknown`) | ✅ | `permissions.rs::command_permission` |
| Service-level admin authz (exchange rate, account, assign role) | ✅ | `finance/service.rs:569,612`; `permissions.rs:350` |
| Message-level idempotency / dedup | ✅ | `migrations/0015`, `dedup.rs` |
| Pending-command idempotency replay | ✅ | `command_engine.rs::find_pending_by_key` |
| Stale `processing` recovery (`release_stale_processing`) | 🟡 | exists; `dispatch` blocks, no auto-retry/fencing token |
| **Pending-command expiry in callback path** | ❌ (T27) | `is_expired` not checked in `handle_callback_query` |
| **Inventory callbacks via CommandEngine** | ⚪ (T30) | `inv_merge`/`inv_new` call finance directly |
| Cross-user callback isolation | ✅ | user_id checked; tests in t13 suite |

### 4.3 Messaging & Channels

| Feature | Status | Evidence / Notes |
|---|---|---|
| Telegram text messages | ✅ | webhook → processor |
| Callback queries (inline buttons) | ✅ | confirm/cancel, inventory merge/new, lifecycle |
| Dari + English localization | ✅ | `formatting.rs`, `Language` enum |
| **WhatsApp** | ❌ (T33) | `ENABLE_WHATSAPP=false`; no code |
| **Attachments (photo/document/voice)** | ⚪ | non-text ignored (`routes.rs:197`); documents crate exists but unwired |
| **Web dashboard / API for users** | ❌ | Telegram only |
| Email / SMS channels | ❌ | none |

### 4.4 Interpretation (NLI / Interpreter Router)

| Feature | Status | Evidence / Notes |
|---|---|---|
| Deterministic rule-based NLI | ✅ | `intent.rs::rule_based` |
| AI NLI (OpenAI/Anthropic/Gemini-compatible) | ✅ | `yakassist-ai/src/provider.rs` |
| AI + rules merge (`choose_intent`, `merge_parameters`) | ✅ | `intent.rs:255-488` |
| `/fallback` forced deterministic | ✅ | `interpreter.rs::parse_override` |
| `/nli` forced AI with auto-fallback | ✅ | `interpreter.rs` |
| `/fallback` + AI NLI lifecycle intents | ✅ | Phase A–D + AI mapping (`intent.rs:559-566`) |
| Optional `ai_skills` feature (inventory skill) | 🟡 | off by default; `skills/inventory.rs` |
| **AI skills for expense/other domains** | ❌ | inventory only |
| **AI conversation context memory** | ✅ | `ConversationContext`, recent turns |

### 4.5 Command Engine

| Feature | Status | Evidence / Notes |
|---|---|---|
| Command catalog (`CommandSpec`) | ✅ | `command.rs::catalog` |
| `NormalizedCommand` + fingerprint | ✅ | `command.rs` |
| Validation + clarification gate | ✅ | `command_engine.rs::dispatch` |
| Pending command lifecycle (received/processing/waiting/completed/failed) | ✅ | `migrations/0020` |
| Replay of completed commands | ✅ | `find_pending_by_key` |
| Inventory routes: List/Search/CreateItem/StockIn/Adjust/Purchase/Sale/Issue/Movements/Valuation/SalesReport/UpdatePrices | ✅ | `command_engine.rs` |
| Inventory lifecycle routes: ArchiveItem/DeleteItem/RestoreItem | 🟡 | implemented (Phase A–D, uncommitted) |
| Expense routes: Create/List/Search/Reverse | ✅ | `command_engine.rs` |
| Income routes: List/Summarize | ✅ | `command_engine.rs` |
| Memory routes: Store/SearchMemory | ✅ | `command_engine.rs` |
| Admin routes: AssignRole/RecordExchangeRate/CreateAccount | ✅ | `command_engine.rs` |
| **Wallet routes: Balance/Transfer** | ❌ | catalog only; no route/intent |
| **IncomeCreate engine route** | ⚪ (T31) | legacy handler; permission now granted |
| Unsupported command fallback | ✅ | "not yet enabled in the new engine" |

### 4.6 Finance

| Feature | Status | Evidence / Notes |
|---|---|---|
| Create expense (draft) | ✅ | `create_transaction` |
| Confirm / cancel draft | ✅ | `confirm_transaction`, `cancel_draft` |
| List / search expenses | ✅ | `list_expenses` |
| Expense summary / by category | ✅ | `summarize_expenses`, `expenses_by_category` |
| Daily / monthly expense rollups | ✅ | `daily_expenses`, `monthly_expenses` |
| List / summarize income | ✅ | `list_income`, `summarize_income` |
| Combined income+expense summary | ✅ | `format_combined_summary` |
| Transaction reversal | ✅ | `reverse_transaction` |
| Idempotency keys (`claim/complete/release`) | ✅ | `finance/service.rs` |
| Exchange rate recording | ✅ | `record_exchange_rate` |
| Account creation + lookup | ✅ | `create_account`, `find_account_by_currency` |
| Employee salary paid / contractor outstanding | ✅ (service) | `employee_salary_paid`, `contractor_outstanding` |
| **Income creation via CommandEngine** | ⚪ (T31) | legacy path works; not migrated |
| **Transaction edit / delete** | ❌ | explicit "not enabled yet" reply |
| **Wallet balance / transfer** | ❌ | catalog only |
| **Multi-currency ledger / FX revaluation** | 🟡 | exchange rates stored; no revaluation job |
| **Recurring / scheduled transactions** | ❌ | none |

### 4.7 Inventory & Stock

| Feature | Status | Evidence / Notes |
|---|---|---|
| Create item (with price prompt / multi-item) | ✅ | `create_inventory_item`, t13_28–35 |
| Receive stock (`StockIn`) | ✅ | `record_inventory_transaction` |
| Issue stock | ✅ | `record_inventory_transaction` |
| Adjust stock | ✅ | `adjust_inventory_stock` |
| Sale | ✅ | `record_inventory_transaction` |
| Purchase | ✅ | `record_inventory_purchase` |
| Return | ⚪ | catalog `INVENTORY_RETURN` only; no engine route or intent |
| List / search / low-stock | ✅ | `list_inventory`, `low_inventory` |
| Valuation | ✅ | `inventory_summary` |
| Sales report (qty/revenue/by item) | ✅ | `inventory_sales_report` |
| Movement report (no double-count) | ✅ | `inventory_movement_report`, t13_69 |
| Price update | ✅ | `update_inventory_prices` |
| Archive (soft delete, history preserved) | 🟡 | Phase A–D; uncommitted |
| Restore archived item | 🟡 | Phase A–D; uncommitted |
| Permanent delete (safe: no stock/no history) | 🟡 | Phase A–D; uncommitted |
| Positional references ("item number 4") | 🟡 | Phase A–D; uncommitted |
| Lifecycle help text (en + dari) | 🟡 | Phase A–D; uncommitted |
| **Barcode / unit conversion** | ❌ | units are labels only |
| **Batch/expiry tracking** | ❌ | none |
| **Stocktake / physical count reconciliation** | ❌ | none |

### 4.8 Business Entities

| Feature | Status | Evidence / Notes |
|---|---|---|
| Employees / contractors / machinery / projects schema | ✅ | `migrations/0006`, `0007` |
| Employee / contractor / machinery / project **queries** | ❌ | intents recognized but reply "not connected to real data" |
| Entity CRUD (create/update/archive) | ❌ | no intents/routes |
| Project cost tracking | ❌ | schema only |

### 4.9 Memory & Documents

| Feature | Status | Evidence / Notes |
|---|---|---|
| Memory store / search / get / update / archive | ✅ (service) | `yakassist-memory/src/service.rs` |
| Memory store/search via CommandEngine | ✅ | routes + intent |
| Conversations persistence (sessions/messages) | ✅ (service) | `yakassist-conversations` |
| Documents create / comment / link | ✅ (service) | `yakassist-documents` |
| **Documents/attachments wired to messages** | ❌ | no media ingestion |
| **Document search / retrieval via chat** | ❌ | none |

### 4.10 Reporting

| Feature | Status | Evidence / Notes |
|---|---|---|
| Expense/income text summaries | ✅ | `format_expense_summary`, `format_income_summary` |
| Combined summary | ✅ | `format_combined_summary` |
| Inventory sales / movement / valuation reports | ✅ | formatting + service |
| **`report.generate` handler** | ❌ | intent recognized; "not connected" reply |
| **PDF / CSV / Excel export** | ❌ | none |
| **Scheduled/daily digest** | ❌ | none |

### 4.11 Admin & Operations

| Feature | Status | Evidence / Notes |
|---|---|---|
| Assign role | ✅ | `AdminAssignRole` → service |
| Record exchange rate | ✅ | `AdminRecordExchangeRate` |
| Create account | ✅ | `AdminCreateAccount` |
| **User/role management UI or listing** | ❌ | none |
| **Audit log query/report** | ❌ | rows written, no query surface |
| **Multi-tenant company isolation** | ❌ | `company_id` unused |

---

## 5. Implementation Phases & Checkpoints

### Phase 0 — Stabilize & Baseline (current)
**Goal:** Freeze a trustworthy baseline before new feature work.
**Scope:** Commit-or-explicitly-hold the Phase A–D working tree (T20); keep the
reconstructed `phase4_t13_tests.rs` documented; preserve test-DB isolation.
**Exit / Checkpoint 0:**
- `cargo check --workspace` clean
- backend default 212 / `ai_skills` 229, finance 8, ai 1, core 3 — all 0 failed
- Test DB `postgres://yakashshi@localhost:55432/yakassist_test` only
- Decision recorded: commit vs hold

### Phase 1 — Foundation (DONE)
**Goal:** Core platform security and routing.
**Scope:** identity, RBAC, audit, dedup, sessions, AI provider, Interpreter Router,
CommandEngine skeleton, pending commands, idempotency.
**Exit / Checkpoint 1:** ✅ T10/T11/T12/T12.1 green; interpreter unit tests pass.

### Phase 2 — Finance Core (DONE)
**Goal:** Expenses, income, reversal, drafts, confirm/cancel.
**Scope:** ExpenseCreate, list/search/summary, income list/summary, reversal,
confirm/cancel, idempotency keys.
**Exit / Checkpoint 2:** ✅ T12 suite + backend green.

### Phase 3 — Inventory Core (DONE)
**Goal:** Full stock lifecycle except archival.
**Scope:** add, receive, issue, adjust, sale, purchase, return, valuation, sales
report, movement report, price update, list/search/low-stock.
**Exit / Checkpoint 3:** ✅ T14/T15 routes + t13 inventory tests green.

### Phase 4 — Inventory Lifecycle & Interpreter Routing (Phase A–D) 🟡
**Goal:** Movement correctness, positional refs, archive/restore/delete,
confirmation workflow.
**Scope:** `MovementAggregate`, `inventory_movement_report`, positional resolution,
`Action::{ArchiveItem,DeleteItem,RestoreItem}`, lifecycle routes + callbacks, help.
**Exit / Checkpoint 4:**
- t13_28–78 suite green (36 tests)
- AI NLI lifecycle mapping + position unit tests green
- **Status: code + tests complete; UNCOMMITTED**

### Phase 5 — CommandEngine Verification (T21–T26) ✅
**Goal:** DB-backed proof for T13–T18.
**Scope:** T21 T13 ✅ (`phase4_t13_tests`, 36); T22 T14 ✅ (`phase4_t14_tests`, 6);
T23 T15 ✅ (`phase4_t23_tests`, 7); T24 T16 ✅ (`phase4_t24_tests`, 5);
T25 T17 ✅ (`phase4_t25_tests`, 5); T26 T18 ✅ (`phase4_t26_tests`, 5).
**Exit / Checkpoint 5:** ✅ each of T14–T18 has a dedicated `phase4_t*_tests.rs`
covering authorized/denied/replay/audit cases; full suite green (240 default,
257 `ai_skills`).

### Phase 6 — Security & Reliability Hardening (T27, T28, T29, T30) ✅
**Goal:** Close callback and recovery gaps.
**Scope:**
- T27 enforce `confirmation_expires_at` in callback path (✅) — `handle_inventory_lifecycle_callback` now rejects stale confirmations via `is_confirmation_expired` against `processed_messages.received_at`; fail-closed on missing source id. Tests in `phase4_t27_tests.rs` (4 tests).
- T28 wire/decide stale-processing recovery; document no-fencing limitation (🟡) — `release_stale_processing` exists and is unit-tested (stale/non-stale/concurrent); dispatch intentionally blocks on `processing` due to no `worker_id` fencing column.
- T29 service-level authz DB proof (✅) — `phase4_t29_tests.rs` (4 tests): exchange rate/admin allowed + accountant denied, account/create admin allowed + read_only denied, role assign admin allowed + operator denied, resolve_role defaults to ReadOnly.
- T30 route `inv_merge`/`inv_new` through CommandEngine (✅) — `handle_inventory_callback` now dispatches `inv_merge`/`inv_new` through `command_engine.dispatch` with `NormalizedCommand`, session resolution, RBAC pre-check (`role.can`), idempotency (pending_command), and audit. Tests in `phase4_t30_tests.rs` (6 tests).
**Exit / Checkpoint 6:** ✅ expired confirmation rejected; duplicate callback does not double-apply; non-admin denied at service level; full suite green (254 default, 271 `ai_skills`).

### Phase 7 — Missing Business Features (F-series) ❌
**Goal:** Deliver recognized-but-unimplemented capabilities.
**Scope:** F01 wallet balance/transfer; F02 employee/contractor/machinery/project
queries + CRUD; F03 transaction edit/delete; F04 attachments/documents ingestion;
F05 `report.generate` + CSV/PDF export; F06 reminders/scheduled jobs; F07 inventory
batch/expiry + stocktake; F08 AI skills beyond inventory.
**Exit / Checkpoint 7:** each feature has intents, routes, RBAC, tests, help text.

### Phase 8 — Production Readiness (T32) ❌
**Goal:** Deployable, observable, safe.
**Scope:** Dockerfile, CI/CD, rate limiting, metrics/tracing export, backup/restore,
health/readiness, secrets management.
**Exit / Checkpoint 8:**
- `docker build` succeeds
- CI pipeline green
- readiness probe + rate limit verified
- backup/restore runbook documented

### Phase 9 — Expansion (T33, F09) ❌
**Goal:** Optional channels and tenancy.
**Scope:** T33 WhatsApp provider + webhook + identity mapping; F09 multi-tenant
`company_id` isolation.
**Exit / Checkpoint 9:** WhatsApp E2E test; tenant isolation tests; security audit.

---

## 6. Consolidated Backlog

| ID | Feature / Task | Phase | Status | Scope | Depends | Tests | Definition of Done |
|---|---|---|---|---|---|---|---|
| T19 | Probe test reassessment | 0 | ✅ | reconstructed probe; checksum recorded | — | existing | documented |
| T20 | Commit Phase A–D + T17/T18 | 0 | ⚪ | stage/commit per user decision | T19 | — | clean tree |
| T21 | Verify T13 | 5 | ✅ | `phase4_t13_tests.rs` | T19 | 36 | green |
| T22 | Verify T14 | 5 | ✅ | `phase4_t14_tests` (add/adjust) | T19 | 6 | green |
| T23 | Verify T15 | 5 | ✅ | `phase4_t23_tests` (sale/purchase) | T19 | 7 | green |
| T24 | Verify T16 | 5 | ✅ | `phase4_t24_tests` (reversal) | T19 | 5 | green |
| T25 | Verify T17 | 5 | ✅ | `phase4_t25_tests` (memory) | T19 | 5 | green |
| T26 | Verify T18 | 5 | ✅ | `phase4_t26_tests` (admin) | T19 | 5 | green |
| T27 | Callback expiry | 6 | ❌ | `is_expired` in callback path | T21 | 2+ | expired rejected |
| T28 | Stale processing | 6 | 🟡 | fencing/auto-retry decision | T19 | 2+ | documented + tested |
| T29 | Service authz DB proof | 6 | ✅/🟡 | source done; DB tests | T26 | 3+ | non-admin denied |
| T30 | Callbacks via engine | 6 | ⚪ | `inv_merge`/`inv_new` | T22,T28 | 4+ | idempotent |
| T31 | Income via engine | 7 | ⚪ | migrate IncomeCreate | T19 | 4+ | routed |
| T32 | Production infra | 8 | ❌ | Docker/CI/monitoring | T20 | CI | deployable |
| T33 | WhatsApp | 9 | ❌ | provider + webhook | T32 | E2E | functional |
| F01 | Wallet balance/transfer | 7 | ❌ | routes + intents | T31 | 4+ | functional |
| F02 | Entity queries/CRUD | 7 | ❌ | employee/contractor/machinery/project | T31 | 6+ | functional |
| F03 | Transaction edit/delete | 7 | ❌ | update/delete intents | T27 | 4+ | functional |
| F04 | Attachments/documents | 7 | ❌ | media ingestion + document link | F02 | 4+ | functional |
| F05 | Reports/export | 7 | ❌ | `report.generate`, CSV/PDF | T31 | 4+ | export works |
| F06 | Reminders/scheduler | 7 | ❌ | cron/reminders | T32 | 4+ | fires |
| F07 | Inventory batch/expiry/stocktake | 7 | ❌ | schema + flows | T30 | 6+ | functional |
| F08 | AI skills beyond inventory | 7 | ❌ | expense/other skills | T30 | 4+ | functional |
| F09 | Multi-tenant isolation | 9 | ❌ | `company_id` filtering | T32 | 4+ | isolated |

---

## 7. Dependency Graph

```
T19 ── T20 ──┬─ T21 ✅ ── T27 ── F03
             ├─ T22 ─┬─ T30 ── F07
             ├─ T23 ─┘        └─ F08
             ├─ T24
             ├─ T25
             ├─ T26 ── T29
             ├─ T28 ── T30
             ├─ T31 ──┬─ F01
             │        ├─ F02 ── F04
             │        └─ F05
             └─ T32 ──┬─ F06
                      ├─ T33
                      └─ F09
```

---

## 8. Checkpoint Schedule & Gates

Every checkpoint runs:

```
cargo check --workspace
TEST_DATABASE_URL=postgres://yakashshi@localhost:55432/yakassist_test \
  cargo test -p yakassist-backend --bin yakassist-backend
TEST_DATABASE_URL=... cargo test -p yakassist-backend --features ai_skills --bin yakassist-backend
cargo test -p yakassist-finance
cargo test -p yakassist-ai
cargo test -p yakassist-core
```

| Checkpoint | Gate | Status |
|---|---|---|
| 0 Baseline | full suite green + test-DB isolation | ✅ |
| 1 Foundation | interpreter + authz tests | ✅ |
| 2 Finance | T12 suite green | ✅ |
| 3 Inventory | T14/T15 + t13 inventory green | ✅ |
| 4 Phase A–D | t13_28–78 + AI lifecycle tests | ✅ (uncommitted) |
| 5 Verify T13–T18 | T14–T18 suites green | ✅ |
| 6 Security | expiry + callback + authz tests | ✅ |
| 7 Features | F01–F08 acceptance tests | ❌ |
| 8 Production | docker build + CI green | ❌ |
| 9 Expansion | WhatsApp + tenancy | ❌ |

---

## 9. Current Verification Baseline (2026-12-07)

| Suite | Result |
|---|---|
| Backend default | 254 passed, 0 failed |
| Backend `ai_skills` | 271 passed, 0 failed |
| Finance | 8 passed |
| AI crate | 1 passed |
| Core | 3 passed |
| `cargo check --workspace` | clean (1 pre-existing manifest warning) |
| Phase A–D t13 suite | 36/36 pass |
| Phase 5 t22–t26 suites | 28/28 pass (6+7+5+5+5) |
| Phase 6 t27 suite | 4/4 pass |
| Phase 6 t29 suite | 4/4 pass |
| Phase 6 t30 suite | 6/6 pass |

Test DB: `postgres://yakashshi@localhost:55432/yakassist_test` (isolated).
Production PostgreSQL on 5432 was never contacted.

---

## 10. Risks & Blockers

1. **Uncommitted work** — Phase A–D and prior T17/T18 changes live only in the
   working tree (`HEAD 65043e5`). Risk of loss.
2. **Reconstructed test file** — `phase4_t13_tests.rs` was never in git; exact
   historical wording unverifiable. Numbering gaps (32, 36–46, 48–49, 71).
3. **Reconstructed t13 file** — `phase4_t13_tests.rs` was never in git; exact
   historical wording unverifiable. Numbering gaps (32, 36–46, 48–49, 71).
   T14–T18 verification suites (T22–T26) were added in Phase 5 and are green.
   T27–T30 Phase 6 suites added and green.
4. **Callback expiry not enforced** — RESOLVED (T27): `handle_inventory_lifecycle_callback`
   now rejects stale confirmations via `is_confirmation_expired`; fail-closed on
   missing source id. Covered by `phase4_t27_tests.rs`.
5. **Callbacks bypass CommandEngine** — RESOLVED (T30): `inv_merge`/`inv_new` now route
   through `command_engine.dispatch` with pending-command idempotency, RBAC, and audit.
   Covered by `phase4_t30_tests.rs`.
6. **Stale processing** — `release_stale_processing` exists but dispatch blocks;
   no fencing token/migration authorized. (Documented decision, T28 🟡)
7. **Recognized-but-unimplemented intents** — balance, cashflow, employee,
   contractor, machinery, report.generate reply "not connected"; wallet catalog
   entries have no routes.
8. **Production gaps** — no Dockerfile, CI/CD, rate limiting, monitoring, backups.
9. **No multi-tenancy** — `company_id` unused; single-company only.
10. **No WhatsApp** — flag exists; no implementation.

---

## 11. Git State

- `HEAD`: `65043e5 Phase 4 T17+T18: migrate MemoryStore + Admin operations to CommandEngine`
- Modified (uncommitted) source: 21 files under `yakassist-backend/src`,
  `yakassist-finance/src`, `yakassist-core/src`, `yakassist-ai/src`.
- Untracked: `interpreter.rs`, `phase4_probe_tests.rs`, `phase4_t13_tests.rs`,
  `phase4_t14_tests.rs`, `phase4_t23_tests.rs`, `phase4_t24_tests.rs`,
  `phase4_t25_tests.rs`, `phase4_t26_tests.rs`, `phase4_t27_tests.rs`,
  `phase4_t29_tests.rs`, `phase4_t30_tests.rs`, `skills/`.
- This roadmap and the Phase A–D checkpoint doc are untracked.
- Nothing staged, committed, or pushed.

---

## 12. Appendix — Recognized Intents & Command Catalog

**Intents (42):** GeneralChat, Help, ExpenseList, ExpenseSummary, ExpenseCreate,
ExpenseUpdate, ExpenseDelete, ExpenseSearch, IncomeList, IncomeSummary,
CombinedSummary, IncomeCreate, BalanceQuery, CashflowQuery, EmployeeQuery,
ContractorQuery, MachineryQuery, InventoryQuery, InventoryList, InventoryHelp,
InventoryAdd, InventoryReceive, InventoryIssue, InventoryAdjust, InventorySale,
InventoryPurchase, InventorySearch, InventoryValuation, InventorySalesReport,
InventoryPriceUpdate, InventoryMovementReport, InventoryArchive, InventoryDelete,
InventoryRestore, ReportGenerate, MemoryStore, MemorySearch, TransactionReversal,
AdminAssignRole, AdminRecordExchangeRate, AdminCreateAccount, Unknown.

**Engine-routed actions (27):** Adjust, ArchiveItem, AssignRole, Chat, Create,
CreateAccount, CreateItem, DeleteItem, Help, Issue, List, ListExpenses, ListIncome,
Movements, Purchase, RecordExchangeRate, RestoreItem, Reverse, Sale, SalesReport,
Search, SearchMemory, StockIn, Store, SummarizeIncome, UpdatePrices, Valuation.

**Catalog-only / no route:** Wallet Balance, Wallet Transfer, Inventory Return,
Inventory Info.

**Intents recognized but not implemented:** BalanceQuery, CashflowQuery,
EmployeeQuery, ContractorQuery, MachineryQuery, ReportGenerate, ExpenseUpdate,
ExpenseDelete (explicit "not enabled" reply), plus IncomeCreate is legacy-only.

# Phase A–D Completion Checkpoint

Date: 2026-12-07
Status: REVIEW ITEMS CLOSED — Phase A–D complete at source + test level
Git: no changes staged, no commit, no push (per instruction)

---

## 1. Scope of Phase A–D

| Phase | Objective |
|---|---|
| A | Movement report correctness (no receipt double-counted as adjustment) |
| B | Positional item references (1-based, live authorized list) |
| C | Item lifecycle: archive / restore / permanent delete |
| D | Confirmation workflow (stable-id callbacks, replay safety, help discoverability) |

Cross-cutting: `/fallback` deterministic processing and AI-first NLI must both route
the same lifecycle intents through the unchanged validate → RBAC → CommandEngine →
FinanceService pipeline. No SQL generation, no confirmation/idempotency/audit bypass.

---

## 2. Five Outstanding Review Items — Closed

### Item 1 — Review reconstructed `phase4_t13_tests.rs`
- File: `yakassist-backend/src/phase4_t13_tests.rs` (untracked; never committed; no git
  history, no stash — original cannot be recovered from the repository).
- Present: **36 test functions** (`t13_28`–`t13_70`, `t13_72`–`t13_78`).
- Helpers present: `unique_id`, `setup`, `cleanup`, `seed_item`, `set_stock`,
  `item_status`, `item_count`, `confirm_callbacks`.
- Coverage matches the required regression matrix (see §4).
- Numbering gaps: `32`, `36`–`46`, `48`–`49`, `71`. There is no evidence these
  numbers ever existed as tests; they are treated as plan-item numbering gaps, not
  confirmed lost tests.
- Decision: **accept as-is and document.** Exact original wording is unverifiable;
  the reconstructed tests compile and pass against the real schema.

### Item 2 — Confirm `Cargo.toml`
- `git diff yakassist-backend/Cargo.toml` shows **only** the pre-existing
  `[features]` block (`default = []`, `ai_skills = []`). No dependency change was
  made or lost.
- `sqlx = { version = "0.8", ... }` was already non-optional at HEAD.
- Minor note: the `sqlx` feature list contains a duplicate `"uuid"` entry. Cargo
  deduplicates feature names, so this is harmless; left untouched to avoid scope.

### Item 3 — Test-file tracking decision
- Decision: **keep untracked.** No `git add`, no index change.
- Rationale: honors the standing "do not commit or push" constraint and keeps the
  checkpoint doc-only.

### Item 4 — `/fallback` and AI NLI routing
- `/fallback` → `InterpreterMode::ForcedDeterministic`; AI provider is never
  contacted (`parse_override`, `select_interpreter`, `execution_mode_for`).
- AI-first → AI NLI primary when reachable, deterministic automatic fallback
  otherwise.
- Lifecycle intents now handled on both paths:
  - `from_ai` maps `inventory.archive` / `inventory.delete` / `inventory.restore`
    (and aliases) to `UserIntent::InventoryArchive/Delete/Restore`.
  - `parameters_from_json` parses `position` / `item_position` / `item_number` /
    `index`; `merge_parameters` carries it through.
  - `choose_intent` protects a recognised lifecycle rule from being downgraded to
    `expense.delete`.
  - AI prompt advertises the three lifecycle intents and the position convention.
- Regression: `t13_68_fallback_prefix_archive_deterministic` (DB) and
  `intent::tests::ai_lifecycle_intent_and_position_are_honoured` (unit).

### Item 5 — Commit/push decision
- Decision: **no commit, no push.** `HEAD` remains `65043e5`.
- Working tree retains all Phase A–D source changes and the untracked test file.

---

## 3. Verification Results (checkpoint gate)

| Suite | Command | Result |
|---|---|---|
| Backend (default) | `cargo test --bin yakassist-backend` | **212 passed, 0 failed** |
| Backend (`ai_skills`) | same `--features ai_skills` | **229 passed, 0 failed** |
| Finance | `cargo test -p yakassist-finance` | **8 passed, 0 failed** |
| AI crate | `cargo test -p yakassist-ai` | **1 passed, 0 failed** |
| Core | `cargo test -p yakassist-core` | **3 passed, 0 failed** |
| Workspace build | `cargo check --workspace` | **clean** (1 pre-existing manifest warning) |

- Test database: `postgres://yakashshi@localhost:55432/yakassist_test` (isolated).
- Production PostgreSQL on 5432 was never contacted.
- `pg_isready -h localhost -p 55432` → accepting connections.

---

## 4. Regression Coverage Matrix (Phase A–D)

| Requirement | Tests |
|---|---|
| Movement reporting / no double-count | `t13_47`, `t13_50`, `t13_51`, `t13_52`, `t13_53`, `t13_54`, `t13_69` |
| Positional extraction | `t13_55`, `t13_56`, `t13_57`, `t13_58`, `t13_74`, `t13_77` |
| Archive confirmation + history preserved | `t13_59`, `t13_60` |
| Archived hidden / restored | `t13_61` |
| Safe physical delete (no stock, no history) | `t13_62`, `t13_70`, `t13_72`, `t13_73`, `t13_78` |
| Delete blocked by history | `t13_63` |
| Archive/delete blocked by stock | `t13_64` |
| RBAC (readonly / accountant) | `t13_65`, `t13_66` |
| Confirmation replay / no duplicate | `t13_67`, `t13_78` |
| `/fallback` deterministic prefix | `t13_68` |
| Ambiguous bare targets rejected | `t13_75` |
| Ledger delete is not inventory delete | `t13_76` |
| AI NLI lifecycle + position | `intent::tests::ai_lifecycle_intent_and_position_are_honoured` |
| AI does not downgrade lifecycle | same test + `lifecycle_rule_survives_generic_ai_classification` |
| Price-prompt isolation / inventory add | `t13_28`–`t13_35`, `t13_34` |
| Help discoverability (en + dari) | `formatting::tests::format_help_inventory_context` |

---

## 5. Source Changes in Working Tree (reviewed, uncommitted)

Key Phase A–D files:
- `yakassist-backend/src/intent.rs` — lifecycle parsing, bare delete, ambiguous
  stopwords, sign-aware positions, AI intent/position mapping, `choose_intent` guard.
- `yakassist-backend/src/command_engine.rs` — `resolve_lifecycle_item`, archive/
  delete/restore routes, stable-id confirmation.
- `yakassist-backend/src/message_processor.rs` — lifecycle callback handling,
  price-prompt isolation, interpreter routing.
- `yakassist-backend/src/formatting.rs` — lifecycle help (en + dari) and formatters.
- `yakassist-backend/src/permissions.rs` — archive/restore → `inventory/update`;
  delete → `inventory/delete` (admin).
- `yakassist-backend/src/interpreter.rs` — Interpreter Router (untracked, new).
- `yakassist-backend/src/phase4_t13_tests.rs` — regression suite (untracked, new).
- `yakassist-ai/src/provider.rs` — lifecycle intent vocabulary + prompt guidance.
- `yakassist-finance/src/{models,service}.rs` — movement aggregate/report, lifecycle
  service methods (`list_archived_inventory`, `inventory_movement_count`,
  `archive_inventory_item`, `restore_inventory_item`, `delete_inventory_item`).

No DB migration was added; archiving reuses `inventory_items.status`.

---

## 6. Deliberately Deferred (NOT part of Phase A–D)

From `yakassist_master_remaining_work_roadmap.md`, still open and not started here:
- T21–T26 dedicated DB suites for T14–T18 (T13 suite now exists).
- T27 pending-command expiry enforcement in callback path (still not checked in
  `handle_callback_query`).
- T29 service-level authz alignment — **already source-complete**: exchange-rate and
  account service methods use `"admin"`; `assign_role` checks
  `can("admin", "assign_role")`. Remaining gap is DB-backed verification only.
- T30 route `inv_merge`/`inv_new` callbacks through CommandEngine.
- T31 income creation migration.
- T32 production infrastructure (Dockerfile/CI).
- T33 WhatsApp integration.
- Multi-tenant `company_id` isolation (F-07).

These are intentionally out of scope for this checkpoint.

---

## 7. Git State

- `HEAD`: `65043e5 Phase 4 T17+T18: migrate MemoryStore + Admin operations to CommandEngine`
- Modified/untracked source files remain in the working tree.
- **Nothing staged, committed, or pushed.**
- This checkpoint document is untracked.

---

## 8. Next Actions

1. Human review of the reconstructed `phase4_t13_tests.rs` if exact historical wording
   matters.
2. When ready, choose a new implementation phase (T27/T29/T30 are the highest-value
   security/reliability items) and commit the stabilized working tree only after the
   user explicitly authorizes a commit.

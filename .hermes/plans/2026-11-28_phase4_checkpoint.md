# Phase 4 Progress Checkpoint — T2 Integration (Read-Only Vertical Slice)

Status: T2 complete and verified (read-only slice only).

## Goal
Wire the scaffolded `CommandEngine` into the live Telegram pipeline so migrated read-only commands are interpreted into a `NormalizedCommand`, authorized via the command path, executed through `CommandEngine.dispatch`, and tracked through the durable pending-command lifecycle — without weakening any Phase 3 security guarantee.

## What was implemented

### T2 integration (actual, verified in current source)
- `yakassist-backend/src/main.rs`: registers `mod command_engine`.
- `yakassist-backend/src/message_processor.rs`:
  - Added `sessions: SessionService` and `command_engine: CommandEngine` fields to `BackendMessageProcessor`.
  - Initialized both in `BackendMessageProcessor::new`.
  - `handle_inbound_text` resolves/creates an `AgentSession` via `SessionService::resolve` (server-derived identity) and passes it into `process_inner`.
  - `process_inner` now accepts `session: Option<&AgentSession>`.
  - Before the legacy authorization checkpoint, a migrated read-only branch checks `classified.intent` against the migrated set; when matched and a session exists, it:
    - builds a `NormalizedCommand` via `build_normalized_command` (session-bound, trusted identity),
    - runs command-path authorization (`command_permission` + `resolve_role` + `require`) BEFORE dispatch,
    - logs to `authorization_audit` with `execution_mode = "command_engine"` (allowed or denied),
    - on denial returns immediately (no fall-through to legacy execution),
    - on success calls `CommandEngine.dispatch(...)` and returns its formatted result.
  - On the success path, session context is persisted via `SessionService::update_context`.
- `yakassist-backend/src/command_engine.rs` (existing skeleton, extended):
  - `CommandEngine` now holds `db`, `finance`, and `memory` services.
  - `dispatch` validates, computes idempotency key from session identity, handles replay, persists pending command, handles clarification gate, and routes.
  - `route` implements read-only handlers for inventory list/query, expense list/summary, memory search, help, and chat, delegating to existing `FinanceService`/`MemoryService` methods.

### Migrated read-only commands
- GeneralChat, Help
- ExpenseList, ExpenseSearch, ExpenseSummary
- MemorySearch
- InventoryQuery, InventoryList

### Authorization architecture
- Command path is authoritative for migrated commands.
- Authorization is based on the resolved command type and trusted actor, not AI classification alone.
- `command_permission` maps only to read/query/chat actions; no mutation is reachable through the migrated path.
- Denied authorization returns immediately; no fall-through into legacy handlers.
- Legacy path retains its own `intent_permission` + `require` checks (`execution_mode = "legacy_pipeline"`).
- Service-level authorization in `FinanceService`/`MemoryService` remains intact (defense-in-depth).

### Trusted identity
- Actor identity comes exclusively from `AgentSession.authenticated_user_id` (server-derived from platform user id).
- AI payload/user IDs are never consulted for authorization or execution.
- `NormalizedCommand.session_id` and idempotency keys are bound to the session.

### Legacy compatibility
- Unmigrated intents (mutations, confirm/reverse, inventory add/adjust/sale, etc.) continue on the legacy path with existing authorization.
- No legacy handlers removed.
- No Phase 3 financial security logic changed.

## Security invariants verified
1. Authorization precedes execution on the command path.
2. Trusted actor identity never taken from AI output or payload.
3. Idempotency keys enforce actor ownership and payload fingerprint (existing Phase 3 mechanism).
4. Stale claims recover safely (expiry-based, existing).
5. Duplicate requests cannot duplicate financial transactions (message-level dedup + service-level guards).
6. Confirm/reverse remain idempotent (existing Phase 3).
7. Inventory mutation paths enforce authorization and duplicate protection (unchanged).
8. No regression in transaction atomicity or race handling.

## Tests and actual results
- `cargo fmt --check`: PASS
- `cargo check --workspace`: PASS
- `cargo test --workspace`: PASS
  - yakassist-backend: 72 passed
  - yakassist-finance (DB): 8 passed
  - permissions: 3 passed
  - dedup: 2 passed
  - others: 0 failures across all crates

No new processor-boundary integration tests were added in this slice; coverage is unit-level plus existing Phase 3 tests. This is a documented gap for T10.

## Known limitations
- CommandEngine integration is currently limited to the read-only slice; mutations remain legacy.
- No clarification/confirmation round-trip through pending commands yet.
- No callback wiring through CommandEngine.
- Session context is persisted but pending_command_id lifecycle is not yet fully driven by the engine for all flows.
- AI interpreter quality depends on provider availability; native parser remains fallback.

## Remaining tasks (T4–T10)
- T4: formal authorization checkpoint refactor and integration tests.
- T5: mutating inventory commands via CommandEngine.
- T6: expense create with idempotency.
- T7: confirm/reverse via callbacks wired to operation keys.
- T8: clarification + confirmation flows with pending commands and expiry.
- T9: memory store/search migration.
- T10: closing gate — integration tests, security review, checkpoint document finalization.

STOP: mutation migration, clarification, confirmation, callbacks, and next vertical slice await review.

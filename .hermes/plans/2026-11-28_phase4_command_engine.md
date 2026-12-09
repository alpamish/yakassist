# Phase 4 Plan — Intelligent Interpreter / Command Engine (Security-Preserving)

Status: draft (awaiting acceptance)

## Goal

Wire the already-scaffolded structured command architecture (`command.rs` catalog, `parsers/`, `session.rs`, `permissions::command_permission`, `pending_commands` table) into the live Telegram pipeline so every inbound message is interpreted into a `NormalizedCommand`, authorized, idempotently executed, and tracked through a durable lifecycle — without weakening any Phase 3 security guarantee.

Goal beyond the request: make the assistant's financial/inventory mutations reproducible, auditable, and replay-safe under retries, restarts, and concurrent deliveries, while keeping the trusted-identity and authorization invariants intact.

## Non-goals

- No new AI capabilities or model changes; reuse `CloudProvider::understand`.
- No changes to finance/inventory security code beyond wiring operation keys and trusted actor identity.
- No removal of the legacy handlers; they become the execution targets of the engine.
- No enabling of wallet transfer or other unimplemented domains (catalog entries for unimplemented actions stay clarification-only).
- No changes to RBAC policy or role definitions.

## Assumptions

- Phase 3 checkpoint commit 0b1043e is the baseline.
- Migrations 0019-0023 are applied.
- `cargo fmt --check`, `cargo check --workspace`, `cargo test --workspace` pass (72 backend + 8 finance DB + 2 dedup + 3 permission tests).
- Database reachable via DATABASE_URL.
- AI provider may be unavailable; native Rust parser and deterministic rules remain fallbacks.

## Security invariants (must hold after every task)

1. Authorization precedes idempotency claims and replay (command-level AND service-level).
2. Trusted actor identity (`session.authenticated_user_id` / platform user id) is never taken from AI output or payload.
3. Idempotency keys enforce actor ownership and payload fingerprint.
4. Stale claims recover safely (expiry-based).
5. Duplicate requests cannot duplicate financial transactions (row locks + status guards + idempotency).
6. Confirm and reverse operations are idempotent (keys completed after commit).
7. Inventory mutation paths enforce authorization and duplicate protection.
8. No regression in transaction atomicity or race handling.

## Architecture

```
Telegram update
  -> MessageLedger.claim (message-level dedup, unchanged)
  -> resolve/create AgentSession (server-derived identity)
  -> resolve language
  -> AiInterpreter.parse (primary) | NativeRustParser (fallback) | intent::classify
  -> NormalizedCommand
  -> command::validate
  -> authorization checkpoint (permissions::command_permission + resolve_role + require + log_authorization)  [fail-closed]
  -> if clarification_required: persist pending_command(status=clarification), reply question
  -> if requires_confirmation: persist pending_command(status=confirmation), reply prompt
  -> else: execute via CommandEngine.dispatch(cmd, session, actor)
        -> pending_commands insert (received)
        -> update status processing
        -> domain service call (trusted actor_user_id, operation_key)
        -> complete idempotency key (mutating financial)
        -> update pending_commands completed/failed with result
  -> update session context
  -> MessageLedger.complete
```

Trusted identity flow: platform user id -> `AgentSession.authenticated_user_id` -> `Actor` -> service method `actor_user_id`. The command payload is never consulted for identity.

## Tasks

### T1 — Prefactor: SessionService integration (vertical prefactor)
- Files: `yakassist-backend/src/message_processor.rs`, `yakassist-backend/src/state.rs` (no change needed), `yakassist-backend/src/session.rs` (no change).
- Add `sessions: SessionService` field to `BackendMessageProcessor`; initialize in `new`.
- In `process_message` (MessageProcessor impl), resolve session via `self.sessions.resolve(Channel::Telegram, &chat_id, &user_id, Some(lang))` after language resolution. Store in a local; pass into `process_inner` (change signature to accept `&AgentSession`).
- After successful processing, call `sessions.update_context(session.id, &ctx)` and `sessions.set_language` as appropriate.
- Update `ConversationContext` usage to read `session.context` as the source of recent turns (keep in-memory as cache).
- Done check: `cargo check --workspace` passes; existing 72 backend tests pass (session resolve may be exercised by new tests).

### T2 — Prefactor: CommandEngine skeleton + pending command service
- Files: new `yakassist-backend/src/command_engine.rs`; register module in `main.rs`; add to `BackendMessageProcessor` or keep as free functions with `&PgPool`.
- Define `CommandEngine { db, finance, memory, ... }` with `async fn dispatch(&self, cmd: &NormalizedCommand, session: &AgentSession, actor_role: Role, lang: Language) -> AppResult<StructuredResult>`.
- Implement pending command helpers: `create_pending`, `mark_processing`, `mark_completed`, `mark_failed` against `pending_commands` table, keyed by `idempotency_key` from `command::make_idempotency_key(user_id, "telegram", chat_id, message_id, &command::fingerprint(cmd))`.
- Implement idempotency replay: if a pending command with the same key is already completed, return its stored result without re-executing.
- Dispatch reads only `cmd.domain`/`cmd.action`; maps to existing handler logic (initially delegates to `BackendMessageProcessor` handler methods).
- Done check: `cargo check --workspace` passes.

### T3 — Vertical slice 1: read-only commands
- Files: `command_engine.rs`, `message_processor.rs`.
- Implement dispatch for: InventoryList, InventoryQuery, InventorySearch, InventoryMovements, InventoryValuation, InventoryInfo; ExpenseList, ExpenseSearch, ExpenseSummary; Help; GeneralChat; MemorySearch.
- Each delegates to existing read handlers; returns StructuredResult with message.
- Authorization via `command_permission` already enforced before dispatch (T4).
- Idempotency not required for read-only; message-level dedup covers retries.
- Done check: `cargo test --workspace` passes; manual smoke: "list inventory" returns same output as before.

### T4 — Authorization checkpoint in command path (security-critical)
- Files: `message_processor.rs`.
- After producing `NormalizedCommand` and before dispatch, resolve role from `session.authenticated_user_id`, call `permissions::command_permission(&cmd)`, `permissions::require(role, module, action, mutates)`. On denial log to `authorization_audit` with execution_mode "command_engine" and return unauthorized reply.
- On success log allowed.
- Fail-closed: any error returns unauthorized/generic failure; never execute.
- Remove reliance on `intent_permission` only after command path is primary; until then keep both but ensure command path's authz is the gate when command engine is used.
- Done check: unit tests for `command_permission` already exist; add tests asserting denied roles cannot execute mutating commands.

### T5 — Vertical slice 2: mutating inventory commands
- Files: `command_engine.rs`, `message_processor.rs`.
- Implement dispatch for CreateItem, StockIn, Adjust, Purchase, Sale, Issue, Return.
- Each calls FinanceService methods with `actor_user_id = session.authenticated_user_id` and `operation_key = Some(idempotency_key)`.
- CreateItem and StockIn should use `create_inventory_item` (no idempotency key param currently) — add optional `operation_key`? Current signature has none. Decision: inventory create does not have idempotency key support; rely on message-level dedup + row-level checks. To add duplicate protection without changing security code, use pending_commands idempotency (T2) to replay completed results instead of re-executing. This keeps finance code untouched for inventory create.
- For adjust/sale/purchase/issue/return, `record_inventory_transaction` has no operation_key param; use pending_commands replay (T2) to prevent duplicate execution. Do not add idempotency params to finance inventory methods (avoid security code changes).
- Done check: concurrent duplicate delivery does not double-apply stock (pending_commands replay + message-level dedup).

### T6 — Vertical slice 3: expense create with idempotency
- Files: `command_engine.rs`, `message_processor.rs`.
- Dispatch Expense Create calls `finance.create_transaction(actor_user_id, input, Some(idempotency_key))`. Already supported. Ensure fingerprint includes amount/currency/date/type/user (already in service).
- On claim returning existing ref, replay stored transaction (already in service).
- Complete key after creation (already in service).
- Done check: duplicate expense create returns same transaction reference.

### T7 — Vertical slice 4: confirm/reverse via callbacks
- Files: `message_processor.rs` callback handling.
- Wire `reverse_transaction`/`confirm_transaction` calls to pass `operation_key = Some(make_idempotency_key(...))` where a message id is available; otherwise None (status guards still protect).
- Already fixed completion in Phase 3 commit.
- Re-check authorization before execution (already present in callback path).
- Done check: concurrent reverse test still passes.

### T8 — Vertical slice 5: clarification + confirmation flows
- Files: `command_engine.rs`, `message_processor.rs`.
- When `cmd.clarification_required`, persist pending_command with question; reply question; store pending command id in session.
- When user answers, load pending command, merge answer into payload, re-validate, re-authorize, execute.
- When `cmd` requires confirmation (finance create defaults to draft + inline buttons; catalog `requires_confirmation_default` for wallet transfer), persist pending command; callback executes.
- Expired pending commands (confirmation_expires_at) are rejected.
- Done check: a clarification round-trip completes the command; expired pending command is rejected.

### T9 — Vertical slice 6: memory store/search
- Files: `command_engine.rs`.
- Dispatch MemoryStore/MemorySearch to MemoryService with trusted user_id.
- Done check: memory round-trip works.

### T10 — Closing gate
- Run `cargo fmt --check`, `cargo check --workspace`, `cargo test --workspace`.
- Add integration tests for command engine authorization (denied role cannot execute mutating command; trusted identity not overridable).
- Security review: verify all invariants above by code inspection + tests.
- Update Phase 4 checkpoint document.
- Done check: all tests pass; checkpoint document created.

## Review Focus (uncovered inputs)

1. AI interpreter returns a command with `user_id` in payload attempting to impersonate another user — must be ignored; engine uses session identity. Owning task: T4/T5.
2. Concurrent duplicate deliveries with same message id but different parsed payload — message-level dedup prevents second execution; pending_commands idempotency key prevents duplicate if first completed. Owning task: T2.
3. Stale pending command from a previous session — must be rejected or expired, not executed. Owning task: T8.
4. AI provider timeout/failure — must fall back to native parser then deterministic rules without losing authorization. Owning task: T3.
5. Command with unknown domain/action — `command::validate` rejects; engine returns failure, no execution. Owning task: T2.

## Dependencies

T1 -> T2 -> T3 -> T4 -> T5 -> T6 -> T7 -> T8 -> T9 -> T10
T4 may run in parallel with T3 (authz checkpoint independent of read-only dispatch).

## Files likely written

- yakassist-backend/src/command_engine.rs (new)
- yakassist-backend/src/main.rs (module registration)
- yakassist-backend/src/message_processor.rs (session integration, dispatch wiring)
- yakassist-backend/src/parsers/ai.rs (minor: ensure session identity not from payload)
- .hermes/plans/2026-11-28_phase4_checkpoint.md (new, at T10)

## Verification strategy

- Unit: command_permission mapping, validate required fields, fingerprint determinism.
- DB: idempotency replay returns existing ref; concurrent duplicate does not double-mutate; pending command expiry.
- Integration (if added): denied role receives unauthorized; trusted identity cannot be overridden.
- Outside judge: `cargo test --workspace` with DATABASE_URL set; manual Telegram smoke for at least one read and one mutate flow.

## Known limitations after Phase 4

- Wallet transfer remains confirmation-gated but may be unimplemented in services; returns clarification.
- No multi-tenant company scoping beyond user_id.
- Pending command expiry default 5 minutes (configurable later).
- AI interpreter quality depends on provider availability.

## Status

draft — awaiting acceptance before any code changes.

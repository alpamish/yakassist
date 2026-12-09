# Phase 4 Completion Roadmap

Date: 2026-11-29. Audit-only + planning document.

## A. Executive Summary

Phase 4 migration has completed T2 (baseline), T10 (security tests), T11 (audit), T12 (expense create), T12.1 (idempotency tests), T13 (confirm/cancel idempotency), T14 (inventory add/adjust), T15 (inventory sale/purchase), and T16 (transaction reversal).

Remaining tasks: T17 (memory store) and T18 (admin operations).

Security gaps remaining: pending-command expiry enforcement at callback level, permissive command_permission default for unknown actions, service-level role re-checks, failed-execution retry stuck-claim recovery.

## B. Task Status Matrix

| Task | Status | Evidence |
|---|---|---|
| T2 | Complete & verified | f5b013f, 72 tests |
| T10 | Complete & verified | 8b1ea8f, 9 tests |
| T11 | Complete & verified | c336215, audit doc |
| T12 | Complete & verified | 47ff818, 7 tests |
| T12.1 | Complete & verified | a595814, 4 tests |
| T13 | Complete & verified | 1958c59, 92 tests |
| T14 | Complete & verified | ab22c2c, 92 tests |
| T15 | Complete & verified | 1b1875f, 92 tests |
| T16 | Complete & verified | ae3f284 + 579e094, 92 tests |
| T17 | Not implemented | MemoryStore still legacy handler |
| T18 | Not implemented | No handlers for role assignment, exchange rate, account creation |

## C. Dependency Graph

```mermaid
graph TD
    T12[T12: ExpenseCreate] --> T13[T13: Confirm/Cancel]
    T12 --> T14[T14: Inv Add/Adjust]
    T14 --> T15[T15: Inv Sale/Purchase]
    T12 --> T16[T16: Reversal]
    T13 --> T17[T17: Memory Store]
    T13 --> T18[T18: Admin Ops]
    T16 --> T17
    T16 --> T18
```

## D. Implementation Sequence

1. T17 (Memory Store) — lowest risk, follows T12 pattern
2. T18 (Admin Ops) — needs handler exposure, medium risk

## E. Security Remediation Plan

| Gap | Task | Fix | Tests |
|---|---|---|---|
| Pending-command expiry | T17 or separate | Enforce confirmation_expires_at in callback path | Expired command test |
| Permissive unknown-action default | T17 | Change `_ => ("query", false)` to `_ => ("unknown", false)` with fail-closed | Unknown action test |
| Service-level auth | T18 | Add authz to service methods | Service authz tests |
| Failed execution stuck-claim | T17 | Release key on failure (already done in create_transaction) | Retry test |

## F. Per-Task Specifications

### T17 — Memory Store Migration

**Current behavior:** handle_memory_save creates memory record via MemoryService::create with trusted user_id. No idempotency (MemoryService::create has no operation_key param).

**Desired behavior:** Route MemoryStore through CommandEngine. MemoryService::create doesn't need operation_key — pending_commands replay handles dedup.

**Files to change:**
- message_processor.rs: add MemoryStore to migrated set
- command_engine.rs: add (Memory, Store) route calling memory.create
- parsers/mod.rs: already maps MemoryStore → (Memory, Store)

**Authorization:** command_permission maps Store → ("store", true). Memory module → "memory". ReadOnly denied.

**Tests:** authorized memory save, readonly denied, idempotent replay, audit row.

### T18 — Administrative Operations

**Current behavior:** assign_role, record_exchange_rate, create_account exist in services but have no handlers or intents.

**Desired behavior:** Add intents + handlers + CommandEngine routes for admin operations. These are service-only methods needing handler exposure.

**Files to change:**
- intent.rs: add AssignRole, RecordExchangeRate, CreateAccount intents
- parsers/mod.rs: map new intents
- permissions.rs: intent_permission + command_permission mappings
- message_processor.rs: add to migrated set (admin-only)
- command_engine.rs: add routes calling service methods
- Need admin role check (only Admin can execute)

**Authorization:** Admin-only. ReadOnly/Accountant/Operator denied.

**Tests:** admin can execute, non-admin denied, audit row.

## G. Shared Architecture Improvements

1. Fix command_permission unknown-action default (fail-closed)
2. Enforce pending-command expiry in callback path
3. Add service-level authz to record_exchange_rate and create_account (already in create_account)

## H. Final Phase 4 Acceptance Criteria

1. All business commands migrated or documented exceptions
2. All mutation entry points protected by CommandEngine
3. No unauthorized legacy mutation bypasses
4. Unknown actions fail closed
5. Pending-command expiry enforced
6. Operation-key handling reliable
7. Failed operations have safe recovery
8. User/session ownership enforced
9. Service authorization consistent
10. All regression and security tests pass
11. Full backend compilation succeeds
12. Final architecture documented

## I. Risk Register

| Risk | Severity | Task | Mitigation |
|---|---|---|---|
| Memory store has no idempotency | Low | T17 | pending_commands replay sufficient |
| Admin ops need new intents/parsers | Medium | T18 | Follow established pattern |
| command_permission permissive default | Medium | Shared fix | Change to fail-closed |
| Pending expiry not enforced | Medium | Shared fix | Enforce in callback path |
| Failed execution stuck claim | Medium | T17 | Release on failure (pattern from T12) |

## Recommended Next Task

T17 (Memory Store) — lowest risk, follows established T12 pattern exactly. Should be quick.<|end|>
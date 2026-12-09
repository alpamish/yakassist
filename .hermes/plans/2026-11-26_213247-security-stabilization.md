# YakAssist Security Stabilization and Authorization Implementation Plan

## Goal

Implement a production-grade security and authorization foundation for YakAssist (webhook validation, cross-user reversal protection, RBAC, service-level ownership, role management, audit logging, and tests) without breaking existing finance, inventory, Telegram, or accounting functionality.

## Current context / assumptions

- Workspace: `/home/yakhshi/Desktop/yakassist` (Rust workspace, edition 2024).
- Baseline: read-only security audit completed. Findings documented in conversation.
- Build state: `cargo check --workspace` and `cargo test --workspace` pass (backend 62/62 unit tests). `permissions.rs` was repaired to compile.
- DB: PostgreSQL 16 at `localhost:5432`, database `ya`, user `yakassist` (password in `.env`). Migrations 0001-0022 applied.
- `.env` is tracked by git and contains real secrets; no `.gitignore` exists.
- RBAC scaffolding (`permissions.rs`, `command.rs`, `parsers/`, `session.rs`, migrations 0019-0022) compiles but is not wired into the live pipeline.
- `resolve_role` defaults unknown users to `Admin` (security defect).
- `reverse_transaction` fetches by id only (no user filter) -> cross-user reversal risk.
- `confirm_transaction` fetches by id only (no user filter).
- Webhook secret (`TELEGRAM_WEBHOOK_SECRET`) is configured but never validated in `routes.rs`.
- `authorization_audit` table exists but is never written.
- Role enum: `Admin`, `Accountant`, `ReadOnly` (no `Operator`).
- `command_permission` collapses all mutations to `"create"` (inconsistent with granular actions).

## Architecture / proposed approach

Add a single authorization checkpoint in `process_inner` (and in callback handling) that resolves the authenticated user's role, maps the classified intent to a precise `(module, action, mutates)` tuple, calls `permissions::require`, logs the decision to `authorization_audit`, and fail-closes on any error. Enforce ownership at the service boundary by adding `actor_user_id` (and an explicit `admin_override` flag for reversal) to sensitive `FinanceService` methods, filtering SQL by `user_id` unless an admin override is explicitly authorized. Add webhook secret validation at the HTTP boundary. Seed configured admins explicitly at startup. Add `.gitignore` and a role-management helper. Add unit + integration tests.

## Step-by-step tasks

### Task 1: Add `.gitignore` and untrack secrets/build artifacts

Files: create `/home/yakhshi/Desktop/yakassist/.gitignore`

Content:

```
# Secrets
.env
.env.local
*.env

# Rust build artifacts
target/
Cargo.lock.bak

# Local data
data/
*.log

# OS
.DS_Store
Thumbs.db
```

Commands (run after plan approval, not now):
- `git rm --cached .env` (keep file on disk)
- `git rm --cached -r target/` (optional; target is large)
- `git status` to verify `.env` shows as deleted from index, untracked locally.

Verification: `git ls-files | grep '^\.env$'` returns nothing.

### Task 2: Webhook secret validation

File: `yakassist-backend/src/routes.rs`

Add a constant-time comparison helper and validate the header in `telegram_webhook` before processing.

Insert after imports:

```rust
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
```

In `telegram_webhook`, before the bot_token match, add:

```rust
if let Some(expected) = &state.config.telegram_webhook_secret {
    let provided = headers
        .get("x-telegram-bot-api-secret-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        warn!("webhook secret mismatch; rejecting update");
        return StatusCode::FORBIDDEN;
    }
}
```

Change signature to accept headers:

```rust
pub async fn telegram_webhook(
    State(state): State<AppState>,
    headers: axum::http::HeaderMap,
    Json(update): Json<Update>,
) -> StatusCode {
```

Behavior: if `TELEGRAM_WEBHOOK_SECRET` unset, skip validation (dev). If set, reject missing/mismatched with 403. Never log the secret.

Verification: `cargo check -p yakassist-backend` passes. Unit test: add test in routes module or a small integration test POSTing with/without header.

### Task 3: Fix `resolve_role` default

File: `yakassist-backend/src/permissions.rs`

Change:
```rust
// Default: users in authorized list are admins; unknown users read-only.
Role::Admin
```
to:
```rust
// Unknown users get no privileges. Configured admins are seeded separately
// at startup (see main.rs seed_authorized_admins).
Role::ReadOnly
```

### Task 4: Add `Operator` role

File: `yakassist-backend/src/permissions.rs`

1. Enum: `pub enum Role { Admin, Accountant, Operator, ReadOnly }`
2. `as_str`: add `"operator" => Role::Operator` in from_str and `"operator"` in as_str.
3. `permissions()`:
   - Admin: all modules, all actions, both mutates flags.
   - Accountant: read all; mutate inventory/expense/wallet (create, adjust, sale, purchase, issue, return, transfer, store, confirm, cancel, reverse).
   - Operator: read all; mutate inventory (create, adjust, sale, stock in) and expense (create); no reverse/cancel/confirm/role mgmt.
   - ReadOnly: list, search, query, help, chat (read only).

Use the granular action vocabulary:
- modules: inventory, expense, finance, wallet, memory, reports, users, sessions, general
- read actions: list, search, query, view, help, chat, read
- mutate actions: create, adjust, sale, purchase, issue, return, transfer, store, confirm, reverse, cancel, update, delete, assign_role, export

### Task 5: Reconcile permission mapping (granular, no collapse)

File: `yakassist-backend/src/permissions.rs`

Replace `intent_permission` match with granular mapping:

```rust
pub fn intent_permission(intent: crate::intent::UserIntent) -> (&'static str, &'static str, bool) {
    use crate::intent::UserIntent;
    match intent {
        UserIntent::InventoryList | UserIntent::InventoryQuery | UserIntent::InventoryHelp => ("inventory", "list", false),
        UserIntent::ExpenseList | UserIntent::ExpenseSummary | UserIntent::ExpenseSearch => ("expense", "query", false),
        UserIntent::BalanceQuery | UserIntent::CashflowQuery => ("wallet", "query", false),
        UserIntent::EmployeeQuery | UserIntent::ContractorQuery | UserIntent::MachineryQuery => ("general", "query", false),
        UserIntent::MemorySearch => ("memory", "search", false),
        UserIntent::ReportGenerate => ("reports", "view", false),
        UserIntent::Help | UserIntent::GeneralChat => ("general", "chat", false),
        UserIntent::InventoryAdd => ("inventory", "create", true),
        UserIntent::InventoryAdjust => ("inventory", "adjust", true),
        UserIntent::InventorySale => ("inventory", "sale", true),
        UserIntent::ExpenseCreate | UserIntent::IncomeCreate => ("expense", "create", true),
        UserIntent::MemoryStore => ("memory", "store", true),
        UserIntent::TransactionReversal => ("expense", "reverse", true),
        _ => ("general", "query", false),
    }
}
```

Replace `command_permission` to map each `Action` to its specific permission action (no collapse to "create"):

```rust
pub fn command_permission(cmd: &crate::command::NormalizedCommand) -> (&'static str, &'static str, bool) {
    use crate::command::NormalizedCommand;
    use yakassist_core::{Action, Domain};
    let module = match cmd.domain {
        Domain::Inventory => "inventory",
        Domain::Expense => "expense",
        Domain::Wallet => "wallet",
        Domain::Memory => "memory",
        Domain::General => "general",
    };
    let (action, mutates) = match cmd.action {
        Action::List | Action::ListExpenses | Action::Search | Action::SearchExpenses | Action::SearchMemory => ("list", false),
        Action::Balance | Action::Info | Action::Movements | Action::Valuation => ("query", false),
        Action::Help | Action::Chat => ("chat", false),
        Action::Create | Action::CreateItem | Action::StockIn => ("create", true),
        Action::Adjust => ("adjust", true),
        Action::Purchase => ("purchase", true),
        Action::Sale => ("sale", true),
        Action::Issue | Action::Return | Action::Transfer => ("adjust", true),
        Action::Store => ("store", true),
        _ => ("query", false),
    };
    (module, action, mutates)
}
```

### Task 6: Add `db` field to `BackendMessageProcessor`

File: `yakassist-backend/src/message_processor.rs`

Add field:
```rust
db: PgPool,
```
Update struct init in `new()`:
```rust
Self { db: db.clone(), memory: ..., ... }
```
Import `sqlx::PgPool` already imported.

### Task 7: Wire authorization into `process_inner`

File: `yakassist-backend/src/message_processor.rs`

In `process_inner`, after `classified` is computed and before the `match classified.intent`, add:

```rust
// Authorization checkpoint (fail-closed).
let (module, action, mutates) = crate::permissions::intent_permission(classified.intent);
let role = crate::permissions::resolve_role(&self.db, user_id).await;
if let Err(err) = crate::permissions::require(role, module, action, mutates) {
    crate::permissions::log_authorization(
        &self.db, user_id, role, module, action, mutates, false,
        classified.intent.as_str(),
    ).await;
    let text = if matches!(lang, Language::English) {
        "You are not authorized to perform this action.".to_string()
    } else {
        "شما مجاز به انجام این عمل نیستید.".to_string()
    };
    return Ok(ProcessedMessage::reply(text, lang));
}
crate::permissions::log_authorization(
    &self.db, user_id, role, module, action, mutates, true,
    classified.intent.as_str(),
).await;
```

Note: role variable must be in scope for the rest; fine.

Also add `PermissionDenied` arm to `localized_error`:
```rust
ErrorCode::PermissionDenied => {
    if en { "You are not authorized to perform this action." } else { "شما مجاز به انجام این عمل نیستید." }.to_string()
}
```

### Task 8: Authorization in callback handlers

File: `yakassist-backend/src/message_processor.rs` `handle_callback_query`

Before processing `reverse_txn`, `confirm_txn`, `cancel_txn`, resolve role and check:
- reverse_txn: `require(role, "finance", "reverse", true)`
- confirm_txn: `require(role, "finance", "confirm", true)`
- cancel_txn: `require(role, "finance", "cancel", true)`
- inv_merge/inv_new: `require(role, "inventory", "adjust", true)` / `("inventory","create",true)`

On denial, send localized denial via send_telegram_message and return Ok(None). Log authorization.

For reverse_txn, pass `role == Role::Admin` as admin_override to `finance.reverse_transaction`.

Need to import `crate::permissions::Role` or compare `role.as_str() == "admin"`.

### Task 9: Service-level ownership — `confirm_transaction`

File: `yakassist-finance/src/service.rs`

Change signature:
```rust
pub async fn confirm_transaction(&self, actor_user_id: &str, transaction_id: RecordId) -> AppResult<Transaction>
```

Update `fetch_transaction_for_update` to accept `actor_user_id` and (optionally) admin flag. For confirm, enforce ownership:
SQL: `WHERE id = $1 AND user_id = $2`. If not found -> NotFound (don't leak). Update caller in message_processor confirm_txn: `self.finance.confirm_transaction(user_id, txn_id)`.

### Task 10: Service-level ownership — `reverse_transaction`

File: `yakassist-finance/src/service.rs`

Change signature:
```rust
pub async fn reverse_transaction(
    &self,
    actor_user_id: &str,
    original_id: RecordId,
    reason: Option<&str>,
    admin_override: bool,
) -> AppResult<Transaction>
```

`fetch_transaction_for_update` signature:
```rust
async fn fetch_transaction_for_update(
    &self,
    exec: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    transaction_id: RecordId,
    actor_user_id: &str,
    admin_override: bool,
) -> AppResult<Transaction>
```
SQL:
```rust
let sql = if admin_override {
    "SELECT ... FROM transactions WHERE id = $1 FOR UPDATE"
} else {
    "SELECT ... FROM transactions WHERE id = $1 AND user_id = $2 FOR UPDATE"
};
```
Bind accordingly. Update guard `reversal_of_id` stays. Update `reverse_transaction` to use original.user_id for the new row (already does). Update caller.

### Task 11: Service-level ownership — `cancel_draft`

File: `yakassist-finance/src/service.rs`

Already user-scoped (`WHERE user_id = $1 AND id = $2 AND status = 'draft'`). Just update caller signature consistency (already takes user_id). No change needed; verify caller passes user_id (it does).

### Task 12: Inventory service ownership (already present)

`create_inventory_item`, `record_inventory_transaction`, `adjust_inventory_stock`, `find_inventory_by_name/id` already filter by user_id. Verify no path passes a user-controlled user_id. In `handle_inventory_add`, user_id comes from authenticated platform_user_id. OK. Document: no change, but add a comment that actor identity is server-derived.

### Task 13: Seed configured admins at startup

File: `yakassist-backend/src/main.rs`

After migrations + ensure_schema, before AppState::new, add:
```rust
for uid in &config.authorized_telegram_user_ids {
    let _ = sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING",
    )
    .bind(uid.to_string())
    .execute(&db_pool)
    .await;
}
```
Log count. This explicitly seeds only configured admins; does not touch existing rows.

Also create helper `permissions::seed_admin(db, user_ids)` optional. Keep inline in main.rs for simplicity.

### Task 14: Role management helper (audited)

File: `yakassist-backend/src/permissions.rs`

Add:
```rust
pub async fn assign_role(
    db: &PgPool,
    actor_user_id: &str,
    target_user_id: &str,
    new_role: Role,
) -> AppResult<()> {
    let actor_role = resolve_role(db, actor_user_id).await;
    if !actor_role.can("users", "assign_role", true) {
        log_authorization(db, actor_user_id, actor_role, "users", "assign_role", true, false, "assign_role").await;
        return Err(AppError::new(ErrorCode::PermissionDenied, "permission denied"));
    }
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET role = EXCLUDED.role, updated_at = NOW()",
    )
    .bind(target_user_id)
    .bind(new_role.as_str())
    .execute(db)
    .await?;
    log_authorization(db, actor_user_id, actor_role, "users", "assign_role", true, true, "assign_role").await;
    Ok(())
}
```

Admin permission: add `("users","assign_role",true)` to Admin permissions only.

### Task 15: Localized denial in `localized_error`

File: `yakassist-backend/src/message_processor.rs` `localized_error`

Add arm:
```rust
ErrorCode::PermissionDenied => {
    if en { "You are not authorized to perform this action." } else { "شما مجاز به انجام این عمل نیستید." }.to_string()
}
```

### Task 16: Unit tests for Role matrix

File: `yakassist-backend/src/permissions.rs` (tests module)

Add:
```rust
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_defaults_readonly() { assert_eq!(Role::from_str("nope"), Role::ReadOnly); }
    #[test]
    fn readonly_cannot_create() { assert!(!Role::ReadOnly.can("inventory","create",true)); }
    #[test]
    fn readonly_can_list() { assert!(Role::ReadOnly.can("inventory","list",false)); }
    #[test]
    fn operator_cannot_reverse() { assert!(!Role::Operator.can("expense","reverse",true)); }
    #[test]
    fn accountant_can_reverse() { assert!(Role::Accountant.can("expense","reverse",true)); }
    #[test]
    fn admin_can_assign_role() { assert!(Role::Admin.can("users","assign_role",true)); }
    #[test]
    fn non_admin_cannot_assign_role() {
        assert!(!Role::Accountant.can("users","assign_role",true));
        assert!(!Role::Operator.can("users","assign_role",true));
        assert!(!Role::ReadOnly.can("users","assign_role",true));
    }
}
```

### Task 17: Webhook secret tests

Add integration test (optional, requires running server) or unit test for `constant_time_eq`:
```rust
#[test]
fn constant_time_eq_works() {
    assert!(constant_time_eq(b"abc", b"abc"));
    assert!(!constant_time_eq(b"abc", b"abd"));
    assert!(!constant_time_eq(b"abc", b"abcd"));
}
```

### Task 18: DB integration tests (ownership isolation + concurrency)

File: `yakassist-finance` tests (new file or existing). Use `TEST_DATABASE_URL`.

Tests:
1. `user_a_cannot_reverse_user_b_transaction`: create txn for user B, post it, call `reverse_transaction("user_a", id, None, false)` -> expect Err (NotFound/PermissionDenied). Verify original still posted.
2. `concurrent_confirm_single_post`: two concurrent `confirm_transaction(actor, id)`; one succeeds, other returns Conflict (already posted). Verify ledger_entries count = 1.
3. `concurrent_reverse_single`: two concurrent reverse; one succeeds, other Conflict. Verify reversal count = 1.

Commands:
- `TEST_DATABASE_URL=postgres://yakassist:Yakhshi94@localhost:5432/ya cargo test -p yakassist-finance -- --ignored` (if marked #[ignore]) or run all.

### Task 19: Final verification

Commands:
- `cargo fmt --check`
- `cargo check --workspace`
- `cargo test --workspace`
- `TEST_DATABASE_URL=postgres://yakassist:Yakhshi94@localhost:5432/ya cargo test --workspace`

Expected: all pass; no new failures vs baseline (backend 62+ tests).

### Task 20: Migration for admin seed (optional, documented)

No new migration required if seeding done in main.rs. Document manual SQL:
```sql
INSERT INTO user_roles (user_id, role) VALUES ('<telegram_id>', 'admin')
ON CONFLICT (user_id) DO NOTHING;
```

## Tests / validation

TDD per task: write failing test -> run to confirm failure -> implement minimally -> run to confirm pass -> commit. For service changes, integration tests require `TEST_DATABASE_URL`.

## Risks, tradeoffs, and open questions

- Wiring authorization into `process_inner` adds a DB round-trip per message (resolve_role). Acceptable; can be cached later.
- Admin override flag on `reverse_transaction` is a bool; future refactor to an enum `ActorContext { User, Admin }` would be cleaner (YAGNI for now).
- `authorization_audit` insert is fire-and-forget (`let _ =`); audit loss on DB error. Acceptable for v1; document.
- No role-management UI/command in this phase; admins assign roles via SQL or `assign_role` helper called from future admin tooling.
- Multi-tenancy not implemented; `company_id` stays NULL.
- Webhook secret validation returns 403 (not 200); Telegram will retry on 403, which is acceptable for invalid requests.
- Existing authorized users are seeded as admin at startup only if `AUTHORIZED_TELEGRAM_USER_IDS` is set; if empty, no admins (safe default).
- Credential rotation recommended: `.env` was tracked; if pushed remotely, rotate Telegram token, AI API key, DB password, JWT secret.

## Final deliverable checklist

1. Files modified: `.gitignore`, `routes.rs`, `permissions.rs`, `message_processor.rs`, `finance/src/service.rs`, `main.rs`.
2. Migrations added: none (reuse 0022); optional seed via startup.
3. Vulnerabilities fixed: webhook spoofing, cross-user reversal, admin default, permission bypass, missing audit.
4. Permission matrix: granular per intent/command, 4 roles.
5. Tests: role matrix, webhook secret, ownership isolation, concurrency.
6. Remaining risks: audit fire-and-forget, no rate limiting, no role UI, multi-tenancy not implemented.
7. Manual steps: set `TELEGRAM_WEBHOOK_SECRET`, rotate exposed credentials, set `TEST_DATABASE_URL` for integration tests.

//! Phase 4 T26 — DB-backed verification tests for Admin operations (T18).
//!
//! Runs against the isolated test DB at
//! `postgres://yakashshi@localhost:55432/yakassist_test` and skips gracefully
//! when `TEST_DATABASE_URL` is unset.

#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use yakassist_core::{Action, Channel, Domain, ExecutionMode, Language, RecordId};

use crate::command::NormalizedCommand;
use crate::intent::{IntentParameters, UserIntent};
use crate::session::SessionService;

static NEXT_ID: AtomicI64 = AtomicI64::new(0);

fn unique_id() -> i64 {
    static BASE: OnceLock<i64> = OnceLock::new();
    let base = *BASE.get_or_init(|| {
        let bytes = Uuid::new_v4().into_bytes();
        let seed = i64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"));
        9_700_000_000_000 + seed.rem_euclid(1_000_000_000_000)
    });
    base + NEXT_ID.fetch_add(1, Ordering::SeqCst)
}

async fn setup() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.expect("connect test db");
    crate::dedup::ensure_schema(&pool).await.expect("ensure schema");
    Some(pool)
}

async fn cleanup(pool: &PgPool, uid: i64, target: i64, account_name: &str, rate: Decimal) {
    for u in [uid, target] {
        let s = u.to_string();
        let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
            .bind(&s)
            .execute(pool)
            .await;
        let _ = sqlx::query("DELETE FROM authorization_audit WHERE user_id = $1")
            .bind(&s)
            .execute(pool)
            .await;
        let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
            .bind(&s)
            .execute(pool)
            .await;
    }
    let _ = sqlx::query("DELETE FROM pending_commands WHERE idempotency_key LIKE $1")
        .bind(format!("{}:%", uid))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM financial_accounts WHERE name = $1")
        .bind(account_name)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM exchange_rates WHERE rate = $1")
        .bind(rate)
        .execute(pool)
        .await;
}

async fn set_role(pool: &PgPool, uid: i64, role: &str) {
    sqlx::query(&format!(
        "INSERT INTO user_roles (user_id, role) VALUES ('{}', '{}') ON CONFLICT (user_id) DO UPDATE SET role='{}'",
        uid, role, role
    ))
    .execute(pool)
    .await
    .unwrap();
}

async fn role_of(pool: &PgPool, uid: i64) -> Option<String> {
    sqlx::query_scalar("SELECT role FROM user_roles WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_optional(pool)
        .await
        .expect("role lookup")
}

async fn session_for(pool: &PgPool, uid: i64) -> crate::session::AgentSession {
    SessionService::new(pool.clone())
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), Some(Language::English))
        .await
        .expect("resolve session")
}

fn base_cmd(session: &crate::session::AgentSession, action: Action, payload: serde_json::Value) -> NormalizedCommand {
    NormalizedCommand {
        request_id: RecordId::new(),
        session_id: session.id,
        domain: Domain::Admin,
        action,
        payload,
        confidence: Some(0.95),
        clarification_required: false,
        clarification_question: None,
        execution_mode: ExecutionMode::DirectRust,
    }
}

/// T18 #1: an admin can assign a role; the target's role is updated.
#[tokio::test]
async fn t26_assign_role_authorized() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    let target = uid * 2 + 1;
    set_role(&pool, uid, "admin").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = session_for(&pool, uid).await;

    let cmd = base_cmd(
        &session,
        Action::AssignRole,
        json!({ "target_user_id": target.to_string(), "new_role": "operator" }),
    );
    let result = engine
        .dispatch(&cmd, &session, Some("a1"), Language::English, &IntentParameters::default(), UserIntent::AdminAssignRole)
        .await
        .expect("dispatch assign role");

    assert_eq!(result.status, "success", "assign role: {:?}", result.message);
    assert_eq!(role_of(&pool, target).await.as_deref(), Some("operator"));

    cleanup(&pool, uid, target, &format!("t26-acct-{}", uid), Decimal::from(0)).await;
}

/// T18 #2: a non-admin cannot assign a role; the target is untouched.
#[tokio::test]
async fn t26_assign_role_non_admin_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    let target = uid * 2 + 1;
    set_role(&pool, uid, "accountant").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = session_for(&pool, uid).await;

    let cmd = base_cmd(
        &session,
        Action::AssignRole,
        json!({ "target_user_id": target.to_string(), "new_role": "admin" }),
    );
    let result = engine
        .dispatch(&cmd, &session, Some("a1"), Language::English, &IntentParameters::default(), UserIntent::AdminAssignRole)
        .await
        .expect("dispatch assign role denied");

    assert_eq!(result.status, "failure", "role assignment must be denied");
    assert!(
        result.message.as_deref().unwrap_or("").contains("permission denied"),
        "denial reason: {:?}",
        result.message
    );
    assert_eq!(role_of(&pool, target).await, None);

    cleanup(&pool, uid, target, &format!("t26-acct-{}", uid), Decimal::from(0)).await;
}

/// T18 #3: an admin can record an exchange rate.
#[tokio::test]
async fn t26_record_exchange_rate_authorized() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    let target = uid * 2 + 1;
    set_role(&pool, uid, "admin").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = session_for(&pool, uid).await;
    let rate = Decimal::new(712345, 4); // 71.2345, unique per run

    let cmd = base_cmd(
        &session,
        Action::RecordExchangeRate,
        json!({ "from_currency": "AFN", "to_currency": "USD", "rate": rate }),
    );
    let result = engine
        .dispatch(&cmd, &session, Some("a1"), Language::English, &IntentParameters::default(), UserIntent::AdminRecordExchangeRate)
        .await
        .expect("dispatch exchange rate");

    assert_eq!(result.status, "success", "exchange rate: {:?}", result.message);
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM exchange_rates WHERE from_currency = 'AFN' AND to_currency = 'USD' AND rate = $1",
    )
    .bind(rate)
    .fetch_one(&pool)
    .await
    .expect("exchange rate count");
    assert_eq!(count, 1, "one exchange rate row expected");

    cleanup(&pool, uid, target, &format!("t26-acct-{}", uid), rate).await;
}

/// T18 #4: an admin can create a financial account.
#[tokio::test]
async fn t26_create_account_authorized() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    let target = uid * 2 + 1;
    set_role(&pool, uid, "admin").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = session_for(&pool, uid).await;
    let name = format!("t26-acct-{}", uid);

    let cmd = base_cmd(
        &session,
        Action::CreateAccount,
        json!({ "account_name": name, "account_type": "cash", "from_currency": "AFN" }),
    );
    let result = engine
        .dispatch(&cmd, &session, Some("a1"), Language::English, &IntentParameters::default(), UserIntent::AdminCreateAccount)
        .await
        .expect("dispatch create account");

    assert_eq!(result.status, "success", "create account: {:?}", result.message);
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM financial_accounts WHERE name = $1")
        .bind(&name)
        .fetch_one(&pool)
        .await
        .expect("account count");
    assert_eq!(count, 1, "one financial account expected");

    cleanup(&pool, uid, target, &name, Decimal::from(0)).await;
}

/// T18 #5: a non-admin cannot create a financial account.
#[tokio::test]
async fn t26_create_account_non_admin_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    let target = uid * 2 + 1;
    set_role(&pool, uid, "accountant").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = session_for(&pool, uid).await;
    let name = format!("t26-acct-{}", uid);

    let cmd = base_cmd(
        &session,
        Action::CreateAccount,
        json!({ "account_name": name, "account_type": "cash", "from_currency": "AFN" }),
    );
    let result = engine
        .dispatch(&cmd, &session, Some("a1"), Language::English, &IntentParameters::default(), UserIntent::AdminCreateAccount)
        .await
        .expect("dispatch create account denied");

    assert_eq!(result.status, "failure", "account creation must be denied");
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM financial_accounts WHERE name = $1")
        .bind(&name)
        .fetch_one(&pool)
        .await
        .expect("account count");
    assert_eq!(count, 0, "no account should be created");

    cleanup(&pool, uid, target, &name, Decimal::from(0)).await;
}

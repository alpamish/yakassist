//! Phase 6 T29 — DB-backed service-level authorization tests.
//!
//! Proves that service-level admin operations (exchange rate, account creation,
//! role assignment) enforce RBAC: admin allowed, non-admin denied at the
//! service layer (defense-in-depth, matching the command-engine gate).
//!
//! Runs against the isolated test DB at
//! `postgres://yakashshi@localhost:55432/yakassist_test` and skips gracefully
//! when `TEST_DATABASE_URL` is unset.

#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;
use yakassist_core::{Currency, RecordId};
use yakassist_finance::FinanceService;

use crate::permissions::{assign_role, resolve_role, Role};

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

async fn cleanup(pool: &PgPool, uids: &[i64]) {
    for uid in uids {
        let s = uid.to_string();
        // recorded_by is NULL for these rows, so clean by source too.
        let _ = sqlx::query("DELETE FROM exchange_rates WHERE source = 't29-test'")
            .execute(pool)
            .await;
        let _ = sqlx::query("DELETE FROM exchange_rates WHERE recorded_by = $1")
            .bind(&s)
            .execute(pool)
            .await;
        let _ = sqlx::query("DELETE FROM financial_accounts WHERE name LIKE $1")
            .bind(format!("t29-%{}", uid))
            .execute(pool)
            .await;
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
}

async fn set_role(pool: &PgPool, uid: i64, role: Role) {
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, $2) ON CONFLICT (user_id) DO UPDATE SET role = $2",
    )
    .bind(uid.to_string())
    .bind(role.as_str())
    .execute(pool)
    .await
    .unwrap();
}

/// T29 #1: admin can record an exchange rate; non-admin (accountant) is denied.
#[tokio::test]
async fn t29_exchange_rate_admin_allowed_non_admin_denied() {
    let Some(pool) = setup().await else { return; };
    // Clean residual state from any previous panicked run so the count
    // assertion starts from zero regardless of test execution order.
    let _ = sqlx::query("DELETE FROM exchange_rates WHERE source = 't29-test'")
        .execute(&pool)
        .await;
    let admin = unique_id();
    let acct = unique_id() + 1;
    set_role(&pool, admin, Role::Admin).await;
    set_role(&pool, acct, Role::Accountant).await;
    let svc = FinanceService::new(pool.clone());
    let today = NaiveDate::from_ymd_opt(2026, 12, 7).expect("date");

    // Admin is allowed.
    let er = svc
        .record_exchange_rate(
            &admin.to_string(),
            Currency::AFN,
            Currency::USD,
            Decimal::new(71234, 4),
            Some("t29-test"),
            today,
            "mid",
        )
        .await;
    assert!(er.is_ok(), "admin exchange rate: {:?}", er.err());

    // Accountant is denied ("admin" module required).
    let er2 = svc
        .record_exchange_rate(
            &acct.to_string(),
            Currency::AFN,
            Currency::USD,
            Decimal::new(71235, 4),
            Some("t29-test"),
            today,
            "mid",
        )
        .await;
    assert!(er2.is_err(), "accountant exchange rate should be denied");

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM exchange_rates WHERE source = 't29-test'",
    )
    .fetch_one(&pool)
    .await
    .expect("exchange rate count");
    assert_eq!(count, 1, "only the admin rate should be recorded");

    cleanup(&pool, &[admin, acct]).await;
}

/// T29 #2: admin can create a financial account; read_only is denied.
#[tokio::test]
async fn t29_create_account_admin_allowed_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let admin = unique_id();
    let ro = unique_id() + 1;
    set_role(&pool, admin, Role::Admin).await;
    set_role(&pool, ro, Role::ReadOnly).await;
    let svc = FinanceService::new(pool.clone());
    let name = format!("t29-acct-{}", admin);

    let acct = svc
        .create_account(&admin.to_string(), &name, None, "cash", Currency::AFN)
        .await;
    assert!(acct.is_ok(), "admin create account: {:?}", acct.err());

    let acct2 = svc
        .create_account(&ro.to_string(), &format!("t29-acct-{}", ro), None, "cash", Currency::AFN)
        .await;
    assert!(acct2.is_err(), "read_only create account should be denied");

    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM financial_accounts WHERE name = $1")
        .bind(&name)
        .fetch_one(&pool)
        .await
        .expect("account count");
    assert_eq!(count, 1, "only the admin account should exist");

    cleanup(&pool, &[admin, ro]).await;
}

/// T29 #3: admin can assign a role; operator is denied. The target's role is
/// updated only when the actor is admin.
#[tokio::test]
async fn t29_assign_role_admin_allowed_operator_denied() {
    let Some(pool) = setup().await else { return; };
    let admin = unique_id();
    let oper = unique_id() + 1;
    let target = unique_id() + 2;
    set_role(&pool, admin, Role::Admin).await;
    set_role(&pool, oper, Role::Operator).await;
    set_role(&pool, target, Role::ReadOnly).await;

    // Admin assigns operator role to target.
    let res = assign_role(&pool, &admin.to_string(), &target.to_string(), Role::Operator).await;
    assert!(res.is_ok(), "admin assign role: {:?}", res.err());
    assert_eq!(
        resolve_role(&pool, &target.to_string()).await,
        Role::Operator,
        "target role should be operator"
    );

    // Operator attempts to assign admin role to another user; denied.
    let res2 = assign_role(&pool, &oper.to_string(), &target.to_string(), Role::Admin).await;
    assert!(res2.is_err(), "operator assign role should be denied");
    assert_eq!(
        resolve_role(&pool, &target.to_string()).await,
        Role::Operator,
        "target role must remain operator after denied attempt"
    );

    cleanup(&pool, &[admin, oper, target]).await;
}

/// T29 #4: resolve_role defaults to ReadOnly when no role row exists.
#[tokio::test]
async fn t29_resolve_role_defaults_readonly() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    // Defensive: remove any residual role for this uid from a previous run.
    let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(uid.to_string())
        .execute(&pool)
        .await;
    assert_eq!(
        resolve_role(&pool, &uid.to_string()).await,
        Role::ReadOnly,
        "user with no role row defaults to read_only"
    );
    cleanup(&pool, &[uid]).await;
}

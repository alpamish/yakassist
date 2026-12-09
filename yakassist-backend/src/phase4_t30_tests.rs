//! Phase 6 T30 — DB-backed verification tests for routing `inv_merge`/`inv_new`
//! inventory callbacks through the CommandEngine.
//!
//! Confirms that inventory merge (adjust stock) and new-item creation callbacks
//! go through the CommandEngine: they get engine idempotency (a pending_command
//! row is created), RBAC is enforced, and repeated taps do not double-apply.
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
use yakassist_core::{Language, RecordId};

use crate::message_processor::BackendMessageProcessor;
use yakassist_ai::CloudProvider;
use yakassist_messaging::MessageProcessor;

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

async fn cleanup(pool: &PgPool, uid: i64) {
    let u = uid.to_string();
    let _ = sqlx::query("DELETE FROM processed_messages WHERE platform_chat_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM pending_commands WHERE idempotency_key LIKE $1")
        .bind(format!("{}:%", uid))
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM authorization_audit WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM inventory_movements WHERE inventory_item_id IN (SELECT id FROM inventory_items WHERE user_id = $1)")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM inventory_items WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
}

async fn seed_item(pool: &PgPool, uid: i64, name: &str, stock: Decimal) -> Uuid {
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO inventory_items (user_id, name, unit, current_stock, min_stock_level, currency, status)\n         VALUES ($1, $2, 'piece', $3, 0, 'AFN', 'active') RETURNING id",
    )
    .bind(uid.to_string())
    .bind(name)
    .bind(stock)
    .fetch_one(pool)
    .await
    .expect("seed inventory item");
    row.0
}

async fn item_stock(pool: &PgPool, uid: i64, name: &str) -> Decimal {
    sqlx::query_scalar("SELECT current_stock FROM inventory_items WHERE user_id = $1 AND name = $2")
        .bind(uid.to_string())
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("item stock")
}

async fn item_count(pool: &PgPool, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM inventory_items WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(pool)
        .await
        .expect("item count")
}

async fn pending_count(pool: &PgPool, uid: i64) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM pending_commands WHERE idempotency_key LIKE $1")
        .bind(format!("{}:%", uid))
        .fetch_one(pool)
        .await
        .expect("pending count")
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

/// Helper to run a callback and capture the reply text.
async fn run_callback(
    proc: &BackendMessageProcessor,
    uid: i64,
    chat_id: i64,
    source_message_id: Option<i32>,
    data: &str,
) {
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        chat_id,
        source_message_id,
        data,
        "fake_token",
        Language::English,
    )
    .await
    .expect("callback");
}

/// T30 #1: `inv_merge` increases stock via the engine and creates a pending_command row.
#[tokio::test]
async fn t30_inv_merge_increases_stock_via_engine() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let item_id = seed_item(&pool, uid, "Merge Item", Decimal::new(10, 0)).await;
    let before = item_stock(&pool, uid, "Merge Item").await;
    let before_pending = pending_count(&pool, uid).await;

    run_callback(
        &proc, uid, uid, Some(1),
        &format!("inv_merge:{}:5", item_id),
    ).await;

    let after = item_stock(&pool, uid, "Merge Item").await;
    let after_pending = pending_count(&pool, uid).await;

    assert_eq!(after, before + Decimal::new(5, 0), "stock should increase by 5");
    assert!(after_pending > before_pending, "a pending_command row should exist for the engine");

    cleanup(&pool, uid).await;
}

/// T30 #2: `inv_merge` repeated tap is idempotent — stock increases only once.
#[tokio::test]
async fn t30_inv_merge_repeated_tap_idempotent() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let item_id = seed_item(&pool, uid, "Idempotent Item", Decimal::new(10, 0)).await;
    let before = item_stock(&pool, uid, "Idempotent Item").await;
    let data = format!("inv_merge:{}:5", item_id);

    run_callback(&proc, uid, uid, Some(1), &data).await;
    run_callback(&proc, uid, uid, Some(1), &data).await;
    run_callback(&proc, uid, uid, Some(1), &data).await;

    let after = item_stock(&pool, uid, "Idempotent Item").await;
    assert_eq!(after, before + Decimal::new(5, 0), "stock should increase exactly once");

    cleanup(&pool, uid).await;
}

/// T30 #3: `inv_new` creates a new item via the engine.
#[tokio::test]
async fn t30_inv_new_creates_item_via_engine() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let item_id = seed_item(&pool, uid, "Template Item", Decimal::new(10, 0)).await;
    let before = item_count(&pool, uid).await;

    run_callback(
        &proc, uid, uid, Some(1),
        &format!("inv_new:{}:7", item_id),
    ).await;

    let after = item_count(&pool, uid).await;
    assert_eq!(after, before + 1, "a new item should be created");

    cleanup(&pool, uid).await;
}

/// T30 #4: read-only user is denied for `inv_merge` via the engine.
#[tokio::test]
async fn t30_inv_merge_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "read_only").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let item_id = seed_item(&pool, uid, "Denied Item", Decimal::new(10, 0)).await;
    let before = item_stock(&pool, uid, "Denied Item").await;

    run_callback(
        &proc, uid, uid, Some(1),
        &format!("inv_merge:{}:5", item_id),
    ).await;

    let after = item_stock(&pool, uid, "Denied Item").await;
    assert_eq!(after, before, "stock must not change for a read-only user");

    cleanup(&pool, uid).await;
}

/// T30 #5: `inv_merge` with a missing source message id is rejected (fail-closed).
#[tokio::test]
async fn t30_inv_merge_no_source_message_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let item_id = seed_item(&pool, uid, "Nosrc Item", Decimal::new(10, 0)).await;
    let before = item_stock(&pool, uid, "Nosrc Item").await;

    run_callback(&proc, uid, uid, None, &format!("inv_merge:{}:5", item_id)).await;

    let after = item_stock(&pool, uid, "Nosrc Item").await;
    assert_eq!(after, before, "stock must not change without a source message id");

    cleanup(&pool, uid).await;
}

/// T30 #6: `is_confirmation_expired` / expiry helper remains correct (re-exported unit check).
#[test]
fn t30_expiry_helper_correct() {
    let now = chrono::Utc::now();
    let fresh = now - chrono::Duration::minutes(5);
    let stale = now - chrono::Duration::minutes(40);

    assert!(
        !crate::message_processor::is_confirmation_expired(
            Some(fresh), now, crate::message_processor::CONFIRMATION_WINDOW_MINUTES
        ),
        "5 minutes old is not expired"
    );
    assert!(
        crate::message_processor::is_confirmation_expired(
            Some(stale), now, crate::message_processor::CONFIRMATION_WINDOW_MINUTES
        ),
        "40 minutes old is expired"
    );
}

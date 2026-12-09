//! Phase 4 T22 — DB-backed verification tests for Inventory Add/Adjust (T14).
//!
//! These tests run against the isolated test DB at
//! `postgres://yakashshi@localhost:55432/yakassist_test` and skip gracefully
//! when `TEST_DATABASE_URL` is unset.

#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use rust_decimal::Decimal;
use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use yakassist_ai::CloudProvider;
use yakassist_core::{Language, RecordId};
use yakassist_finance::models::CreateTransaction;

use crate::command::payload_decimal;
use crate::intent::normalize_unit_token;
use crate::message_processor::BackendMessageProcessor;
use yakassist_messaging::MessageProcessor;

static NEXT_ID: AtomicI64 = AtomicI64::new(0);

/// Per-process base so ids never collide with rows left by an earlier run.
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
    let _ = sqlx::query("DELETE FROM transactions WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM idempotency_keys WHERE user_id = $1")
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

/// Insert an inventory row directly so tests control stock and history
/// independently of the text parser.
async fn seed_item(pool: &PgPool, uid: i64, name: &str, unit: &str, stock: Decimal) -> Uuid {
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO inventory_items (user_id, name, unit, current_stock, min_stock_level, currency, status)\n         VALUES ($1, $2, $3, $4, 0, 'AFN', 'active') RETURNING id",
    )
    .bind(uid.to_string())
    .bind(name)
    .bind(unit)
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

fn role_sql(role: &str, uid: i64) -> String {
    format!(
        "INSERT INTO user_roles (user_id, role) VALUES ('{}', '{}') ON CONFLICT (user_id) DO UPDATE SET role='{}'",
        uid, role, role
    )
}

/// Assert an item exists and has the given active status.
async fn assert_active(pool: &PgPool, uid: i64, name: &str) {
    let status: String = sqlx::query_scalar("SELECT status FROM inventory_items WHERE user_id = $1 AND name = $2")
        .bind(uid.to_string())
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("status");
    assert_eq!(status, "active", "item should be active");
}

/// T14 #1: authorized admin can add a new inventory item via the text pipeline.
#[tokio::test]
async fn t22_inventory_add_authorized_creates_item() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    // Add without prices → price prompt.
    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 10 bags of Cement",
            Some(Language::English),
        )
        .await
        .expect("add");
    assert!(reply.text.contains("Do you want to add the price"));

    // Answer the price prompt.
    let answer = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "cost 8000, sell 9500",
            Some(Language::English),
        )
        .await
        .expect("price answer");
    assert!(answer.text.contains("8,000") && answer.text.contains("9,500"));

    let stock: Decimal = item_stock(&pool, uid, "Cement").await;
    assert_eq!(stock, Decimal::from(10));
    assert_active(&pool, uid, "Cement").await;

    cleanup(&pool, uid).await;
}

/// T14 #2: read-only user cannot add an item (no mutation, no pending row).
#[tokio::test]
async fn t22_inventory_add_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("read_only", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 10 bags of Cement",
            Some(Language::English),
        )
        .await
        .expect("add readonly");
    assert!(
        reply.text.contains("not authorized"),
        "should deny read-only: {}",
        reply.text
    );

    let stock: Option<Decimal> = sqlx::query_scalar(
        "SELECT current_stock FROM inventory_items WHERE user_id = $1 AND name = $2",
    )
    .bind(uid.to_string())
    .bind("Cement")
    .fetch_optional(&pool)
    .await
    .expect("fetch stock");
    assert!(stock.is_none(), "read-only must not create item");

    cleanup(&pool, uid).await;
}

/// T14 #3: inventory add is idempotent on duplicate delivery (same message id).
#[tokio::test]
async fn t22_inventory_add_idempotent_replay() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    // First delivery adds the item.
    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 4 bags of Steel Beam",
            Some(Language::English),
        )
        .await
        .expect("add first");
    assert!(reply.text.contains("Do you want to add the price"));
    let answer = proc
        .handle_inbound_text(uid, uid, Some(2), "cost 12000, sell 15000", Some(Language::English))
        .await
        .expect("price answer");
    assert!(answer.text.contains("12,000"));

    // Second delivery with the same (chat, message) pair must not duplicate.
    let _dup = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 4 bags of Steel Beam",
            Some(Language::English),
        )
        .await
        .expect("add duplicate");

    let stock: Decimal = item_stock(&pool, uid, "Steel Beam").await;
    assert_eq!(stock, Decimal::from(4));

    let count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inventory_items WHERE user_id = $1 AND name = $2")
            .bind(uid.to_string())
            .bind("Steel Beam")
            .fetch_one(&pool)
            .await
            .expect("item count");
    assert_eq!(count, 1, "duplicate delivery must not create a second item");

    cleanup(&pool, uid).await;
}

/// T14 #4: authorized admin can adjust stock up and down.
#[tokio::test]
async fn t22_inventory_adjust_authorized_changes_stock() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    seed_item(&pool, uid, "Bricks", "piece", Decimal::from(100)).await;

    // Adjust down ("reduced" is a recognised decrease marker).
    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "adjust 20 pieces of Bricks reduced",
            Some(Language::English),
        )
        .await
        .expect("adjust down");
    assert!(reply.text.contains("80"), "adjust reply: {}", reply.text);
    assert_eq!(item_stock(&pool, uid, "Bricks").await, Decimal::from(80));

    // Adjust up.
    let reply2 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "adjust 50 pieces of Bricks up",
            Some(Language::English),
        )
        .await
        .expect("adjust up");
    assert_eq!(item_stock(&pool, uid, "Bricks").await, Decimal::from(130));

    cleanup(&pool, uid).await;
}

/// T14 #5: read-only user cannot adjust stock.
#[tokio::test]
async fn t22_inventory_adjust_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("read_only", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    seed_item(&pool, uid, "Tiles", "piece", Decimal::from(50)).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "adjust 5 pieces of Tiles down",
            Some(Language::English),
        )
        .await
        .expect("adjust readonly");
    assert!(
        reply.text.contains("not authorized"),
        "should deny read-only: {}",
        reply.text
    );
    assert_eq!(item_stock(&pool, uid, "Tiles").await, Decimal::from(50));

    cleanup(&pool, uid).await;
}

/// T14 #6: audit row persisted with execution_mode on a successful add.
#[tokio::test]
async fn t22_inventory_add_persists_audit_row() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 7 bags of Paint",
            Some(Language::English),
        )
        .await
        .expect("add");
    assert!(reply.text.contains("Do you want to add the price"));
    let answer = proc
        .handle_inbound_text(uid, uid, Some(2), "cost 3000, sell 4000", Some(Language::English))
        .await
        .expect("price answer");
    assert!(answer.text.contains("3,000"));

    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM authorization_audit WHERE user_id = $1 AND module = 'inventory' AND allowed = true",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("audit count");
    assert!(count >= 1, "audit row should be recorded: got {}", count);

    cleanup(&pool, uid).await;
}

//! Phase 4 T23 — DB-backed verification tests for Inventory Sale/Purchase (T15).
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
use yakassist_ai::CloudProvider;
use yakassist_core::{Action, Channel, Domain, ExecutionMode, Language, RecordId};

use crate::command::NormalizedCommand;
use crate::intent::{IntentParameters, UserIntent};
use crate::message_processor::BackendMessageProcessor;
use crate::permissions::{Role, command_permission, require};
use crate::session::SessionService;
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

/// Seed an active item with a selling price so sale routes can price it.
async fn seed_item(
    pool: &PgPool,
    uid: i64,
    name: &str,
    unit: &str,
    stock: Decimal,
    selling_price: Decimal,
) -> Uuid {
    let row: (Uuid,) = sqlx::query_as(
        "INSERT INTO inventory_items (user_id, name, unit, current_stock, min_stock_level, currency, selling_price, status)\n         VALUES ($1, $2, $3, $4, 0, 'AFN', $5, 'active') RETURNING id",
    )
    .bind(uid.to_string())
    .bind(name)
    .bind(unit)
    .bind(stock)
    .bind(selling_price)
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

async fn movement_count(pool: &PgPool, uid: i64, name: &str, kind: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM inventory_movements m JOIN inventory_items i ON i.id = m.inventory_item_id\n         WHERE i.user_id = $1 AND i.name = $2 AND m.transaction_type = $3",
    )
    .bind(uid.to_string())
    .bind(name)
    .bind(kind)
    .fetch_one(pool)
    .await
    .expect("movement count")
}

fn role_sql(role: &str, uid: i64) -> String {
    format!(
        "INSERT INTO user_roles (user_id, role) VALUES ('{}', '{}') ON CONFLICT (user_id) DO UPDATE SET role='{}'",
        uid, role, role
    )
}

/// Dispatch a purchase command straight through the engine. Purchase is only
/// produced by the AI interpreter (no deterministic rule), so the text
/// pipeline cannot build it; this drives the migrated route directly.
async fn dispatch_purchase(
    engine: &crate::command_engine::CommandEngine,
    session: &crate::session::AgentSession,
    item_name: &str,
    quantity: i64,
    unit_cost: i64,
    message_id: &str,
) -> crate::command_engine::StructuredResult {
    let cmd = NormalizedCommand {
        request_id: RecordId::new(),
        session_id: session.id,
        domain: Domain::Inventory,
        action: Action::Purchase,
        payload: json!({
            "item_name": item_name,
            "quantity": quantity,
            "unit_cost": unit_cost,
        }),
        confidence: Some(0.9),
        clarification_required: false,
        clarification_question: None,
        execution_mode: ExecutionMode::DirectRust,
    };
    engine
        .dispatch(
            &cmd,
            session,
            Some(message_id),
            Language::English,
            &IntentParameters::default(),
            UserIntent::InventoryPurchase,
        )
        .await
        .expect("dispatch purchase")
}

/// T15 #1: an authorized admin can record a sale; stock decreases and a sale
/// movement is persisted.
#[tokio::test]
async fn t23_sale_authorized_decreases_stock() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    seed_item(&pool, uid, "Cement", "bag", Decimal::from(100), Decimal::from(120)).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "sell 10 bags of Cement to Ali",
            Some(Language::English),
        )
        .await
        .expect("sale");

    assert!(
        reply.text.contains("Sale recorded") || reply.text.contains("120"),
        "sale reply: {}",
        reply.text
    );
    assert_eq!(item_stock(&pool, uid, "Cement").await, Decimal::from(90));
    assert_eq!(movement_count(&pool, uid, "Cement", "sale").await, 1);

    cleanup(&pool, uid).await;
}

/// T15 #2: a read-only user cannot record a sale (no mutation).
#[tokio::test]
async fn t23_sale_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("read_only", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    seed_item(&pool, uid, "Cement", "bag", Decimal::from(100), Decimal::from(120)).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "sell 10 bags of Cement to Ali",
            Some(Language::English),
        )
        .await
        .expect("sale readonly");

    assert!(
        reply.text.contains("not authorized"),
        "should deny read-only: {}",
        reply.text
    );
    assert_eq!(item_stock(&pool, uid, "Cement").await, Decimal::from(100));
    assert_eq!(movement_count(&pool, uid, "Cement", "sale").await, 0);

    cleanup(&pool, uid).await;
}

/// T15 #3: a sale larger than stock is rejected and stock is untouched.
#[tokio::test]
async fn t23_sale_insufficient_stock_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    seed_item(&pool, uid, "Cement", "bag", Decimal::from(5), Decimal::from(120)).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "sell 10 bags of Cement to Ali",
            Some(Language::English),
        )
        .await
        .expect("sale insufficient");

    assert!(
        reply.text.contains("Insufficient stock") || reply.text.contains("only 5"),
        "should reject insufficient stock: {}",
        reply.text
    );
    assert_eq!(item_stock(&pool, uid, "Cement").await, Decimal::from(5));
    assert_eq!(movement_count(&pool, uid, "Cement", "sale").await, 0);

    cleanup(&pool, uid).await;
}

/// T15 #4: a duplicate delivery of the same sale message does not sell twice.
#[tokio::test]
async fn t23_sale_idempotent_replay() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    seed_item(&pool, uid, "Cement", "bag", Decimal::from(100), Decimal::from(120)).await;

    let first = proc
        .handle_inbound_text(uid, uid, Some(1), "sell 10 bags of Cement to Ali", Some(Language::English))
        .await
        .expect("sale first");
    assert!(first.text.contains("Sale recorded") || first.text.contains("120"));

    // Same (chat, message) pair delivered again.
    let _dup = proc
        .handle_inbound_text(uid, uid, Some(1), "sell 10 bags of Cement to Ali", Some(Language::English))
        .await
        .expect("sale duplicate");

    assert_eq!(item_stock(&pool, uid, "Cement").await, Decimal::from(90));
    assert_eq!(movement_count(&pool, uid, "Cement", "sale").await, 1);

    cleanup(&pool, uid).await;
}

/// T15 #5: an authorized purchase increases stock and records a purchase
/// movement through the migrated CommandEngine route.
#[tokio::test]
async fn t23_purchase_authorized_increases_stock() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = SessionService::new(pool.clone())
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), Some(Language::English))
        .await
        .expect("resolve session");
    seed_item(&pool, uid, "Cement", "bag", Decimal::from(10), Decimal::from(120)).await;

    let result = dispatch_purchase(&engine, &session, "Cement", 5, 100, "p1").await;

    assert_eq!(result.status, "success", "purchase result: {:?}", result.message);
    assert_eq!(item_stock(&pool, uid, "Cement").await, Decimal::from(15));
    assert_eq!(movement_count(&pool, uid, "Cement", "purchase").await, 1);

    cleanup(&pool, uid).await;
}

/// T15 #6: replaying the same purchase command does not add stock twice.
#[tokio::test]
async fn t23_purchase_idempotent_replay() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(&role_sql("admin", uid))
        .bind(uid.to_string())
        .execute(&pool)
        .await
        .unwrap();
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = SessionService::new(pool.clone())
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), Some(Language::English))
        .await
        .expect("resolve session");
    seed_item(&pool, uid, "Cement", "bag", Decimal::from(10), Decimal::from(120)).await;

    let first = dispatch_purchase(&engine, &session, "Cement", 5, 100, "p1").await;
    assert_eq!(first.status, "success");
    let _replay = dispatch_purchase(&engine, &session, "Cement", 5, 100, "p1").await;

    assert_eq!(item_stock(&pool, uid, "Cement").await, Decimal::from(15));
    assert_eq!(movement_count(&pool, uid, "Cement", "purchase").await, 1);

    cleanup(&pool, uid).await;
}

/// T15 #7: the purchase route's permission is denied for read-only and granted
/// for admin at the command policy layer.
#[tokio::test]
async fn t23_purchase_policy_denies_readonly() {
    let cmd = NormalizedCommand {
        request_id: RecordId::new(),
        session_id: RecordId::new(),
        domain: Domain::Inventory,
        action: Action::Purchase,
        payload: json!({ "item_name": "Cement", "quantity": 5, "unit_cost": 100 }),
        confidence: Some(0.9),
        clarification_required: false,
        clarification_question: None,
        execution_mode: ExecutionMode::DirectRust,
    };
    let (module, action, mutates) = command_permission(&cmd);
    assert!(require(Role::Admin, module, action, mutates).is_ok());
    assert!(require(Role::ReadOnly, module, action, mutates).is_err());
}

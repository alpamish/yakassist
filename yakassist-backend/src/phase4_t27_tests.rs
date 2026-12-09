//! Phase 6 T27 — DB-backed verification tests for callback expiry.
//!
//! Confirms that stale confirmation buttons (tapped after the confirmation
//! window) are rejected and leave the underlying record untouched.
//!
//! Runs against the isolated test DB at
//! `postgres://yakashshi@localhost:55432/yakassist_test` and skips gracefully
//! when `TEST_DATABASE_URL` is unset.

#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use chrono::Utc;
use rust_decimal::Decimal;
use sqlx::PgPool;
use uuid::Uuid;
use yakassist_ai::CloudProvider;
use yakassist_core::Language;

use crate::message_processor::BackendMessageProcessor;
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

async fn item_status(pool: &PgPool, uid: i64, name: &str) -> String {
    sqlx::query_scalar("SELECT status FROM inventory_items WHERE user_id = $1 AND name = $2")
        .bind(uid.to_string())
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("item status")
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

/// Backdate the processed_messages row for a given (chat, message_id) so a
/// callback on it appears stale (outside the 30-minute confirmation window).
async fn backdate_message(pool: &PgPool, uid: i64, message_id: i32, minutes_ago: i64) {
    sqlx::query(
        "UPDATE processed_messages SET received_at = NOW() - ($1 || ' minutes')::interval\n         WHERE platform_chat_id = $2 AND platform_message_id = $3",
    )
    .bind(minutes_ago.to_string())
    .bind(uid.to_string())
    .bind(message_id.to_string())
    .execute(pool)
    .await
    .ok();
}

/// T27 #1: a fresh inventory archive confirmation is applied.
#[tokio::test]
async fn t27_inventory_archive_fresh_confirmation_applied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Stale Item", Decimal::ZERO).await;

    // Request archive → returns confirmation buttons on message id 1.
    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    assert!(reply.reply_markup.is_some(), "confirmation buttons expected");

    // Extract the confirm_archive callback data from the markup.
    let markup = reply.reply_markup.as_ref().expect("markup");
    let confirm = markup["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .expect("confirm callback")
        .to_string();
    assert!(confirm.starts_with("confirm_archive:"), "callback: {confirm}");

    // Fresh confirmation (message received_at is now, not expired).
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(1),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("archive callback");

    assert_eq!(
        item_status(&pool, uid, "Stale Item").await,
        "archived",
        "fresh confirmation should archive"
    );

    cleanup(&pool, uid).await;
}

/// T27 #2: a stale inventory archive confirmation (40 minutes old) is rejected
/// and the item stays active.
#[tokio::test]
async fn t27_inventory_archive_stale_confirmation_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Stale Item 2", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    let markup = reply.reply_markup.as_ref().expect("markup");
    let confirm = markup["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .expect("confirm callback")
        .to_string();

    // Backdate the original message so the confirmation is stale.
    backdate_message(&pool, uid, 1, 40).await;

    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(1),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("stale archive callback");

    assert_eq!(
        item_status(&pool, uid, "Stale Item 2").await,
        "active",
        "stale confirmation must not archive"
    );

    cleanup(&pool, uid).await;
}

/// T27 #3: a stale confirmation with no source message id is rejected
/// (fail-closed).
#[tokio::test]
async fn t27_stale_no_source_message_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Stale Item 3", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    let markup = reply.reply_markup.as_ref().expect("markup");
    let confirm = markup["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .expect("confirm callback")
        .to_string();

    // No source message id → cannot determine age → fail closed (expired).
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        None,
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("no-source callback");

    assert_eq!(
        item_status(&pool, uid, "Stale Item 3").await,
        "active",
        "confirmation without source message must not archive"
    );

    cleanup(&pool, uid).await;
}

/// T27 #4: the pure `is_confirmation_expired` helper behaves correctly.
#[test]
fn t27_is_confirmation_expired_helper() {
    let now = Utc::now();
    let fresh = now - chrono::Duration::minutes(5);
    let stale = now - chrono::Duration::minutes(40);

    assert!(
        !crate::message_processor::is_confirmation_expired(
            Some(fresh),
            now,
            crate::message_processor::CONFIRMATION_WINDOW_MINUTES
        ),
        "5 minutes old is not expired"
    );
    assert!(
        crate::message_processor::is_confirmation_expired(
            Some(stale),
            now,
            crate::message_processor::CONFIRMATION_WINDOW_MINUTES
        ),
        "40 minutes old is expired"
    );
    assert!(
        crate::message_processor::is_confirmation_expired(
            None,
            now,
            crate::message_processor::CONFIRMATION_WINDOW_MINUTES
        ),
        "missing created_at is fail-closed expired"
    );
}

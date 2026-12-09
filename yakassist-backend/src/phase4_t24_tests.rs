//! Phase 4 T24 — DB-backed verification tests for Transaction Reversal (T16).
//!
//! Runs against the isolated test DB at
//! `postgres://yakashshi@localhost:55432/yakassist_test` and skips gracefully
//! when `TEST_DATABASE_URL` is unset.

#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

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

async fn cleanup(pool: &PgPool, uid: i64, account_name: &str) {
    let u = uid.to_string();
    // Ledger entries cascade from transactions; transactions first.
    let _ = sqlx::query("DELETE FROM transactions WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
    let _ = sqlx::query("DELETE FROM financial_accounts WHERE name = $1")
        .bind(account_name)
        .execute(pool)
        .await;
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
    let _ = sqlx::query("DELETE FROM idempotency_keys WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
}

async fn seed_account(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO financial_accounts (name, account_type, currency) VALUES ($1, 'cash', 'AFN') RETURNING id",
    )
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("seed account")
}

/// Seed a posted expense owned by `uid` so it is a reversal target. A financial
/// account is required because the compensating entry references it.
async fn seed_posted(
    pool: &PgPool,
    uid: i64,
    account_id: Uuid,
    reference: &str,
    amount: Decimal,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO transactions (reference, user_id, financial_account_id, transaction_type, amount, currency, description, transaction_date, status, confirmation_required, posted_at)\n         VALUES ($1, $2, $3, 'expense', $4, 'AFN', 't24 expense', CURRENT_DATE, 'posted', FALSE, NOW()) RETURNING id",
    )
    .bind(reference)
    .bind(uid.to_string())
    .bind(account_id)
    .bind(amount)
    .fetch_one(pool)
    .await
    .expect("seed posted transaction")
}

/// Reverse confirmations use two rows: confirm on row 0, cancel on row 1.
fn reverse_callbacks(reply: &yakassist_messaging::ProcessedMessage) -> (String, String) {
    let markup = reply
        .reply_markup
        .as_ref()
        .expect("reversal confirmation markup");
    let confirm = markup["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .expect("confirm callback")
        .to_string();
    let cancel = markup["inline_keyboard"][1][0]["callback_data"]
        .as_str()
        .expect("cancel callback")
        .to_string();
    (confirm, cancel)
}

async fn txn_status(pool: &PgPool, id: Uuid) -> String {
    sqlx::query_scalar("SELECT status FROM transactions WHERE id = $1")
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("txn status")
}

async fn reversal_count(pool: &PgPool, original: Uuid) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM transactions WHERE reversal_of_id = $1")
        .bind(original)
        .fetch_one(pool)
        .await
        .expect("reversal count")
}

/// T16 #1: an authorized admin can reverse a posted transaction; the original
/// stays and one compensating entry is created.
#[tokio::test]
async fn t24_reverse_authorized_creates_compensating_entry() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let account = format!("t24-cash-{}", uid);
    let account_id = seed_account(&pool, &account).await;
    let txn = seed_posted(&pool, uid, account_id, &format!("TXN-T24-{}", uid), Decimal::from(500)).await;

    // Ask to reverse the latest posted transaction.
    let reply = proc
        .handle_inbound_text(uid, uid, Some(1), "reverse the last transaction", Some(Language::English))
        .await
        .expect("reverse prompt");
    assert!(
        reply.text.contains("Are you sure") && reply.reply_markup.is_some(),
        "confirmation expected: {}",
        reply.text
    );

    let (confirm, _) = reverse_callbacks(&reply);
    assert!(confirm.starts_with("reverse_txn:"), "callback: {confirm}");

    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("reverse callback");

    assert_eq!(txn_status(&pool, txn).await, "reversed");
    assert_eq!(reversal_count(&pool, txn).await, 1);

    cleanup(&pool, uid, &account).await;
}

/// T16 #2: reversing with no posted transaction fails cleanly.
#[tokio::test]
async fn t24_reverse_no_posted_transaction() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(uid, uid, Some(1), "reverse the last transaction", Some(Language::English))
        .await
        .expect("reverse none");
    assert!(
        reply.text.contains("No posted transaction"),
        "should report nothing to reverse: {}",
        reply.text
    );

    cleanup(&pool, uid, &format!("t24-cash-{}", uid)).await;
}

/// T16 #3: a read-only user cannot reverse.
#[tokio::test]
async fn t24_reverse_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'read_only') ON CONFLICT (user_id) DO UPDATE SET role='read_only'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let account = format!("t24-cash-{}", uid);
    let account_id = seed_account(&pool, &account).await;
    let txn = seed_posted(&pool, uid, account_id, &format!("TXN-T24-R-{}", uid), Decimal::from(300)).await;

    let reply = proc
        .handle_inbound_text(uid, uid, Some(1), "reverse the last transaction", Some(Language::English))
        .await
        .expect("reverse readonly");
    assert!(
        reply.text.contains("not authorized"),
        "should deny read-only: {}",
        reply.text
    );
    assert_eq!(txn_status(&pool, txn).await, "posted");
    assert_eq!(reversal_count(&pool, txn).await, 0);

    cleanup(&pool, uid, &account).await;
}

/// T16 #4: cancelling a reversal confirmation leaves the transaction posted.
#[tokio::test]
async fn t24_cancel_reverse_keeps_transaction_posted() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let account = format!("t24-cash-{}", uid);
    let account_id = seed_account(&pool, &account).await;
    let txn = seed_posted(&pool, uid, account_id, &format!("TXN-T24-C-{}", uid), Decimal::from(250)).await;

    let reply = proc
        .handle_inbound_text(uid, uid, Some(1), "reverse the last transaction", Some(Language::English))
        .await
        .expect("reverse prompt");
    let (_, cancel) = reverse_callbacks(&reply);
    assert!(cancel.starts_with("cancel_reverse:"), "callback: {cancel}");

    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &cancel,
        "fake_token",
        Language::English,
    )
    .await
    .expect("cancel callback");

    assert_eq!(txn_status(&pool, txn).await, "posted");
    assert_eq!(reversal_count(&pool, txn).await, 0);

    cleanup(&pool, uid, &account).await;
}

/// T16 #5: a transaction can only be reversed once; a second attempt finds no
/// open posted transaction and creates no second reversal.
#[tokio::test]
async fn t24_reverse_twice_creates_only_one_reversal() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let account = format!("t24-cash-{}", uid);
    let account_id = seed_account(&pool, &account).await;
    let txn = seed_posted(&pool, uid, account_id, &format!("TXN-T24-D-{}", uid), Decimal::from(900)).await;

    let reply = proc
        .handle_inbound_text(uid, uid, Some(1), "reverse the last transaction", Some(Language::English))
        .await
        .expect("reverse prompt");
    let (confirm, _) = reverse_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("first reverse");

    // Second attempt: the original is now reversed and the reversal is not a
    // reversal target, so nothing is posted to reverse.
    let second = proc
        .handle_inbound_text(uid, uid, Some(2), "reverse the last transaction", Some(Language::English))
        .await
        .expect("second reverse");
    assert!(
        second.text.contains("No posted transaction"),
        "second reverse should find none: {}",
        second.text
    );

    assert_eq!(txn_status(&pool, txn).await, "reversed");
    assert_eq!(reversal_count(&pool, txn).await, 1);

    cleanup(&pool, uid, &account).await;
}

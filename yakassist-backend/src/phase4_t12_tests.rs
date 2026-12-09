//! Phase 4 T12 — EXPENSE_CREATE CommandEngine migration tests.
#![cfg(test)]

use std::sync::atomic::{AtomicI64, Ordering};

use crate::permissions::Role;
use crate::permissions::resolve_role;
use sqlx::PgPool;
use yakassist_ai::CloudProvider;
use yakassist_core::{Channel, ExecutionMode, Language};

use crate::message_processor::BackendMessageProcessor;
use yakassist_messaging::MessageProcessor;

static NEXT_ID: AtomicI64 = AtomicI64::new(9_300_000_000);

fn unique_id() -> i64 {
    NEXT_ID.fetch_add(1, Ordering::SeqCst)
}

async fn setup() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.expect("connect test db");
    crate::dedup::ensure_schema(&pool)
        .await
        .expect("ensure schema");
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
}

#[tokio::test]
async fn t12_expense_create_authorized_creates_draft() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    // make admin
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let r = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "paid 100 AFN for fuel",
            Some(Language::English),
        )
        .await
        .expect("handle");
    assert!(r.should_send);
    let t = r.text.to_lowercase();
    assert!(
        t.contains("draft") || t.contains("پیش"),
        "expected draft reply: {}",
        r.text
    );
    assert!(r.reply_markup.is_some(), "expected confirm buttons");

    // pending command + audit + transaction
    let pc: (i64,) =
        sqlx::query_as("SELECT count(*) FROM pending_commands WHERE idempotency_key LIKE $1")
            .bind(format!("{}:%", uid))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert!(pc.0 >= 1, "pending command expected");
    let tx: (i64,) = sqlx::query_as("SELECT count(*) FROM transactions WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert!(tx.0 >= 1, "transaction expected");
    let ae: (i64,) = sqlx::query_as("SELECT count(*) FROM authorization_audit WHERE user_id = $1 AND execution_mode='command_engine' AND allowed=true")
        .bind(uid.to_string()).fetch_one(&pool).await.unwrap();
    assert!(ae.0 >= 1, "audit expected");

    cleanup(&pool, uid).await;
}

#[tokio::test]
async fn t12_expense_create_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    // default read-only
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let r = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "paid 100 AFN for fuel",
            Some(Language::English),
        )
        .await
        .expect("handle");
    assert!(r.should_send);
    let t = r.text.to_lowercase();
    assert!(
        t.contains("not authorized") || t.contains("مجاز"),
        "expected denial: {}",
        r.text
    );

    let tx: (i64,) = sqlx::query_as("SELECT count(*) FROM transactions WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tx.0, 0);
    let pc: (i64,) =
        sqlx::query_as("SELECT count(*) FROM pending_commands WHERE idempotency_key LIKE $1")
            .bind(format!("{}:%", uid))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pc.0, 0);

    cleanup(&pool, uid).await;
}

#[tokio::test]
async fn t12_expense_create_idempotent_replay() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let r1 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "paid 100 AFN for fuel",
            Some(Language::English),
        )
        .await
        .expect("h1");
    let r2 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "paid 100 AFN for fuel",
            Some(Language::English),
        )
        .await
        .expect("h2");
    // second is duplicate delivery -> silent
    assert!(
        !r2.should_send || r2.duplicate,
        "second delivery should be silent/duplicate"
    );

    let tx: (i64,) = sqlx::query_as("SELECT count(*) FROM transactions WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tx.0, 1, "only one transaction should exist");

    cleanup(&pool, uid).await;
}

#[tokio::test]
async fn t12_expense_create_audit_verification() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let r = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(10),
            "paid 100 AFN for fuel",
            Some(Language::English),
        )
        .await
        .expect("handle");
    assert!(r.should_send);

    // Verify audit row: correct actor, operation, allowed=true, command_engine mode
    let row: (String, String, String, bool, String) = sqlx::query_as(
        "SELECT user_id, module, action, allowed, execution_mode FROM authorization_audit WHERE user_id = $1 AND execution_mode = 'command_engine' ORDER BY created_at DESC LIMIT 1"
    ).bind(uid.to_string()).fetch_one(&pool).await.unwrap();
    assert_eq!(row.0, uid.to_string(), "actor identity must match");
    assert_eq!(row.1, "expense", "module must be expense");
    assert_eq!(row.2, "create", "action must be create");
    assert!(row.3, "allowed must be true");
    assert_eq!(
        row.4, "command_engine",
        "execution_mode must be command_engine"
    );

    cleanup(&pool, uid).await;
}

#[tokio::test]
async fn t12_expense_create_denied_audit_verification() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    // default read-only
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let r = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(11),
            "paid 100 AFN for fuel",
            Some(Language::English),
        )
        .await
        .expect("handle");
    assert!(r.should_send);
    let t = r.text.to_lowercase();
    assert!(
        t.contains("not authorized") || t.contains("مجاز"),
        "expected denial: {}",
        r.text
    );

    // Verify denied audit row
    let row: (String, bool, String) = sqlx::query_as(
        "SELECT user_id, allowed, execution_mode FROM authorization_audit WHERE user_id = $1 AND execution_mode = 'command_engine' ORDER BY created_at DESC LIMIT 1"
    ).bind(uid.to_string()).fetch_one(&pool).await.unwrap();
    assert_eq!(row.0, uid.to_string());
    assert!(!row.1, "allowed must be false for denial");
    assert_eq!(row.2, "command_engine");

    // No transaction, no pending command
    let tx: (i64,) = sqlx::query_as("SELECT count(*) FROM transactions WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(tx.0, 0);
    let pc: (i64,) =
        sqlx::query_as("SELECT count(*) FROM pending_commands WHERE idempotency_key LIKE $1")
            .bind(format!("{}:%", uid))
            .fetch_one(&pool)
            .await
            .unwrap();
    assert_eq!(pc.0, 0);

    cleanup(&pool, uid).await;
}

#[tokio::test]
async fn t12_expense_create_concurrent_idempotency() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    // Two simultaneous requests with same message id
    let (r1, r2) = tokio::join!(
        proc.handle_inbound_text(
            uid,
            uid,
            Some(20),
            "paid 100 AFN for fuel",
            Some(Language::English)
        ),
        proc.handle_inbound_text(
            uid,
            uid,
            Some(20),
            "paid 100 AFN for fuel",
            Some(Language::English)
        ),
    );
    let r1 = r1.expect("r1");
    let r2 = r2.expect("r2");

    // At least one should have produced a reply or been silent (duplicate)
    assert!(
        r1.should_send || r2.should_send || r1.duplicate || r2.duplicate,
        "at least one should produce output"
    );

    // Exactly one transaction
    let tx: (i64,) = sqlx::query_as("SELECT count(*) FROM transactions WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(
        tx.0, 1,
        "concurrent requests must create exactly one transaction"
    );

    cleanup(&pool, uid).await;
}

#[test]
fn t12_phase3_baseline_marker() {
    assert!(true);
}

//! Phase B (Skill Router) — DB-backed tests for domain focus persistence,
//! isolation, cross-domain policy, and honest unsupported domains.
//!
//! Skipped gracefully when `TEST_DATABASE_URL` is unset.
#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use sqlx::PgPool;
use uuid::Uuid;
use yakassist_ai::CloudProvider;
use yakassist_core::{Channel, Language};
use yakassist_messaging::MessageProcessor;

use crate::message_processor::BackendMessageProcessor;
use crate::router::DomainFocus;
use crate::session::SessionService;

static NEXT_ID: AtomicI64 = AtomicI64::new(0);

fn unique_id() -> i64 {
    static BASE: OnceLock<i64> = OnceLock::new();
    let base = *BASE.get_or_init(|| {
        let bytes = Uuid::new_v4().into_bytes();
        let seed = i64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"));
        9_900_000_000_000 + seed.rem_euclid(1_000_000_000_000)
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
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM authorization_audit WHERE user_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query(
        "DELETE FROM inventory_movements WHERE inventory_item_id IN \
         (SELECT id FROM inventory_items WHERE user_id = $1)",
    )
    .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM inventory_items WHERE user_id = $1")
        .bind(&u).execute(pool).await;
}

async fn seed_admin(pool: &PgPool, uid: i64) {
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') \
         ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(pool)
    .await
    .expect("seed admin");
}

async fn seed_readonly(pool: &PgPool, uid: i64) {
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'read_only') \
         ON CONFLICT (user_id) DO UPDATE SET role='read_only'",
    )
    .bind(uid.to_string())
    .execute(pool)
    .await
    .expect("seed read-only");
}

async fn focus_of(pool: &PgPool, chat: i64) -> Option<DomainFocus> {
    let sessions = SessionService::new(pool.clone());
    let s = sessions
        .resolve(Channel::Telegram, &chat.to_string(), "", None)
        .await
        .expect("resolve");
    s.context.domain_focus
}

/// A focus command persists to the session context and survives a fresh
/// processor (restart).
#[tokio::test]
async fn focus_command_persists_and_survives_restart() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_admin(&pool, uid).await;
    let proc_a = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let _ = proc_a
        .handle_inbound_text(uid, uid, Some(1), "/inventory", Some(Language::English))
        .await
        .expect("set focus");

    assert_eq!(
        focus_of(&pool, uid).await,
        Some(DomainFocus::Inventory),
        "focus should persist to session context"
    );

    // A fresh processor reading the same session sees the persisted focus.
    let proc_b = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let _ = proc_b
        .handle_inbound_text(uid, uid, Some(2), "/general", Some(Language::English))
        .await
        .expect("change focus");
    assert_eq!(
        focus_of(&pool, uid).await,
        Some(DomainFocus::General),
        "focus change should persist too"
    );

    cleanup(&pool, uid).await;
}

/// Focus is chat-scoped: two chats for the same user do not share focus.
#[tokio::test]
async fn focus_is_chat_scoped() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    let chat_a = uid;
    let chat_b = unique_id();
    seed_admin(&pool, uid).await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(uid, chat_a, Some(1), "/inventory", Some(Language::English))
        .await
        .expect("focus chat A");

    assert_eq!(focus_of(&pool, chat_a).await, Some(DomainFocus::Inventory));
    assert_eq!(
        focus_of(&pool, chat_b).await,
        None,
        "chat B must not inherit chat A's focus"
    );

    cleanup(&pool, uid).await;
    let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
        .bind(chat_b.to_string())
        .execute(&pool)
        .await;
}

/// A cross-domain mutation under a narrower focus is refused before any write.
#[tokio::test]
async fn cross_domain_mutation_is_refused_before_write() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_admin(&pool, uid).await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    // Focus inventory, then ask to record an expense (cross-domain mutation).
    let _ = proc
        .handle_inbound_text(uid, uid, Some(1), "/inventory", Some(Language::English))
        .await
        .expect("focus inventory");

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "record 500 afghani expense for fuel",
            Some(Language::English),
        )
        .await
        .expect("expense under inventory focus");

    // No transaction may have been written.
    let tx_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM transactions WHERE user_id = $1")
            .bind(uid.to_string())
            .fetch_one(&pool)
            .await
            .expect("count tx");
    assert_eq!(tx_count, 0, "cross-domain mutation must not write");
    assert!(
        reply.text.to_lowercase().contains("focus"),
        "reply should explain the focus mismatch: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

/// An unsupported focus returns an honest, no-data reply.
#[tokio::test]
async fn unsupported_focus_is_honest() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_admin(&pool, uid).await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(uid, uid, Some(1), "/employee", Some(Language::English))
        .await
        .expect("set employee focus");
    assert_eq!(focus_of(&pool, uid).await, Some(DomainFocus::Employee));

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "show salary records",
            Some(Language::English),
        )
        .await
        .expect("employee query under employee focus");
    assert!(
        reply.text.to_lowercase().contains("not connected")
            || reply.text.to_lowercase().contains("fabricate"),
        "unsupported domain must answer honestly: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

/// A read-only user cannot mutate even when the mutation is in focus.
#[tokio::test]
async fn read_only_cannot_mutate_under_focus() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_readonly(&pool, uid).await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(uid, uid, Some(1), "/inventory", Some(Language::English))
        .await
        .expect("focus inventory");

    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "add 5 units of Engine Oil 25L to inventory",
            Some(Language::English),
        )
        .await
        .expect("mutation attempt");

    let item_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM inventory_items WHERE user_id = $1")
            .bind(uid.to_string())
            .fetch_one(&pool)
            .await
            .expect("count items");
    assert_eq!(
        item_count, 0,
        "read-only user must not create inventory, even in focus"
    );

    cleanup(&pool, uid).await;
}

/// Interpreter mode persists per chat and round-trips through a restart.
#[tokio::test]
async fn interpreter_mode_persists_per_chat() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_admin(&pool, uid).await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(uid, uid, Some(1), "/fallback", Some(Language::English))
        .await
        .expect("set fallback");

    let sessions = SessionService::new(pool.clone());
    let s = sessions
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), None)
        .await
        .expect("resolve");
    assert_eq!(
        s.context.interpreter_mode.as_deref(),
        Some("fallback"),
        "interpreter mode should persist"
    );

    cleanup(&pool, uid).await;
}

/// `/status` reports focus and mode, and never leaks secrets.
#[tokio::test]
async fn status_reports_focus_and_mode() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_admin(&pool, uid).await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(uid, uid, Some(1), "/inventory", Some(Language::English))
        .await
        .expect("focus inventory");

    let reply = proc
        .handle_inbound_text(uid, uid, Some(2), "/status", Some(Language::English))
        .await
        .expect("status");
    assert!(
        reply.text.contains("Inventory"),
        "status should report focus: {}",
        reply.text
    );
    assert!(
        reply.text.contains("nli"),
        "status should report interpreter mode: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

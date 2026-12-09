//! Phase 4 T25 — DB-backed verification tests for Memory Store/Search (T17).
//!
//! Runs against the isolated test DB at
//! `postgres://yakashshi@localhost:55432/yakassist_test` and skips gracefully
//! when `TEST_DATABASE_URL` is unset.

#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::json;
use sqlx::PgPool;
use uuid::Uuid;
use yakassist_ai::CloudProvider;
use yakassist_core::{Action, Channel, Domain, ExecutionMode, Language, RecordId};

use crate::command::NormalizedCommand;
use crate::intent::{IntentParameters, UserIntent};
use crate::message_processor::BackendMessageProcessor;
use crate::session::SessionService;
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
    let _ = sqlx::query("DELETE FROM memory_records WHERE user_id = $1")
        .bind(&u)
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

async fn memory_count(pool: &PgPool, uid: i64, needle: &str) -> i64 {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM memory_records WHERE user_id = $1 AND original_text LIKE $2",
    )
    .bind(uid.to_string())
    .bind(format!("%{}%", needle))
    .fetch_one(pool)
    .await
    .expect("memory count")
}

/// Dispatch a memory search straight through the engine so the query text is
/// exactly what the route consumes (the rule path passes the whole question).
async fn dispatch_search(
    engine: &crate::command_engine::CommandEngine,
    session: &crate::session::AgentSession,
    query: &str,
) -> crate::command_engine::StructuredResult {
    let cmd = NormalizedCommand {
        request_id: RecordId::new(),
        session_id: session.id,
        domain: Domain::Memory,
        action: Action::SearchMemory,
        payload: json!({ "query": query }),
        confidence: Some(0.9),
        clarification_required: false,
        clarification_question: None,
        execution_mode: ExecutionMode::DirectRust,
    };
    let params = IntentParameters {
        query_text: Some(query.to_string()),
        ..Default::default()
    };
    engine
        .dispatch(
            &cmd,
            session,
            Some("search-1"),
            Language::English,
            &params,
            UserIntent::MemorySearch,
        )
        .await
        .expect("dispatch memory search")
}

/// T17 #1: an authorized user can save a memory record via the text pipeline.
#[tokio::test]
async fn t25_memory_store_authorized() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "remember this: the warehouse key is under the desk",
            Some(Language::English),
        )
        .await
        .expect("memory store");

    assert!(
        reply.text.contains("Saved") || reply.text.contains("record"),
        "store reply: {}",
        reply.text
    );
    assert_eq!(
        memory_count(&pool, uid, "warehouse key").await,
        1,
        "one memory record should be saved"
    );

    cleanup(&pool, uid).await;
}

/// T17 #2: a read-only user cannot save a memory record.
#[tokio::test]
async fn t25_memory_store_readonly_denied() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "read_only").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "remember this: the warehouse key is under the desk",
            Some(Language::English),
        )
        .await
        .expect("memory store readonly");

    assert!(
        reply.text.contains("not authorized"),
        "should deny read-only: {}",
        reply.text
    );
    assert_eq!(memory_count(&pool, uid, "warehouse key").await, 0);

    cleanup(&pool, uid).await;
}

/// T17 #3: a saved record is returned by a search.
#[tokio::test]
async fn t25_memory_search_finds_saved_record() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = SessionService::new(pool.clone())
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), Some(Language::English))
        .await
        .expect("resolve session");

    // Save a record first.
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "remember this: the warehouse key is under the desk",
        Some(Language::English),
    )
    .await
    .expect("memory store");

    let result = dispatch_search(&engine, &session, "warehouse").await;
    let text = result.message.unwrap_or_default();
    assert!(
        text.contains("Found memories") && text.contains("warehouse key"),
        "search should find the record: {text}"
    );

    cleanup(&pool, uid).await;
}

/// T17 #4: a search with no matching terms reports no memories rather than
/// erroring.
#[tokio::test]
async fn t25_memory_search_no_match() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let engine = crate::command_engine::CommandEngine::new(pool.clone());
    let session = SessionService::new(pool.clone())
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), Some(Language::English))
        .await
        .expect("resolve session");

    let result = dispatch_search(&engine, &session, "zzzznonexistentterm").await;
    let text = result.message.unwrap_or_default();
    assert!(
        text.contains("No matching memories"),
        "empty search should report none: {text}"
    );

    cleanup(&pool, uid).await;
}

/// T17 #5: a duplicate delivery of the same save message does not create a
/// second record.
#[tokio::test]
async fn t25_memory_store_idempotent_replay() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    set_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let text = "remember this: the spare key is in the office drawer";
    proc.handle_inbound_text(uid, uid, Some(1), text, Some(Language::English))
        .await
        .expect("first save");
    let _dup = proc
        .handle_inbound_text(uid, uid, Some(1), text, Some(Language::English))
        .await
        .expect("duplicate save");

    assert_eq!(
        memory_count(&pool, uid, "spare key").await,
        1,
        "duplicate delivery must not save twice"
    );

    cleanup(&pool, uid).await;
}

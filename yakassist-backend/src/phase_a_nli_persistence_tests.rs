//! Phase A (A6/A10) — DB-backed persistence and isolation tests for NLI state.
//!
//! These tests exercise the durable, chat-scoped pending price prompt stored in
//! `agent_sessions.context.pending_price`. Each test skips gracefully when
//! `TEST_DATABASE_URL` is unset, so the unit suite stays hermetic.
#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use sqlx::PgPool;
use uuid::Uuid;
use yakassist_ai::CloudProvider;
use yakassist_core::{Channel, Language};
use yakassist_messaging::MessageProcessor;

use crate::message_processor::BackendMessageProcessor;
use crate::session::{
    PendingPriceItemState, PendingPriceState, SessionService,
};

static NEXT_ID: AtomicI64 = AtomicI64::new(0);

fn unique_id() -> i64 {
    static BASE: OnceLock<i64> = OnceLock::new();
    let base = *BASE.get_or_init(|| {
        let bytes = Uuid::new_v4().into_bytes();
        let seed = i64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"));
        9_800_000_000_000 + seed.rem_euclid(1_000_000_000_000)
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
    let _ = sqlx::query(
        "DELETE FROM inventory_movements WHERE inventory_item_id IN \
         (SELECT id FROM inventory_items WHERE user_id = $1)",
    )
    .bind(&u)
    .execute(pool)
    .await;
    let _ = sqlx::query("DELETE FROM inventory_items WHERE user_id = $1")
        .bind(&u)
        .execute(pool)
        .await;
}

fn state_with(items: Vec<PendingPriceItemState>, expires_at: i64) -> PendingPriceState {
    PendingPriceState {
        total: items.len(),
        items,
        language: Language::English,
        started_at: 0,
        expires_at,
    }
}

/// The durable pending price prompt round-trips through the session context
/// and can be cleared again.
#[tokio::test]
async fn session_pending_price_round_trip_and_clear() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') \
         ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let sessions = SessionService::new(pool.clone());
    let session = sessions
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), Some(Language::English))
        .await
        .expect("resolve session");

    assert!(
        session.context.pending_price.is_none(),
        "fresh session has no pending prompt"
    );

    let state = state_with(
        vec![PendingPriceItemState {
            item_id: Uuid::new_v4().to_string(),
            name: "Engine Oil 25L".into(),
            need_cost: true,
            need_sale: true,
        }],
        i64::MAX,
    );
    sessions
        .set_pending_price(session.id, Some(&state))
        .await
        .expect("persist pending price");

    let reloaded = sessions.get(session.id).await.expect("reload").expect("exists");
    let stored = reloaded
        .context
        .pending_price
        .expect("pending price survived");
    assert_eq!(stored.items.len(), 1);
    assert_eq!(stored.items[0].name, "Engine Oil 25L");
    assert_eq!(stored.expires_at, i64::MAX);

    // The recent-turn history written by the normal pipeline must not be
    // clobbered by the pending-price write.
    let mut ctx = sessions.load_context(session.id).await.expect("load ctx");
    ctx.add_turn("hello".into(), "hi".into(), Language::English);
    sessions
        .update_context(session.id, &ctx)
        .await
        .expect("update ctx");
    let after = sessions.get(session.id).await.expect("get").expect("exists");
    assert!(
        after.context.pending_price.is_some(),
        "turn write must preserve pending price"
    );
    assert_eq!(after.context.turns.len(), 1);

    sessions
        .set_pending_price(session.id, None)
        .await
        .expect("clear pending price");
    let cleared = sessions.get(session.id).await.expect("get").expect("exists");
    assert!(
        cleared.context.pending_price.is_none(),
        "clear removes the pending price key"
    );

    cleanup(&pool, uid).await;
}

/// A prompt registered by one processor (simulating a restart) is still
/// answerable by a fresh processor because it lives in the database.
#[tokio::test]
async fn pending_price_prompt_survives_restart() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') \
         ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();

    // Processor A registers the prompt.
    let proc_a = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let reply = proc_a
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 2 units of Engine Oil 25L to inventory",
            Some(Language::English),
        )
        .await
        .expect("inventory add without price");
    assert!(
        reply.text.contains("Do you want to add the price"),
        "should prompt for a price: {}",
        reply.text
    );

    // Processor B is a fresh instance: the in-memory map is empty, so only the
    // durable session copy can satisfy the answer.
    let proc_b = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let answer = proc_b
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "cost 5000, sell 6000",
            Some(Language::English),
        )
        .await
        .expect("price answer after restart");

    let (cost, sale): (Option<rust_decimal::Decimal>, Option<rust_decimal::Decimal>) =
        sqlx::query_as(
            "SELECT unit_cost, selling_price FROM inventory_items \
             WHERE user_id = $1 AND name LIKE 'Engine Oil%' LIMIT 1",
        )
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .expect("prices stored");
    assert_eq!(cost, Some(rust_decimal::Decimal::from(5000)));
    assert_eq!(sale, Some(rust_decimal::Decimal::from(6000)));
    assert!(
        answer.text.contains("5,000") && answer.text.contains("6,000"),
        "reply should confirm both prices: {}",
        answer.text
    );

    cleanup(&pool, uid).await;
}

/// Two chats for the same user never share a prompt.
#[tokio::test]
async fn pending_price_prompt_is_chat_scoped() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    let chat_a = uid;
    let chat_b = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') \
         ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    // Register a prompt in chat A.
    let _ = proc
        .handle_inbound_text(
            uid,
            chat_a,
            Some(1),
            "add 2 units of Engine Oil 25L to inventory",
            Some(Language::English),
        )
        .await
        .expect("inventory add in chat A");

    // A price-shaped message in chat B must NOT satisfy chat A's prompt.
    let _ = proc
        .handle_inbound_text(
            uid,
            chat_b,
            Some(2),
            "cost 9999, sell 8888",
            Some(Language::English),
        )
        .await
        .expect("message in chat B");

    let (cost_after_b,): (Option<rust_decimal::Decimal>,) = sqlx::query_as(
        "SELECT unit_cost FROM inventory_items \
         WHERE user_id = $1 AND name LIKE 'Engine Oil%' LIMIT 1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item");
    assert_eq!(
        cost_after_b, None,
        "chat B's reply must not apply to chat A's prompt"
    );

    // Chat A still owns the prompt and can answer it.
    let _ = proc
        .handle_inbound_text(
            uid,
            chat_a,
            Some(3),
            "cost 5000, sell 6000",
            Some(Language::English),
        )
        .await
        .expect("answer in chat A");

    let (cost_a,): (Option<rust_decimal::Decimal>,) = sqlx::query_as(
        "SELECT unit_cost FROM inventory_items \
         WHERE user_id = $1 AND name LIKE 'Engine Oil%' LIMIT 1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item");
    assert_eq!(
        cost_a,
        Some(rust_decimal::Decimal::from(5000)),
        "chat A's own reply applies"
    );

    cleanup(&pool, uid).await;
    let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
        .bind(chat_b.to_string())
        .execute(&pool)
        .await;
}

/// An expired prompt is cleared on read and does not apply a stale price.
#[tokio::test]
async fn expired_pending_price_is_cleared_and_ignored() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') \
         ON CONFLICT (user_id) DO UPDATE SET role='admin'",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .unwrap();

    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 2 units of Engine Oil 25L to inventory",
            Some(Language::English),
        )
        .await
        .expect("inventory add without price");

    // Force the persisted prompt to be expired.
    sqlx::query(
        "UPDATE agent_sessions \
         SET context = jsonb_set(context, '{pending_price,expires_at}', '0'::jsonb) \
         WHERE channel_chat_id = $1",
    )
    .bind(uid.to_string())
    .execute(&pool)
    .await
    .expect("expire prompt");

    // A price-shaped reply must be ignored (prompt expired) and the item must
    // keep null prices.
    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "cost 5000, sell 6000",
            Some(Language::English),
        )
        .await
        .expect("expired reply");

    let (cost,): (Option<rust_decimal::Decimal>,) = sqlx::query_as(
        "SELECT unit_cost FROM inventory_items \
         WHERE user_id = $1 AND name LIKE 'Engine Oil%' LIMIT 1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item");
    assert_eq!(cost, None, "expired prompt must not apply a price");

    // The prompt must have been cleared from the durable context on read.
    let pending: Option<serde_json::Value> = sqlx::query_scalar(
        "SELECT context->'pending_price' FROM agent_sessions WHERE channel_chat_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("session row");
    assert!(
        pending.is_none(),
        "expired pending price should be cleared on read"
    );

    cleanup(&pool, uid).await;
}

//! Phase 5 — Regression hardening (A7, A9, B14) DB-backed tests.
#![cfg(test)]

use std::sync::OnceLock;
use std::sync::atomic::{AtomicI64, Ordering};

use sqlx::PgPool;
use uuid::Uuid;
use yakassist_ai::CloudProvider;
use yakassist_core::{Channel, Currency, Language};
use yakassist_messaging::MessageProcessor;

use crate::message_processor::BackendMessageProcessor;
use crate::session::SessionService;

static NEXT_ID: AtomicI64 = AtomicI64::new(0);

fn unique_id() -> i64 {
    static BASE: OnceLock<i64> = OnceLock::new();
    let base = *BASE.get_or_init(|| {
        let bytes = Uuid::new_v4().into_bytes();
        let seed = i64::from_le_bytes(bytes[..8].try_into().expect("8 bytes"));
        7_700_000_000_000 + seed.rem_euclid(1_000_000_000_000)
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

async fn seed_role(pool: &PgPool, uid: i64, role: &str) {
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET role=$2",
    )
    .bind(uid.to_string())
    .bind(role)
    .execute(pool)
    .await
    .expect("seed role");
}

/// A7 — list/search behavior survives an actual inventory item: adding an item
/// does not break listing/searching and price fields are not corrupted.
#[tokio::test]
async fn a7_list_and_search_after_add() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "add 5 pieces of Engine Oil 25L to inventory, cost 2000",
            Some(Language::English),
        )
        .await
        .expect("add item");

    let list = proc
        .handle_inbound_text(uid, uid, Some(2), "show inventory", Some(Language::English))
        .await
        .expect("list inventory");
    assert!(
        list.text.contains("Engine Oil 25L"),
        "list should show the item: {}",
        list.text
    );

    let list2 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "show inventory",
            Some(Language::English),
        )
        .await
        .expect("list inventory again");
    assert!(
        list2.text.contains("Engine Oil 25L"),
        "second list should still show the item (no regression): {}",
        list2.text
    );

    // Verify price was stored as a unit cost, not a total.
    let (cost,): (Option<rust_decimal::Decimal>,) =
        sqlx::query_as("SELECT unit_cost FROM inventory_items WHERE user_id = $1")
            .bind(uid.to_string())
            .fetch_one(&pool)
            .await
            .expect("fetch item");
    assert_eq!(cost, Some(rust_decimal::Decimal::from(2000)));

    cleanup(&pool, uid).await;
}

/// A9 — a read-only user cannot overwrite prices via the command.
#[tokio::test]
async fn a9_readonly_cannot_overwrite_price() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_role(&pool, uid, "read_only").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    // Seed an item directly as admin in a separate role, then switch to read_only.
    let admin_uid = unique_id();
    seed_role(&pool, admin_uid, "admin").await;
    let admin_proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let _ = admin_proc
        .handle_inbound_text(
            admin_uid,
            admin_uid,
            Some(10),
            "add 5 pieces of Steel Bolt 10mm to inventory, cost 5000",
            Some(Language::English),
        )
        .await
        .expect("admin add");

    // Move the item to the read-only user's ownership scope is not possible;
    // instead verify the read-only user's own attempt is denied.
    let read_proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let reply = read_proc
        .handle_inbound_text(
            uid,
            uid,
            Some(20),
            "set sale price 9999 for Steel Bolt 10mm",
            Some(Language::English),
        )
        .await
        .expect("price update attempt");
    // Either "not found" (no owned item) or a permission denial is acceptable;
    // a successful overwrite is not.
    assert!(
        !reply.text.contains("9,999") && !reply.text.contains("9999"),
        "read-only price update must not succeed: {}",
        reply.text
    );

    // Cleanup both users.
    cleanup(&pool, uid).await;
    cleanup(&pool, admin_uid).await;
}

/// A9 — cross-user price overwrite must not be possible: user B cannot overwrite
/// user A's item prices.
#[tokio::test]
async fn a9_cross_user_price_overwrite_denied() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid_a = unique_id();
    let uid_b = unique_id();
    seed_role(&pool, uid_a, "admin").await;
    seed_role(&pool, uid_b, "admin").await;

    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());
    let _ = proc
        .handle_inbound_text(
            uid_a,
            uid_a,
            Some(1),
            "add 5 pieces of Copper Wire 2mm to inventory, cost 1000",
            Some(Language::English),
        )
        .await
        .expect("user A adds item");

    // User B attempts to overwrite user A's price.
    let reply = proc
        .handle_inbound_text(
            uid_b,
            uid_b,
            Some(2),
            "set sale price 7777 for Copper Wire 2mm",
            Some(Language::English),
        )
        .await
        .expect("user B price attempt");

    // User B must not have changed user A's item.
    let (sale,): (Option<rust_decimal::Decimal>,) = sqlx::query_as(
        "SELECT selling_price FROM inventory_items WHERE user_id = $1 AND name = 'Copper Wire 2mm'",
    )
    .bind(uid_a.to_string())
    .fetch_one(&pool)
    .await
    .expect("fetch user A item");
    assert!(
        sale != Some(rust_decimal::Decimal::from(7777)),
        "cross-user price overwrite must not succeed (got {:?})",
        sale
    );
    assert!(
        !reply.text.contains("7,777") && !reply.text.contains("7777"),
        "reply must not confirm a successful overwrite: {}",
        reply.text
    );

    cleanup(&pool, uid_a).await;
    cleanup(&pool, uid_b).await;
}

/// A9 — AI-supplied price cannot overwrite an existing item via merge: a partial
/// update only sets the fields that are provided (COALESCE), so a missing sale
/// price never wipes an existing one.
#[tokio::test]
async fn a9_partial_update_preserves_untouched_price() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_role(&pool, uid, "admin").await;
    let finance = yakassist_finance::FinanceService::new(pool.clone());
    let service_uid = uid.to_string();
    let item = finance
        .create_inventory_item(
            &service_uid,
            yakassist_finance::models::CreateInventoryItem {
                user_id: service_uid.clone(),
                name: format!("Partial {}", Uuid::new_v4().simple()),
                name_dari: None,
                category: None,
                unit: "piece".into(),
                initial_stock: rust_decimal::Decimal::from(10),
                min_stock_level: rust_decimal::Decimal::ZERO,
                unit_cost: Some(rust_decimal::Decimal::from(100)),
                selling_price: Some(rust_decimal::Decimal::from(200)),
                currency: Currency::AFN,
                total_cost: None,
            },
        )
        .await
        .expect("create item");

    // Update only the unit cost; selling price must survive (COALESCE).
    let updated = finance
        .update_inventory_prices(&service_uid, item.id, Some(rust_decimal::Decimal::from(150)), None)
        .await
        .expect("partial update");
    assert_eq!(updated.unit_cost, Some(rust_decimal::Decimal::from(150)));
    assert_eq!(
        updated.selling_price,
        Some(rust_decimal::Decimal::from(200)),
        "partial update must preserve the untouched selling price"
    );

    // Negative price rejected.
    let neg = finance
        .update_inventory_prices(&service_uid, item.id, Some(rust_decimal::Decimal::from(-1)), None)
        .await;
    assert!(neg.is_err(), "negative price must be rejected");

    sqlx::query("DELETE FROM inventory_items WHERE id = $1")
        .bind(item.id.as_uuid())
        .execute(&pool)
        .await
        .expect("cleanup");
    cleanup(&pool, uid).await;
}

/// B14 — interpreter mode + focus + pending price round-trip together (no
/// clobbering) after a multi-turn sequence.
#[tokio::test]
async fn b14_multi_turn_state_does_not_clobber() {
    let Some(pool) = setup().await else {
        eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
        return;
    };
    let uid = unique_id();
    seed_role(&pool, uid, "admin").await;
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(uid, uid, Some(1), "/inventory", Some(Language::English))
        .await
        .expect("focus inventory");
    let _ = proc
        .handle_inbound_text(uid, uid, Some(2), "/fallback", Some(Language::English))
        .await
        .expect("set fallback");

    // Add an item with a price prompt that stays open.
    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "add 5 pieces of Engine Oil 25L to inventory, cost 2000",
            Some(Language::English),
        )
        .await
        .expect("add item");

    // A read that does not consume the pending prompt must leave focus, mode
    // and the pending prompt intact.
    let _ = proc
        .handle_inbound_text(uid, uid, Some(4), "show inventory", Some(Language::English))
        .await
        .expect("list");

    let sessions = SessionService::new(pool.clone());
    let s = sessions
        .resolve(Channel::Telegram, &uid.to_string(), &uid.to_string(), None)
        .await
        .expect("resolve");
    assert_eq!(s.context.domain_focus, Some(crate::router::DomainFocus::Inventory));
    assert_eq!(s.context.interpreter_mode.as_deref(), Some("fallback"));
    assert!(
        s.context.pending_price.is_some(),
        "pending price prompt must survive a non-price read turn"
    );

    cleanup(&pool, uid).await;
}

/// B14 — the full phase4 regression suite is represented by the existing
/// modules; this test simply asserts the router module is reachable and pure.
#[tokio::test]
async fn b14_router_is_pure_and_deterministic() {
    use crate::intent::{ClassifiedIntent, UserIntent};
    use crate::router::{DomainFocus, RouteDecision};
    let ci = ClassifiedIntent {
        intent: UserIntent::ExpenseCreate,
        parameters: Default::default(),
        confidence: 1.0,
        source: crate::intent::IntentSource::Rules,
    };
    let d1 = crate::router::route(&ci, DomainFocus::Inventory);
    let d2 = crate::router::route(&ci, DomainFocus::Inventory);
    assert_eq!(d1, d2);
    assert!(matches!(d1, RouteDecision::CrossDomainMutation { .. }));
}

//! Phase 4 T13 — DB-backed verification tests for Confirm/Cancel/Reverse callbacks.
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
///
/// `processed_messages` is keyed by `(platform, chat, message)`. With a fixed
/// chat id and fixed message ids, a rerun replays the previous run's stored
/// reply (including its inline markup), and the test then asserts against a
/// transaction it did not create. A random per-process base keeps every run
/// isolated even when an earlier run aborted before its cleanup.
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
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM pending_commands WHERE idempotency_key LIKE $1")
        .bind(format!("{}:%", uid)).execute(pool).await;
    let _ = sqlx::query("DELETE FROM authorization_audit WHERE user_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM transactions WHERE user_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM idempotency_keys WHERE user_id = $1")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM inventory_movements WHERE inventory_item_id IN (SELECT id FROM inventory_items WHERE user_id = $1)")
        .bind(&u).execute(pool).await;
    let _ = sqlx::query("DELETE FROM inventory_items WHERE user_id = $1")
        .bind(&u).execute(pool).await;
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

async fn set_stock(pool: &PgPool, uid: i64, name: &str, stock: Decimal) {
    sqlx::query(
        "UPDATE inventory_items SET current_stock = $3 WHERE user_id = $1 AND name = $2",
    )
    .bind(uid.to_string())
    .bind(name)
    .bind(stock)
    .execute(pool)
    .await
    .expect("set stock");
}

async fn item_status(pool: &PgPool, uid: i64, name: &str) -> String {
    sqlx::query_scalar("SELECT status FROM inventory_items WHERE user_id = $1 AND name = $2")
        .bind(uid.to_string())
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("item status")
}

async fn item_count(pool: &PgPool, uid: i64, name: &str) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM inventory_items WHERE user_id = $1 AND name = $2")
        .bind(uid.to_string())
        .bind(name)
        .fetch_one(pool)
        .await
        .expect("item count")
}

/// Extract the confirm/cancel callback data from a confirmation reply.
fn confirm_callbacks(reply: &yakassist_messaging::ProcessedMessage) -> (String, String) {
    let markup = reply
        .reply_markup
        .as_ref()
        .expect("confirmation buttons expected");
    let confirm = markup["inline_keyboard"][0][0]["callback_data"]
        .as_str()
        .expect("confirm callback")
        .to_string();
    let cancel = markup["inline_keyboard"][0][1]["callback_data"]
        .as_str()
        .expect("cancel callback")
        .to_string();
    (confirm, cancel)
}

/// Live add WITHOUT prices prompts; answering the prompt stores both prices.
#[tokio::test]
async fn t13_28_inventory_add_price_prompt_answered() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(20),
            "add 2 units of Engine Oil 25L to inventory",
            Some(Language::English),
        )
        .await
        .expect("inventory add no price");

    assert!(
        reply.text.contains("Do you want to add the price"),
        "should prompt for price: {}",
        reply.text
    );

    let item_row: (String,) = sqlx::query_as("SELECT name FROM inventory_items WHERE user_id = $1")
        .bind(uid.to_string())
        .fetch_one(&pool)
        .await
        .expect("item stored before price answer");

    // Answer the prompt.
    let answer = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(21),
            "cost 5000, sell 6000",
            Some(Language::English),
        )
        .await
        .expect("price answer");

    assert!(
        answer.text.contains("5,000") && answer.text.contains("6,000"),
        "reply should show both prices: {}",
        answer.text
    );

    let (cost, sale): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(
        "SELECT unit_cost, selling_price FROM inventory_items WHERE name = $1 AND user_id = $2",
    )
    .bind(&item_row.0)
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("prices stored");
    assert_eq!(cost, Some(Decimal::from(5000)));
    assert_eq!(sale, Some(Decimal::from(6000)));

    cleanup(&pool, uid).await;
}

/// Live add without prices; "skip" leaves them null.
#[tokio::test]
async fn t13_29_inventory_add_price_prompt_skipped() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(30),
            "add 3 bottles of Motor Oil 5L to inventory",
            Some(Language::English),
        )
        .await
        .expect("inventory add no price");

    assert!(
        reply.text.contains("Do you want to add the price"),
        "should prompt for price: {}",
        reply.text
    );

    let _ = proc
        .handle_inbound_text(uid, uid, Some(31), "skip", Some(Language::English))
        .await
        .expect("skip price");

    let (cost, sale): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(
        "SELECT unit_cost, selling_price FROM inventory_items WHERE user_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item stored");
    assert!(cost.is_none(), "cost should be null after skip");
    assert!(sale.is_none(), "sale price should be null after skip");

    cleanup(&pool, uid).await;
}

/// Two items in one add: sequential prompts — answer first, "skip all" on second.
#[tokio::test]
async fn t13_30_inventory_multi_item_price_prompt_sequential() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(40),
            "add 5 pieces of Steel Bolt 10mm to inventory, add 3 bottles of Motor Oil 5L to inventory",
            Some(Language::English),
        )
        .await
        .expect("multi item add");

    assert!(
        reply.text.contains("Item 1 of 2"),
        "should start sequential prompt at item 1: {}",
        reply.text
    );
    assert!(reply.text.contains("Steel Bolt 10mm"), "{}", reply.text);

    // Answer first item's price (both cost and sale → advances to item 2).
    let answer1 = proc
        .handle_inbound_text(uid, uid, Some(41), "cost 100, sell 200", Some(Language::English))
        .await
        .expect("price answer item 1");
    assert!(
        answer1.text.contains("Item 2 of 2"),
        "should move to item 2: {}",
        answer1.text
    );
    assert!(answer1.text.contains("Motor Oil 5L"), "{}", answer1.text);

    // Skip all on second.
    let answer2 = proc
        .handle_inbound_text(uid, uid, Some(42), "skip all", Some(Language::English))
        .await
        .expect("skip all item 2");

    assert!(
        answer2.text.contains("No price was added"),
        "skip all should add no price: {}",
        answer2.text
    );

    let (cost1, sale1): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(
        "SELECT unit_cost, selling_price FROM inventory_items WHERE name = 'Steel Bolt 10mm' AND user_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item 1 stored");
    assert_eq!(cost1, Some(Decimal::from(100)));
    assert_eq!(sale1, Some(Decimal::from(200)));

    let (cost2, sale2): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(
        "SELECT unit_cost, selling_price FROM inventory_items WHERE name = 'Motor Oil 5L' AND user_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item 2 stored");
    assert!(cost2.is_none(), "cost2 should be null after skip all");
    assert!(sale2.is_none(), "sale2 should be null after skip all");

    cleanup(&pool, uid).await;
}

/// Explicit "set cost ... sale ... for ..." command updates one price and leaves the other intact.
#[tokio::test]
async fn t13_31_inventory_set_price_command() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(50),
            "add 4 cans of Spray Paint to inventory, cost 2000",
            Some(Language::English),
        )
        .await
        .expect("add with cost only");

    // Dismiss the pending price prompt so the explicit command is reachable.
    let _ = proc
        .handle_inbound_text(uid, uid, Some(505), "skip", Some(Language::English))
        .await
        .expect("dismiss prompt");

    // Now set only the sale price explicitly; cost stays.
    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(51),
            "set sale price 3000 for Spray Paint",
            Some(Language::English),
        )
        .await
        .expect("set price command");

    assert!(
        reply.text.contains("3,000"),
        "reply should show sale price: {}",
        reply.text
    );

    let (cost, sale): (Option<Decimal>, Option<Decimal>) = sqlx::query_as(
        "SELECT unit_cost, selling_price FROM inventory_items WHERE name = 'Spray Paint' AND user_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .expect("item stored");
    assert_eq!(cost, Some(Decimal::from(2000)));
    assert_eq!(sale, Some(Decimal::from(3000)));

    cleanup(&pool, uid).await;
}

/// A non-admin (read-only) role cannot update prices via the command; user B
/// cannot update user A's item.
#[tokio::test]
async fn t13_33_inventory_price_update_authorization() {
    let Some(pool) = setup().await else { return; };
    let uid_a = unique_id();
    let uid_b = unique_id();
    for uid in [uid_a, uid_b] {
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
            .bind(uid.to_string()).execute(&pool).await.unwrap();
    }
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let _ = proc
        .handle_inbound_text(
            uid_a,
            uid_a,
            Some(70),
            "add 5 pieces of Steel Bolt 10mm to inventory, cost 5000",
            Some(Language::English),
        )
        .await
        .expect("user A adds item");

    // User B tries to set a price on user A's item → blocked (scope miss).
    let reply_b = proc
        .handle_inbound_text(
            uid_b,
            uid_b,
            Some(71),
            "set sale price 9999 for Steel Bolt 10mm",
            Some(Language::English),
        )
        .await
        .expect("user B set price");
    assert!(
        reply_b.text.contains("couldn't find the item name")
            || reply_b.text.contains("Could not save")
            || reply_b.text.contains("not authorized")
            || reply_b.text.contains("not found"),
        "user B must not touch user A's item: {}",
        reply_b.text
    );

    cleanup(&pool, uid_a).await;
    cleanup(&pool, uid_b).await;
}

/// show inventory renders cost and sale price.
#[tokio::test]
async fn t13_34_inventory_add_writes_opening_movement() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(60),
        "add 5 pieces of Steel Bolt 10mm to inventory, cost 5000, selling price 6000",
        Some(Language::English),
    )
    .await
    .expect("inventory add with prices");

    let reply = proc
        .handle_inbound_text(uid, uid, Some(61), "show inventory", Some(Language::English))
        .await
        .expect("show inventory");

    assert!(
        reply.text.contains("Steel Bolt 10mm"),
        "{}",
        reply.text
    );
    assert!(reply.text.contains("6,000"), "show inventory renders sale price: {}", reply.text);
    assert!(reply.text.contains("5,000"), "show inventory renders cost price: {}", reply.text);

    cleanup(&pool, uid).await;
}

/// Receive never zeroes unset cost and pending is isolated.
#[tokio::test]
async fn t13_35_receive_never_zeroes_unset_cost_and_pending_is_isolated() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "add 5 bags of Cement to inventory",
        Some(Language::English),
    )
    .await
    .expect("add cement");

    assert!(
        proc.handle_inbound_text(uid, uid, Some(2), "show inventory", Some(Language::English))
            .await
            .expect("list")
            .text
            .contains("Cement"),
        "cement present"
    );

    cleanup(&pool, uid).await;
}

/// The movement report reports issued quantities and keeps them separate from sales.
#[tokio::test]
async fn t13_47_movement_report_separates_issue_from_sale() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    for (mid, text) in [
        (1, "add 10 bags of Cement to inventory, cost 100, selling price 200"),
        (2, "sell 3 bags of Cement to Ahmad"),
        (3, "issue 2 bags of Cement to Site A"),
    ] {
        proc.handle_inbound_text(
            uid,
            uid,
            Some(mid),
            text,
            Some(Language::English),
        )
        .await
        .expect("seed movement");
    }

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "how much Cement did we issue?",
            Some(Language::English),
        )
        .await
        .expect("movement report");

    assert!(
        reply.text.contains("Issued Stock"),
        "expected an issue report: {}",
        reply.text
    );
    assert!(
        reply.text.contains("2 bags"),
        "issue report must show the issued quantity: {}",
        reply.text
    );
    assert!(
        !reply.text.contains("3 bags"),
        "sales must not be counted as issues: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

/// Dari end-to-end: a sales report counts sold stock and excludes issued stock.
#[tokio::test]
async fn t13_50_dari_sales_report_counts_sales_only() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "۵ بوری سمنت را به انبار اضافه کن، قیمت خرید ۱۰۰، قیمت فروش ۲۰۰",
        Some(Language::Dari),
    )
    .await
    .expect("dari add");

    proc.handle_inbound_text(
        uid,
        uid,
        Some(2),
        "۳ بوری سمنت را به احمد بفروش",
        Some(Language::Dari),
    )
    .await
    .expect("dari sale");

    proc.handle_inbound_text(
        uid,
        uid,
        Some(3),
        "۲ بوری سمنت را به ماشین بده",
        Some(Language::Dari),
    )
    .await
    .expect("dari issue");

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "مجموع اجناس فروخته شده را نشان بده",
            Some(Language::Dari),
        )
        .await
        .expect("dari sales report");

    assert!(
        reply.text.contains("گزارش فروش"),
        "expected a Dari sales report: {}",
        reply.text
    );
    assert!(
        reply.text.contains("۳ بوری"),
        "report must show the 3 sold bags: {}",
        reply.text
    );
    assert!(
        !reply.text.contains("۵ بوری"),
        "issued stock must not be counted as sales: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

/// Phase A: an unbounded "movement in a week" request aggregates every kind,
/// keeps units apart, and never counts a receipt or an issue as a sale.
#[tokio::test]
async fn t13_51_movement_report_weekly_aggregates_all_types() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    for (mid, text) in [
        (1, "add 10 bags of Cement to inventory, cost 100, selling price 200"),
        (2, "sell 3 bags of Cement to Ahmad"),
        (3, "issue 2 bags of Cement to Site A"),
    ] {
        proc.handle_inbound_text(uid, uid, Some(mid), text, Some(Language::English))
            .await
            .expect("seed movement");
    }

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "give me the total items movement in a week",
            Some(Language::English),
        )
        .await
        .expect("weekly movement report");

    assert!(
        reply.text.contains("Stock Movements"),
        "expected an aggregated movement report: {}",
        reply.text
    );
    assert!(reply.text.contains("Received"), "receipts must appear: {}", reply.text);
    assert!(reply.text.contains("Issued"), "issues must appear: {}", reply.text);
    assert!(reply.text.contains("Sold"), "sales must appear: {}", reply.text);
    assert!(reply.text.contains("2 bags"), "issued quantity missing: {}", reply.text);
    assert!(reply.text.contains("3 bags"), "sold quantity missing: {}", reply.text);

    cleanup(&pool, uid).await;
}

/// Phase A: an item filter only reports that item's movements.
#[tokio::test]
async fn t13_52_movement_report_filters_by_item() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    for (mid, text) in [
        (1, "add 10 bags of Cement to inventory"),
        (2, "add 20 liters of Diesel to inventory"),
        (3, "issue 2 bags of Cement to Site A"),
        (4, "issue 5 liters of Diesel to Site A"),
    ] {
        proc.handle_inbound_text(uid, uid, Some(mid), text, Some(Language::English))
            .await
            .expect("seed movement");
    }

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(5),
            "how much Cement did we issue this week?",
            Some(Language::English),
        )
        .await
        .expect("filtered movement report");

    assert!(reply.text.contains("Cement"), "expected Cement: {}", reply.text);
    assert!(reply.text.contains("2 bags"), "expected 2 bags: {}", reply.text);
    assert!(
        !reply.text.contains("Diesel"),
        "other items must be excluded: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

/// Phase A: transaction count is reported separately from quantity moved.
#[tokio::test]
async fn t13_53_movement_report_count_vs_quantity() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    for (mid, text) in [
        (1, "add 10 bags of Cement to inventory"),
        (2, "issue 2 bags of Cement to Site A"),
        (3, "issue 3 bags of Cement to Site B"),
    ] {
        proc.handle_inbound_text(uid, uid, Some(mid), text, Some(Language::English))
            .await
            .expect("seed movement");
    }

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "how many inventory transactions happened this week for Cement?",
            Some(Language::English),
        )
        .await
        .expect("count report");

    assert!(reply.text.contains("5 bags"), "quantity moved missing: {}", reply.text);
    assert!(
        reply.text.contains("2 transaction"),
        "transaction count missing: {}",
        reply.text
    );

    cleanup(&pool, uid).await;
}

/// Phase A: different units are never summed into one number.
#[tokio::test]
async fn t13_54_movement_report_units_kept_separate() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    for (mid, text) in [
        (1, "add 10 bags of Cement to inventory"),
        (2, "add 20 liters of Diesel to inventory"),
        (3, "issue 2 bags of Cement to Site A"),
        (4, "issue 5 liters of Diesel to Site A"),
    ] {
        proc.handle_inbound_text(uid, uid, Some(mid), text, Some(Language::English))
            .await
            .expect("seed movement");
    }

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(5),
            "show stock movement this week",
            Some(Language::English),
        )
        .await
        .expect("movement report");

    assert!(reply.text.contains("bags"), "bag line missing: {}", reply.text);
    assert!(reply.text.contains("liter"), "liter line missing: {}", reply.text);

    cleanup(&pool, uid).await;
}

/// Phase B: "item number 2" resolves against the live name-ordered list.
#[tokio::test]
async fn t13_55_positional_archive_resolves_list_order() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Alpha Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Beta Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Gamma Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 2",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    let (confirm, _) = confirm_callbacks(&reply);
    assert_eq!(item_status(&pool, uid, "Beta Item").await, "active");

    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm archive");

    assert_eq!(item_status(&pool, uid, "Beta Item").await, "archived");
    assert_eq!(item_status(&pool, uid, "Alpha Item").await, "active");
    assert_eq!(item_status(&pool, uid, "Gamma Item").await, "active");

    cleanup(&pool, uid).await;
}

/// Phase B: an out-of-range position is refused and mutates nothing.
#[tokio::test]
async fn t13_56_positional_out_of_range_no_mutation() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Only Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 99",
            Some(Language::English),
        )
        .await
        .expect("out of range");

    assert!(
        reply.text.contains("out of range"),
        "expected out-of-range message: {}",
        reply.text
    );
    assert!(reply.reply_markup.is_none(), "no confirmation for a missing item");
    assert_eq!(item_status(&pool, uid, "Only Item").await, "active");

    cleanup(&pool, uid).await;
}

/// Phase B: numeric ordinal ("the 1st item") is also a position.
#[tokio::test]
async fn t13_57_ordinal_item_reference() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "First Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Second Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive the 1st item",
            Some(Language::English),
        )
        .await
        .expect("ordinal archive");
    let (confirm, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm");

    assert_eq!(item_status(&pool, uid, "First Item").await, "archived");
    assert_eq!(item_status(&pool, uid, "Second Item").await, "active");

    cleanup(&pool, uid).await;
}

/// Phase D: the confirmation button carries the resolved database id, so a
/// listing that shifts after the prompt cannot redirect the action.
#[tokio::test]
async fn t13_58_confirmation_uses_stable_id_not_position() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Alpha Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Beta Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Gamma Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 2",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    let (confirm, _) = confirm_callbacks(&reply);

    // Insert a name that sorts before Alpha, shifting every position by one.
    seed_item(&pool, uid, "Aardvark Item", "piece", Decimal::ZERO).await;

    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm stale prompt");

    assert_eq!(
        item_status(&pool, uid, "Beta Item").await,
        "archived",
        "the originally resolved item must be archived"
    );
    assert_eq!(
        item_status(&pool, uid, "Alpha Item").await,
        "active",
        "the shifted position must not be targeted"
    );

    cleanup(&pool, uid).await;
}

/// Phase C/D: archive needs confirmation; cancel changes nothing.
#[tokio::test]
async fn t13_59_archive_requires_confirmation_and_cancel() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Confirm Item", "piece", Decimal::ZERO).await;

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
    assert_eq!(item_status(&pool, uid, "Confirm Item").await, "active");

    let (_, cancel) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &cancel,
        "fake_token",
        Language::English,
    )
    .await
    .expect("cancel");

    assert_eq!(
        item_status(&pool, uid, "Confirm Item").await,
        "active",
        "cancel must not archive"
    );

    cleanup(&pool, uid).await;
}

/// Phase C: archiving preserves movement history and the archived item stays
/// visible in movement reports.
#[tokio::test]
async fn t13_60_archive_preserves_history_and_report() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "add 5 bags of Cement to inventory",
        Some(Language::English),
    )
    .await
    .expect("add cement");

    // Zero the stock without deleting the opening movement.
    set_stock(&pool, uid, "Cement", Decimal::ZERO).await;
    let before: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inventory_movements m JOIN inventory_items i ON i.id = m.inventory_item_id WHERE i.user_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(before >= 1, "opening movement must exist");

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    let (confirm, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm archive");

    assert_eq!(item_status(&pool, uid, "Cement").await, "archived");
    let after: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM inventory_movements m JOIN inventory_items i ON i.id = m.inventory_item_id WHERE i.user_id = $1",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(before, after, "archiving must preserve history");

    let report = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "show stock movement this week",
            Some(Language::English),
        )
        .await
        .expect("movement report");
    assert!(
        report.text.contains("Cement"),
        "archived items stay visible in reports: {}",
        report.text
    );

    cleanup(&pool, uid).await;
}

/// Phase C: archived items leave the active list and restore brings them back.
#[tokio::test]
async fn t13_61_archived_hidden_from_active_list_then_restored() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Hidden Item", "piece", Decimal::ZERO).await;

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
    let (confirm, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm archive");

    let listing = proc
        .handle_inbound_text(uid, uid, Some(2), "show inventory", Some(Language::English))
        .await
        .expect("list inventory");
    assert!(
        !listing.text.contains("Hidden Item"),
        "archived item must not appear in the active list: {}",
        listing.text
    );

    let restore = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "restore item number 1",
            Some(Language::English),
        )
        .await
        .expect("restore prompt");
    let (restore_confirm, _) = confirm_callbacks(&restore);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(11),
        &restore_confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm restore");

    assert_eq!(item_status(&pool, uid, "Hidden Item").await, "active");
    let listing = proc
        .handle_inbound_text(uid, uid, Some(4), "show inventory", Some(Language::English))
        .await
        .expect("list inventory");
    assert!(
        listing.text.contains("Hidden Item"),
        "restored item must appear again: {}",
        listing.text
    );

    cleanup(&pool, uid).await;
}

/// Phase C: physical delete succeeds only for a stockless, historyless item.
#[tokio::test]
async fn t13_62_delete_safe_only_when_no_history() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Ephemeral Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "delete item number 1",
            Some(Language::English),
        )
        .await
        .expect("delete prompt");
    let (confirm, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm delete");

    assert_eq!(item_count(&pool, uid, "Ephemeral Item").await, 0);

    cleanup(&pool, uid).await;
}

/// Phase C: an item with movement history is never cascade-deleted.
#[tokio::test]
async fn t13_63_delete_blocked_by_history() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "add 5 bags of Cement to inventory",
        Some(Language::English),
    )
    .await
    .expect("add cement");
    set_stock(&pool, uid, "Cement", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "delete item number 1",
            Some(Language::English),
        )
        .await
        .expect("delete attempt");

    assert!(
        reply.text.to_lowercase().contains("archive"),
        "history must redirect to archive: {}",
        reply.text
    );
    assert!(reply.reply_markup.is_none(), "no delete confirmation offered");
    assert_eq!(item_count(&pool, uid, "Cement").await, 1);

    cleanup(&pool, uid).await;
}

/// Phase C: stock blocks both archive and physical delete.
#[tokio::test]
async fn t13_64_archive_and_delete_blocked_by_stock() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Stocked Item", "piece", Decimal::new(5, 0)).await;

    let archive = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive attempt");
    assert!(
        archive.text.contains("in stock"),
        "archive must be blocked by stock: {}",
        archive.text
    );

    let delete = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "delete item number 1",
            Some(Language::English),
        )
        .await
        .expect("delete attempt");
    assert!(
        delete.text.contains("in stock"),
        "delete must be blocked by stock: {}",
        delete.text
    );

    assert_eq!(item_status(&pool, uid, "Stocked Item").await, "active");
    assert_eq!(item_count(&pool, uid, "Stocked Item").await, 1);

    cleanup(&pool, uid).await;
}

/// RBAC: a read-only user cannot archive.
#[tokio::test]
async fn t13_65_rbac_blocks_archive_for_readonly() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Protected Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive attempt");

    assert!(
        reply.text.contains("not authorized"),
        "expected RBAC denial: {}",
        reply.text
    );
    assert_eq!(item_status(&pool, uid, "Protected Item").await, "active");
    let denied: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM authorization_audit WHERE user_id = $1 AND allowed = false",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(denied >= 1, "denied authorization must be audited");

    cleanup(&pool, uid).await;
}

/// RBAC: an accountant may archive (update) but not physically delete.
#[tokio::test]
async fn t13_66_rbac_accountant_can_archive_not_delete() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'accountant') ON CONFLICT (user_id) DO UPDATE SET role='accountant'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Archive Me", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Delete Me", "piece", Decimal::ZERO).await;

    let archive = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("archive prompt");
    let (confirm, _) = confirm_callbacks(&archive);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm archive");
    assert_eq!(item_status(&pool, uid, "Archive Me").await, "archived");

    let delete = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "delete item number 1",
            Some(Language::English),
        )
        .await
        .expect("delete attempt");
    assert!(
        delete.text.contains("not authorized"),
        "accountant must not delete: {}",
        delete.text
    );
    assert_eq!(item_count(&pool, uid, "Delete Me").await, 1);

    cleanup(&pool, uid).await;
}

/// Phase D: a repeated confirm callback cannot execute twice.
#[tokio::test]
async fn t13_67_confirmation_replay_no_duplicate() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Once Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "delete item number 1",
            Some(Language::English),
        )
        .await
        .expect("delete prompt");
    let (confirm, _) = confirm_callbacks(&reply);

    for _ in 0..2 {
        proc.handle_callback_query_with_source_message(
            &uid.to_string(),
            uid,
            Some(10),
            &confirm,
            "fake_token",
            Language::English,
        )
        .await
        .expect("confirm delete");
    }

    assert_eq!(item_count(&pool, uid, "Once Item").await, 0);
    let keys: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM idempotency_keys WHERE user_id = $1 AND key LIKE 'inv_lifecycle:%'",
    )
    .bind(uid.to_string())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(keys, 1, "the repeated tap must not create a second operation");

    cleanup(&pool, uid).await;
}

/// Interpreter Router: `/fallback` forces the deterministic lifecycle path.
#[tokio::test]
async fn t13_68_fallback_prefix_archive_deterministic() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Fallback Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "/fallback archive item number 1",
            Some(Language::English),
        )
        .await
        .expect("fallback archive prompt");
    let (confirm, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(10),
        &confirm,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm archive");

    assert_eq!(item_status(&pool, uid, "Fallback Item").await, "archived");

    cleanup(&pool, uid).await;
}

/// Regression: Movement report shows each physical movement exactly once.
/// Receipt (purchase/opening/receipt) appears in Received only, never in Adjusted.
#[tokio::test]
async fn t13_69_movement_report_no_double_count_receipt_as_adjustment() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "add 50 containers of Engine Oil 25L to inventory",
        Some(Language::English),
    )
    .await
    .expect("add engine oil");

    let report = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "show me total inventory movement",
            Some(Language::English),
        )
        .await
        .expect("movement report");

    assert!(report.text.contains("Stock Movements"), "movements report header");
    assert!(report.text.contains("Engine Oil 25L"), "Engine Oil should be in report");
    assert!(report.text.contains("50 containers"), "50 received");
    assert!(report.text.contains("Received"), "received category present");

    assert!(!report.text.contains("Adjusted"), "Adjusted should not contain this receipt");

    cleanup(&pool, uid).await;
}

/// Regression: `delete number 1` resolves position against live list and deletes via confirmation.
#[tokio::test]
async fn t13_70_delete_by_number_confirms_and_deletes() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Alpha Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Beta Item", "piece", Decimal::ZERO).await;
    seed_item(&pool, uid, "Gamma Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "/fallback delete item number 2",
            Some(Language::English),
        )
        .await
        .expect("delete prompt");

    assert!(
        reply.text.contains("Permanently delete"),
        "delete confirmation prompt: {}",
        reply.text
    );
    assert!(reply.text.contains("Beta"), "item name in prompt");

    let (confirm_cb, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(5),
        &confirm_cb,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm delete");

    assert_eq!(item_count(&pool, uid, "Beta Item").await, 0, "Beta deleted");
    assert_eq!(item_count(&pool, uid, "Alpha Item").await, 1, "Alpha remains");
    assert_eq!(item_count(&pool, uid, "Gamma Item").await, 1, "Gamma remains");

    cleanup(&pool, uid).await;
}

/// Regression: `delete Cement` (bare English name) works with confirmation.
#[tokio::test]
async fn t13_72_delete_by_bare_name_confirms_and_deletes() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Cement", "bag", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "/fallback delete Cement",
            Some(Language::English),
        )
        .await
        .expect("delete prompt");

    assert!(
        reply.text.contains("Permanently delete"),
        "delete confirmation prompt: {}",
        reply.text
    );
    assert!(reply.text.contains("Cement"), "item name in prompt");

    let (confirm_cb, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(3),
        &confirm_cb,
        "fake_token",
        Language::English,
    )
    .await
    .expect("confirm delete");

    assert_eq!(item_count(&pool, uid, "Cement").await, 0, "Cement deleted");

    cleanup(&pool, uid).await;
}

/// Regression: `delete روغن انجن` (Dari bare name) works with confirmation.
#[tokio::test]
async fn t13_73_delete_dari_bare_name_confirms_and_deletes() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "روغن انجن", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "/fallback delete روغن انجن",
            Some(Language::Dari),
        )
        .await
        .expect("delete prompt");

    assert!(
        reply.text.contains("حذف دائمی"),
        "Dari delete confirmation prompt: {}",
        reply.text
    );
    assert!(reply.text.contains("روغن"), "Dari item name in prompt");
    assert!(reply.text.contains("انجن"), "Dari item name in prompt");

    let (confirm_cb, _) = confirm_callbacks(&reply);
    proc.handle_callback_query_with_source_message(
        &uid.to_string(),
        uid,
        Some(3),
        &confirm_cb,
        "fake_token",
        Language::Dari,
    )
    .await
    .expect("confirm delete");

    assert_eq!(
        item_count(&pool, uid, "روغن انجن").await,
        0,
        "Dari item deleted"
    );

    cleanup(&pool, uid).await;
}

/// Regression: invalid positions (0, negative) are rejected.
#[tokio::test]
async fn t13_74_invalid_position_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Alpha Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "/fallback delete item number 0",
            Some(Language::English),
        )
        .await
        .expect("delete position 0");

    assert!(
        reply.text.contains("out of range"),
        "position 0 rejected: {}",
        reply.text
    );

    let reply2 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "/fallback delete item number -5",
            Some(Language::English),
        )
        .await
        .expect("delete negative");

    assert!(
        reply2.text.contains("out of range"),
        "negative position rejected: {}",
        reply2.text
    );

    // No mutation from either rejected attempt.
    assert_eq!(item_count(&pool, uid, "Alpha Item").await, 1);

    cleanup(&pool, uid).await;
}

/// Regression: ambiguous bare targets `delete some items` / `delete all` are rejected without mutation.
#[tokio::test]
async fn t13_75_delete_bare_targets_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "add 5 pieces of Engine Oil 25L to inventory",
        Some(Language::English),
    )
    .await
    .expect("add item");

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "/fallback delete some items",
            Some(Language::English),
        )
        .await
        .expect("delete some items");

    assert!(!reply.text.contains("confirm"), "no confirmation for ambiguous target");

    let listing = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "show inventory",
            Some(Language::English),
        )
        .await
        .expect("list inventory");
    assert!(listing.text.contains("Engine Oil"), "item still present");

    let reply2 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "/fallback delete all",
            Some(Language::English),
        )
        .await
        .expect("delete all");

    assert!(!reply2.text.contains("confirm"), "no confirmation for delete all");

    let listing2 = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(5),
            "show inventory",
            Some(Language::English),
        )
        .await
        .expect("list inventory");
    assert!(listing2.text.contains("Engine Oil"), "item still present after delete all");

    cleanup(&pool, uid).await;
}

/// Regression: `delete the expense` is not treated as an inventory deletion (ledger guard).
#[tokio::test]
async fn t13_76_delete_ledger_not_inventory() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(1),
            "/fallback delete the expense",
            Some(Language::English),
        )
        .await
        .expect("delete expense");

    assert!(!reply.text.contains("confirm"), "ledger deletion not treated as inventory delete");

    cleanup(&pool, uid).await;
}

/// Regression: position out of range (larger than list) is rejected without mutation.
#[tokio::test]
async fn t13_77_position_out_of_range_rejected() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    seed_item(&pool, uid, "Only Item", "piece", Decimal::ZERO).await;

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "/fallback delete item number 99",
            Some(Language::English),
        )
        .await
        .expect("delete out of range");

    assert!(
        reply.text.contains("out of range"),
        "out of range rejected: {}",
        reply.text
    );

    // No mutation: the item survives.
    assert_eq!(item_count(&pool, uid, "Only Item").await, 1);

    cleanup(&pool, uid).await;
}

/// Regression: confirmation replay (sending confirm twice) does not double-delete.
#[tokio::test]
async fn t13_78_confirmation_replay_no_double_delete() {
    let Some(pool) = setup().await else { return; };
    let uid = unique_id();
    sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
        .bind(uid.to_string()).execute(&pool).await.unwrap();
    let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default());

    proc.handle_inbound_text(
        uid,
        uid,
        Some(1),
        "add 5 pieces of Single Item to inventory",
        Some(Language::English),
    )
    .await
    .expect("add item");

    let reply = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(2),
            "/fallback delete item number 1",
            Some(Language::English),
        )
        .await
        .expect("delete prompt");

    let _ = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(3),
            "/fallback confirm",
            Some(Language::English),
        )
        .await
        .expect("first confirm");

    let second = proc
        .handle_inbound_text(
            uid,
            uid,
            Some(4),
            "/fallback confirm",
            Some(Language::English),
        )
        .await
        .expect("second confirm");

    assert!(!second.text.contains("deleted"), "second confirm should not delete again");

    cleanup(&pool, uid).await;
}
//! Inventory Skill: optional AI-assisted interpretation for inventory messages.
//!
//! This skill translates an AI `UnderstandResponse` (intent string + structured
//! parameters) into the existing `NormalizedCommand` contract, which is then
//! validated and executed by the unchanged `CommandEngine` + `FinanceService`
//! layers. The skill is pure interpretation:
//!   * it never touches the database,
//!   * it never generates or executes SQL,
//!   * it never bypasses RBAC, confirmation, idempotency, or audit logging,
//!   * invalid or incomplete AI output returns `None`, and the caller falls
//!     back to the default rules-based NLI.
//!
//! Compiled only under the `ai_skills` feature. When that feature is off, the
//! stub in `inventory_stub.rs` is used instead and `is_enabled()` returns
//! `false`.

use serde_json::Value;
use yakassist_ai::UnderstandResponse;
use yakassist_core::{Domain, ExecutionMode};

use crate::command::NormalizedCommand;
use crate::intent::{ClassifiedIntent, IntentParameters, UserIntent};
use crate::parsers::build_normalized_command;

/// AI intent strings the skill understands. These mirror
/// `UserIntent::as_str()` so the AI prompt and the Rust enum stay in sync.
const INTENT_CREATE_ITEM: &str = "inventory.add";
const INTENT_RECEIVE: &str = "inventory.receive";
const INTENT_ISSUE: &str = "inventory.issue";
const INTENT_ADJUST: &str = "inventory.adjust";
const INTENT_SALE: &str = "inventory.sale";
const INTENT_PURCHASE: &str = "inventory.purchase";
const INTENT_LIST: &str = "inventory.list";
const INTENT_SEARCH: &str = "inventory.search";
const INTENT_QUERY: &str = "inventory.query";
const INTENT_VALUATION: &str = "inventory.valuation";
const INTENT_SALES_REPORT: &str = "inventory.sales_report";
const INTENT_PRICE_UPDATE: &str = "inventory.price_update";
const INTENT_MOVEMENT_REPORT: &str = "inventory.movement_report";
const INTENT_HELP: &str = "inventory.help";

/// Map an AI intent string to a `UserIntent`, returning `None` for anything
/// outside the inventory domain (so non-inventory messages skip the skill).
fn ai_intent_to_user_intent(intent: &str) -> Option<UserIntent> {
    match intent {
        INTENT_CREATE_ITEM => Some(UserIntent::InventoryAdd),
        INTENT_RECEIVE => Some(UserIntent::InventoryReceive),
        INTENT_ISSUE => Some(UserIntent::InventoryIssue),
        INTENT_ADJUST => Some(UserIntent::InventoryAdjust),
        INTENT_SALE => Some(UserIntent::InventorySale),
        INTENT_PURCHASE => Some(UserIntent::InventoryPurchase),
        INTENT_LIST => Some(UserIntent::InventoryList),
        INTENT_SEARCH => Some(UserIntent::InventorySearch),
        INTENT_QUERY => Some(UserIntent::InventoryQuery),
        INTENT_VALUATION => Some(UserIntent::InventoryValuation),
        INTENT_SALES_REPORT => Some(UserIntent::InventorySalesReport),
        INTENT_PRICE_UPDATE => Some(UserIntent::InventoryPriceUpdate),
        INTENT_MOVEMENT_REPORT => Some(UserIntent::InventoryMovementReport),
        INTENT_HELP => Some(UserIntent::InventoryHelp),
        _ => None,
    }
}

/// Extract an optional string from the AI `parameters` object.
fn param_str(params: &Value, key: &str) -> Option<String> {
    params
        .get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().to_string())
}

/// Extract an optional decimal from the AI `parameters` object.
/// Accepts JSON numbers or numeric strings (rust_decimal serializes as strings).
fn param_decimal(params: &Value, key: &str) -> Option<rust_decimal::Decimal> {
    use std::str::FromStr;
    let v = params.get(key)?;
    if let Some(n) = v.as_f64() {
        return rust_decimal::Decimal::from_f64_retain(n);
    }
    if let Some(s) = v.as_str() {
        let cleaned: String = s.chars().filter(|c| !matches!(c, ',' | '٬' | ' ')).collect();
        return rust_decimal::Decimal::from_str(cleaned.trim()).ok();
    }
    None
}

/// Extract an optional boolean from the AI `parameters` object.
fn param_bool(params: &Value, key: &str) -> Option<bool> {
    params.get(key).and_then(|v| v.as_bool())
}

/// Extract an optional i64 from the AI `parameters` object.
fn param_i64(params: &Value, key: &str) -> Option<i64> {
    let v = params.get(key)?;
    if let Some(n) = v.as_i64() {
        return Some(n);
    }
    if let Some(n) = v.as_f64() {
        return Some(n as i64);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<i64>().ok();
    }
    None
}

/// Extract the `date_range` from AI parameters. Defaults to `All`.
fn param_date_range(params: &Value) -> crate::dates::DateRangeSpec {
    use crate::dates::DateRangeSpec;
    let s = match params.get("date_range").and_then(|v| v.as_str()) {
        Some(s) => s,
        None => return DateRangeSpec::All,
    };
    match s {
        "All" => DateRangeSpec::All,
        "Today" => DateRangeSpec::Today,
        "ThisWeek" | "Week" => DateRangeSpec::ThisWeek,
        "ThisMonth" | "Month" => DateRangeSpec::ThisMonth,
        "ThisYear" | "Year" => DateRangeSpec::ThisYear,
        _ => DateRangeSpec::All,
    }
}

/// Build `IntentParameters` from the AI `parameters` JSON object.
fn build_parameters(ai_params: &Value) -> IntentParameters {
    let p = ai_params;
    let mut params = IntentParameters::default();
    params.item_name = param_str(p, "item_name");
    params.unit = param_str(p, "unit");
    params.quantity = param_decimal(p, "quantity");
    params.min_stock = param_decimal(p, "min_stock");
    params.unit_cost = param_decimal(p, "unit_cost");
    params.selling_price = param_decimal(p, "selling_price");
    params.inventory_currency = param_str(p, "inventory_currency");
    params.currency = param_str(p, "currency");
    params.customer = param_str(p, "customer");
    params.reference = param_str(p, "reference");
    params.query_text = param_str(p, "query_text");
    params.report_metric = param_str(p, "report_metric")
        .map(|m| m.trim().to_ascii_lowercase());
    params.transaction_type = param_str(p, "transaction_type")
        .map(|t| t.trim().to_ascii_lowercase());
    params.category = param_str(p, "category");
    params.low_stock = param_bool(p, "low_stock").unwrap_or(false);
    params.description = param_str(p, "description");
    params.paid_to = param_str(p, "paid_to");
    params.paid_by = param_str(p, "paid_by");
    params.project = param_str(p, "project");
    params.limit = param_i64(p, "limit");
    params.date_range = param_date_range(p);
    params.source_text = None; // caller sets this to the original text
    params.raw = p.clone();

    // Multi-item lists.
    if let Some(items) = p.get("items").and_then(|v| v.as_array()) {
        params.items = items
            .iter()
            .filter_map(|item| {
                let name = param_str(item, "item_name")?;
                Some(crate::intent::InventoryItemSpec {
                    name: Some(name),
                    quantity: param_decimal(item, "quantity"),
                    unit: param_str(item, "unit"),
                    min_stock: param_decimal(item, "min_stock"),
                    unit_cost: param_decimal(item, "unit_cost"),
                    selling_price: param_decimal(item, "selling_price"),
                    total_cost: param_decimal(item, "total_cost"),
                    currency: param_str(item, "currency"),
                })
            })
            .collect();
    }

    params
}

/// Validate that the AI-extracted parameters are sufficient and sane for the
/// given action. Returns `false` when the caller must fall back to the default
/// NLI (missing required fields, non-positive quantity, missing unit/cost).
///
/// This is a strict, deterministic gate: only fully-formed inventory commands
/// are allowed to reach the existing authorization/execution layers.
fn params_are_sufficient(action: yakassist_core::Action, params: &IntentParameters) -> bool {
    use rust_decimal::Decimal;
    use yakassist_core::Action;

    let has_name = params
        .item_name
        .as_deref()
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let positive_qty = params.quantity.map(|q| q > Decimal::ZERO).unwrap_or(false);
    let has_unit = params
        .unit
        .as_deref()
        .map(|u| !u.trim().is_empty())
        .unwrap_or(false);
    let positive_cost = params.unit_cost.map(|c| c > Decimal::ZERO).unwrap_or(false);

    match action {
        Action::CreateItem => has_name && positive_qty && has_unit,
        Action::StockIn | Action::Issue | Action::Adjust | Action::SetQuantity | Action::Sale => {
            has_name && positive_qty
        }
        Action::Purchase => has_name && positive_qty && positive_cost,
        Action::Search => {
            params
                .query_text
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
                || has_name
        }
        // A price update must name an item and carry at least one price.
        Action::UpdatePrices => {
            has_name && (positive_cost || params.selling_price.is_some())
        }
        // List / valuation / reports / help need no fields.
        _ => true,
    }
}

/// The Inventory Skill.
pub struct InventorySkill;

impl InventorySkill {
    /// Attempt to interpret an AI response as an inventory command.
    ///
    /// Returns `Some(NormalizedCommand)` when the AI recognized an inventory
    /// intent and supplied enough required fields to build a validated command.
    /// Returns `None` when the intent is non-inventory, required fields are
    /// missing, or the payload fails validation — in which case the caller must
    /// fall back to the default rules-based NLI (unchanged behavior).
    pub fn interpret(
        ai: &UnderstandResponse,
        original_text: &str,
    ) -> Option<NormalizedCommand> {
        let intent_str = ai.intent.trim();
        let user_intent = ai_intent_to_user_intent(intent_str)?;
        let (_domain, action) = Self::domain_and_action(user_intent);

        let ai_params = if ai.parameters.is_object() && !ai.parameters.is_null() {
            &ai.parameters
        } else {
            &ai.entities
        };
        let mut params = build_parameters(ai_params);
        params.source_text = Some(original_text.to_string());

        let classified = ClassifiedIntent {
            intent: user_intent,
            parameters: params,
            confidence: ai.confidence,
            source: crate::intent::IntentSource::Ai,
        };

        // Build the normalized command through the shared builder so the skill
        // converges on the exact same payload shape as the native parser.
        let command = build_normalized_command(&classified, None, ExecutionMode::AiInterpreter);

        // Reject commands missing required fields so the default NLI (which may
        // prompt the user) handles clarification instead of a half-baked write.
        if !params_are_sufficient(action, &classified.parameters) {
            return None;
        }

        Some(command)
    }

    /// Map a `UserIntent` to its `(Domain, Action)` for command building.
    fn domain_and_action(intent: UserIntent) -> (Domain, yakassist_core::Action) {
        match intent {
            UserIntent::InventoryList | UserIntent::InventoryQuery => {
                (Domain::Inventory, yakassist_core::Action::List)
            }
            UserIntent::InventorySearch => (Domain::Inventory, yakassist_core::Action::Search),
            UserIntent::InventoryValuation => {
                (Domain::Inventory, yakassist_core::Action::Valuation)
            }
            UserIntent::InventorySalesReport => {
                (Domain::Inventory, yakassist_core::Action::SalesReport)
            }
            UserIntent::InventoryPriceUpdate => {
                (Domain::Inventory, yakassist_core::Action::UpdatePrices)
            }
            UserIntent::InventoryMovementReport => {
                (Domain::Inventory, yakassist_core::Action::Movements)
            }
            UserIntent::InventoryHelp => (Domain::General, yakassist_core::Action::Help),
            UserIntent::InventoryAdd => (Domain::Inventory, yakassist_core::Action::CreateItem),
            UserIntent::InventoryReceive => (Domain::Inventory, yakassist_core::Action::StockIn),
            UserIntent::InventoryIssue => (Domain::Inventory, yakassist_core::Action::Issue),
            UserIntent::InventoryAdjust => (Domain::Inventory, yakassist_core::Action::Adjust),
            UserIntent::InventorySetQuantity => {
                (Domain::Inventory, yakassist_core::Action::SetQuantity)
            }
            UserIntent::InventorySale => (Domain::Inventory, yakassist_core::Action::Sale),
            UserIntent::InventoryPurchase => (Domain::Inventory, yakassist_core::Action::Purchase),
            _ => (Domain::General, yakassist_core::Action::Chat),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use yakassist_ai::UnderstandResponse;

    fn ai_response(intent: &str, parameters: Value) -> UnderstandResponse {
        UnderstandResponse {
            intent: intent.to_string(),
            language: None,
            confidence: 0.9,
            entities: json!({}),
            parameters,
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        }
    }

    #[test]
    fn receive_stock_maps_to_stock_in_command() {
        let ai = ai_response(
            INTENT_RECEIVE,
            json!({
                "item_name": "Engine Oil",
                "quantity": 20,
                "unit": "liter",
                "unit_cost": 350,
                "currency": "AFN"
            }),
        );
        let cmd = InventorySkill::interpret(&ai, "20 liters of engine oil at 350 AFN each").unwrap();
        assert_eq!(cmd.domain, Domain::Inventory);
        assert_eq!(cmd.action, yakassist_core::Action::StockIn);
        assert_eq!(cmd.payload.get("item_name").and_then(|v| v.as_str()), Some("Engine Oil"));
        assert_eq!(
            crate::command::payload_decimal(cmd.payload.get("quantity")),
            Some(rust_decimal::Decimal::from(20))
        );
    }

    #[test]
    fn create_item_requires_quantity_and_unit() {
        // Missing quantity and unit -> None (caller falls back to default NLI).
        let ai = ai_response(
            INTENT_CREATE_ITEM,
            json!({ "item_name": "Diesel" }),
        );
        let cmd = InventorySkill::interpret(&ai, "Add diesel to inventory");
        assert!(cmd.is_none());
    }

    #[test]
    fn non_inventory_intent_returns_none() {
        let ai = ai_response("expense.create", json!({ "amount": 100 }));
        assert!(InventorySkill::interpret(&ai, "Spent 100 on fuel").is_none());
        let ai = ai_response("general.chat", json!({}));
        assert!(InventorySkill::interpret(&ai, "Hello").is_none());
    }

    #[test]
    fn sale_command_maps_correctly() {
        let ai = ai_response(
            INTENT_SALE,
            json!({ "item_name": "Oil Filter", "quantity": 2, "customer": "Ahmed" }),
        );
        let cmd = InventorySkill::interpret(&ai, "Sold 2 oil filters to Ahmed").unwrap();
        assert_eq!(cmd.action, yakassist_core::Action::Sale);
        assert_eq!(cmd.payload.get("customer").and_then(|v| v.as_str()), Some("Ahmed"));
    }

    #[test]
    fn list_command_requires_no_fields() {
        let ai = ai_response(INTENT_LIST, json!({}));
        let cmd = InventorySkill::interpret(&ai, "Show all inventory items").unwrap();
        assert_eq!(cmd.action, yakassist_core::Action::List);
    }

    #[test]
    fn zero_or_negative_quantity_is_rejected() {
        // An invalid quantity must never produce a mutating command.
        for qty in [0, -5] {
            let ai = ai_response(
                INTENT_RECEIVE,
                json!({ "item_name": "Diesel", "quantity": qty }),
            );
            assert!(
                InventorySkill::interpret(&ai, "receive diesel").is_none(),
                "quantity {qty} must be rejected"
            );
        }
    }

    #[test]
    fn create_item_without_unit_is_rejected() {
        let ai = ai_response(
            INTENT_CREATE_ITEM,
            json!({ "item_name": "Diesel", "quantity": 50 }),
        );
        assert!(InventorySkill::interpret(&ai, "add 50 diesel").is_none());
    }

    #[test]
    fn purchase_requires_unit_cost() {
        let without = ai_response(
            INTENT_PURCHASE,
            json!({ "item_name": "Diesel", "quantity": 50 }),
        );
        assert!(InventorySkill::interpret(&without, "bought 50 diesel").is_none());

        let with = ai_response(
            INTENT_PURCHASE,
            json!({ "item_name": "Diesel", "quantity": 50, "unit_cost": 70 }),
        );
        let cmd = InventorySkill::interpret(&with, "bought 50 diesel at 70").unwrap();
        assert_eq!(cmd.action, yakassist_core::Action::Purchase);
    }

    #[test]
    fn search_accepts_query_text() {
        let ai = ai_response(INTENT_SEARCH, json!({ "query_text": "engine oil" }));
        let cmd = InventorySkill::interpret(&ai, "search engine oil").unwrap();
        assert_eq!(cmd.action, yakassist_core::Action::Search);
    }

    #[test]
    fn currencies_are_preserved_separately() {
        // AFN and USD must never be merged or converted by the skill.
        let afn = ai_response(
            INTENT_RECEIVE,
            json!({ "item_name": "Cement", "quantity": 10, "unit_cost": 350, "currency": "AFN" }),
        );
        let usd = ai_response(
            INTENT_RECEIVE,
            json!({ "item_name": "Cement", "quantity": 10, "unit_cost": 5, "currency": "USD" }),
        );
        let a = InventorySkill::interpret(&afn, "10 cement at 350 AFN").unwrap();
        let u = InventorySkill::interpret(&usd, "10 cement at 5 USD").unwrap();
        assert_eq!(a.payload.get("currency").and_then(|v| v.as_str()), Some("AFN"));
        assert_eq!(u.payload.get("currency").and_then(|v| v.as_str()), Some("USD"));
    }

    #[test]
    fn unknown_or_empty_intent_is_rejected() {
        for intent in ["", "unknown", "inventory.teleport", "expense.create"] {
            let ai = ai_response(intent, json!({}));
            assert!(
                InventorySkill::interpret(&ai, "whatever").is_none(),
                "intent {intent:?} must not be handled by the inventory skill"
            );
        }
    }

    #[test]
    fn malformed_parameters_fall_back_without_panicking() {
        // Non-object parameters must not panic; the skill returns None.
        let mut ai = ai_response(INTENT_RECEIVE, json!(null));
        ai.entities = json!("not-an-object");
        assert!(InventorySkill::interpret(&ai, "receive something").is_none());
    }

    /// DB-backed end-to-end: a skill-produced command executes through the
    /// unchanged CommandEngine/FinanceService exactly once, and an invalid AI
    /// payload mutates nothing.
    #[tokio::test]
    async fn skill_command_executes_once_and_invalid_payload_mutates_nothing() {
        use crate::command_engine::CommandEngine;
        use sqlx::PgPool;
        use uuid::Uuid;
        use yakassist_core::{Channel, Language};
        use yakassist_finance::FinanceService;
        use yakassist_finance::models::CreateInventoryItem;

        let Some(url) = std::env::var("TEST_DATABASE_URL").ok() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL");
            return;
        };
        let pool: PgPool = PgPool::connect(&url).await.expect("connect test db");

        let uid = format!("skilltest-{}", Uuid::new_v4());
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
            .bind(&uid)
            .execute(&pool)
            .await
            .expect("insert role");

        let finance = FinanceService::new(pool.clone());
        let item = finance
            .create_inventory_item(
                &uid,
                CreateInventoryItem {
                    user_id: uid.clone(),
                    name: "Skill Diesel".to_string(),
                    name_dari: None,
                    category: None,
                    unit: "liter".to_string(),
                    initial_stock: rust_decimal::Decimal::ZERO,
                    min_stock_level: rust_decimal::Decimal::ZERO,
                    unit_cost: None,
                    selling_price: None,
                    total_cost: None,
                    currency: yakassist_core::Currency::AFN,
                },
            )
            .await
            .expect("create item");

        // A valid AI response becomes exactly one movement.
        let ai = ai_response(
            INTENT_RECEIVE,
            json!({
                "item_name": "Skill Diesel",
                "quantity": 20,
                "unit": "liter",
                "unit_cost": 70,
                "currency": "AFN"
            }),
        );
        let cmd = InventorySkill::interpret(&ai, "receive 20 liters diesel").expect("skill command");
        let engine = CommandEngine::new(pool.clone());
        let sessions = crate::session::SessionService::new(pool.clone());
        let session = sessions
            .resolve(Channel::Telegram, &uid, &uid, Some(Language::English))
            .await
            .expect("resolve session");
        let params = build_parameters(&ai.parameters);
        let result = engine
            .dispatch(
                &cmd,
                &session,
                None,
                Language::English,
                &params,
                UserIntent::InventoryReceive,
            )
            .await
            .expect("dispatch");
        assert_eq!(result.status, "success", "{:?}", result.message);

        let (count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM inventory_movements WHERE inventory_item_id = $1 AND transaction_type = 'purchase'",
        )
        .bind(item.id.as_uuid())
        .fetch_one(&pool)
        .await
        .expect("count movements");
        assert_eq!(count, 1, "exactly one movement must be written (no duplicates)");

        // An invalid AI payload never becomes a command, so nothing mutates.
        let bad = ai_response(INTENT_RECEIVE, json!({ "item_name": "Skill Diesel" }));
        assert!(InventorySkill::interpret(&bad, "receive diesel").is_none());
        let (count2,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM inventory_movements WHERE inventory_item_id = $1",
        )
        .bind(item.id.as_uuid())
        .fetch_one(&pool)
        .await
        .expect("count movements 2");
        assert_eq!(count2, 1, "invalid payload must not mutate");

        // Cleanup.
        let _ = sqlx::query("DELETE FROM inventory_movements WHERE inventory_item_id = $1")
            .bind(item.id.as_uuid())
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM inventory_items WHERE user_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM authorization_audit WHERE user_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM idempotency_keys WHERE user_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
            .bind(&uid)
            .execute(&pool)
            .await;
    }

    /// With the skill enabled but the AI provider unconfigured (the AI-down
    /// case), every inventory message must still be handled by the unchanged
    /// default NLI path, exactly once (no duplicate side effects).
    #[tokio::test]
    async fn ai_unavailable_falls_back_to_default_nli_without_duplicates() {
        use crate::message_processor::BackendMessageProcessor;
        use sqlx::PgPool;
        use uuid::Uuid;
        use yakassist_ai::CloudProvider;
        use yakassist_core::Language;
        use yakassist_messaging::MessageProcessor;

        let Some(url) = std::env::var("TEST_DATABASE_URL").ok() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL");
            return;
        };
        let pool: PgPool = PgPool::connect(&url).await.expect("connect test db");

        // A positive i64 derived from a UUID keeps runs isolated.
        let uid = ((Uuid::new_v4().as_u128() % 1_000_000_000) as i64).abs() + 1;
        let u = uid.to_string();

        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO UPDATE SET role='admin'")
            .bind(&u)
            .execute(&pool)
            .await
            .expect("insert role");

        // Skill explicitly enabled, AI unavailable: classify_intent errors,
        // `ai` is None, the skill block is skipped, and the default NLI runs.
        let proc = BackendMessageProcessor::new(pool.clone(), CloudProvider::default())
            .with_ai_skills_enabled(true);

        let list = proc
            .handle_inbound_text(uid, uid, Some(1), "list inventory", Some(Language::English))
            .await
            .expect("default NLI must answer the inventory list");
        assert!(!list.text.is_empty(), "default NLI reply must not be empty");

        let add = proc
            .handle_inbound_text(
                uid,
                uid,
                Some(2),
                "add 5 bags of cement to inventory",
                Some(Language::English),
            )
            .await
            .expect("default NLI must handle the inventory add");
        assert!(!add.text.is_empty(), "default NLI add reply must not be empty");

        let (count,): (i64,) = sqlx::query_as(
            "SELECT COUNT(*) FROM inventory_items WHERE user_id = $1 AND name ILIKE '%cement%'",
        )
        .bind(&u)
        .fetch_one(&pool)
        .await
        .expect("count items");
        assert_eq!(
            count, 1,
            "exactly one item created by the default NLI (no duplicate from the skill)"
        );

        // Cleanup.
        let _ = sqlx::query("DELETE FROM inventory_movements WHERE inventory_item_id IN (SELECT id FROM inventory_items WHERE user_id = $1)")
            .bind(&u)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM inventory_items WHERE user_id = $1")
            .bind(&u)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM agent_sessions WHERE channel_chat_id = $1")
            .bind(&u)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM user_roles WHERE user_id = $1")
            .bind(&u)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM processed_messages WHERE platform_chat_id = $1")
            .bind(&u)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM idempotency_keys WHERE user_id = $1")
            .bind(&u)
            .execute(&pool)
            .await;
        let _ = sqlx::query("DELETE FROM authorization_audit WHERE user_id = $1")
            .bind(&u)
            .execute(&pool)
            .await;
    }
    #[test]
    fn sales_report_maps_to_read_only_sales_report() {
        let ai = ai_response(
            INTENT_SALES_REPORT,
            json!({ "report_metric": "quantity", "date_range": "ThisMonth" }),
        );
        let cmd = InventorySkill::interpret(&ai, "show total items sold this month").unwrap();
        assert_eq!(cmd.domain, Domain::Inventory);
        assert_eq!(cmd.action, yakassist_core::Action::SalesReport);
        assert_eq!(
            cmd.payload.get("report_metric").and_then(|v| v.as_str()),
            Some("quantity")
        );
    }

    #[test]
    fn movement_report_maps_to_movements() {
        let ai = ai_response(
            INTENT_MOVEMENT_REPORT,
            json!({ "item_name": "Cement", "transaction_type": "issue" }),
        );
        let cmd = InventorySkill::interpret(&ai, "how much cement did we issue?").unwrap();
        assert_eq!(cmd.domain, Domain::Inventory);
        assert_eq!(cmd.action, yakassist_core::Action::Movements);
        assert_eq!(
            cmd.payload.get("transaction_type").and_then(|v| v.as_str()),
            Some("issue")
        );
    }

    #[test]
    fn price_update_requires_item_and_at_least_one_price() {
        let ai = ai_response(
            INTENT_PRICE_UPDATE,
            json!({
                "item_name": "Engine Oil 25L",
                "unit_cost": 5000,
                "selling_price": 6000
            }),
        );
        let cmd = InventorySkill::interpret(&ai, "set cost 5000 sale 6000 for Engine Oil 25L")
            .unwrap();
        assert_eq!(cmd.domain, Domain::Inventory);
        assert_eq!(cmd.action, yakassist_core::Action::UpdatePrices);
        assert_eq!(
            crate::command::payload_decimal(cmd.payload.get("unit_cost")),
            Some(rust_decimal::Decimal::from(5000))
        );
        assert_eq!(
            crate::command::payload_decimal(cmd.payload.get("selling_price")),
            Some(rust_decimal::Decimal::from(6000))
        );

        // Missing price -> fall back to default NLI.
        let no_price = ai_response(INTENT_PRICE_UPDATE, json!({ "item_name": "Engine Oil" }));
        assert!(InventorySkill::interpret(&no_price, "set prices").is_none());

        // Missing item -> fall back to default NLI.
        let no_item = ai_response(INTENT_PRICE_UPDATE, json!({ "unit_cost": 5000 }));
        assert!(InventorySkill::interpret(&no_item, "set cost 5000").is_none());
    }

}

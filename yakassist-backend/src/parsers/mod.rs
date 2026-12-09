//! Parsers module: AI interpreter + native Rust fallback.

pub mod ai;
pub mod native;

pub use ai::AiInterpreter;
pub use native::NativeRustParser;

use crate::command::{NormalizedCommand, clean_item_name};
use crate::intent::{ClassifiedIntent, IntentParameters, UserIntent};
use crate::session::AgentSession;
use serde_json::{Value, json};
use yakassist_core::{AppResult, Domain, ExecutionMode};

/// Unified result of interpreting a user message via either AI or native parser.
#[derive(Debug, Clone)]
pub struct Interpreted {
    pub intent: UserIntent,
    pub params: IntentParameters,
    pub command: NormalizedCommand,
    pub mode: ExecutionMode,
    pub confidence: f32,
}

/// Shared payload builder: turns a classified intent into a `NormalizedCommand`.
/// Used by BOTH AI and Direct paths so they converge on identical payloads.
pub fn build_normalized_command(
    classified: &ClassifiedIntent,
    session: Option<&AgentSession>,
    mode: ExecutionMode,
) -> NormalizedCommand {
    let p = &classified.parameters;
    let (domain, action) = match classified.intent {
        UserIntent::InventoryList | UserIntent::InventoryQuery => {
            (Domain::Inventory, yakassist_core::Action::List)
        }
        UserIntent::InventorySearch => (Domain::Inventory, yakassist_core::Action::Search),
        UserIntent::InventoryValuation => (Domain::Inventory, yakassist_core::Action::Valuation),
        UserIntent::InventorySalesReport => {
            (Domain::Inventory, yakassist_core::Action::SalesReport)
        }
        UserIntent::InventoryPriceUpdate => {
            (Domain::Inventory, yakassist_core::Action::UpdatePrices)
        }
        UserIntent::InventoryMovementReport => {
            (Domain::Inventory, yakassist_core::Action::Movements)
        }
        UserIntent::InventoryArchive => {
            (Domain::Inventory, yakassist_core::Action::ArchiveItem)
        }
        UserIntent::InventoryDelete => {
            (Domain::Inventory, yakassist_core::Action::DeleteItem)
        }
        UserIntent::InventoryRestore => {
            (Domain::Inventory, yakassist_core::Action::RestoreItem)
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
        UserIntent::ExpenseList | UserIntent::ExpenseSearch => {
            (Domain::Expense, yakassist_core::Action::ListExpenses)
        }
        UserIntent::ExpenseSummary | UserIntent::CombinedSummary => {
            (Domain::Expense, yakassist_core::Action::ListExpenses)
        }
        UserIntent::IncomeList => (Domain::Expense, yakassist_core::Action::ListIncome),
        UserIntent::IncomeSummary => (Domain::Expense, yakassist_core::Action::SummarizeIncome),
        UserIntent::ExpenseCreate | UserIntent::IncomeCreate => {
            (Domain::Expense, yakassist_core::Action::Create)
        }
        UserIntent::MemoryStore => (Domain::Memory, yakassist_core::Action::Store),
        UserIntent::MemorySearch => (Domain::Memory, yakassist_core::Action::SearchMemory),
        UserIntent::Help => (Domain::General, yakassist_core::Action::Help),
        UserIntent::GeneralChat => (Domain::General, yakassist_core::Action::Chat),
        UserIntent::TransactionReversal => (Domain::Expense, yakassist_core::Action::Reverse),
        UserIntent::AdminAssignRole => (Domain::Admin, yakassist_core::Action::AssignRole),
        UserIntent::AdminRecordExchangeRate => (Domain::Admin, yakassist_core::Action::RecordExchangeRate),
        UserIntent::AdminCreateAccount => (Domain::Admin, yakassist_core::Action::CreateAccount),
        _ => (Domain::General, yakassist_core::Action::Chat),
    };

    let mut payload = serde_json::Map::new();

    if let Some(n) = &p.item_name {
        payload.insert("item_name".to_string(), json!(clean_item_name(n)));
    }
    if let Some(u) = &p.unit {
        payload.insert("unit".to_string(), json!(u));
    }
    if let Some(q) = p.quantity {
        payload.insert("quantity".to_string(), json!(q));
    }
    if let Some(c) = p.unit_cost {
        payload.insert("unit_cost".to_string(), json!(c));
    }
    if let Some(s) = p.selling_price {
        payload.insert("selling_price".to_string(), json!(s));
    }
    if let Some(c) = &p.inventory_currency {
        payload.insert("currency".to_string(), json!(c.to_uppercase()));
    } else if let Some(c) = &p.currency {
        payload.insert("currency".to_string(), json!(c.to_uppercase()));
    }
    if let Some(m) = p.min_stock {
        payload.insert("min_stock".to_string(), json!(m));
    }
    if p.low_stock {
        payload.insert("low_stock".to_string(), json!(true));
    }
    if !p.items.is_empty() {
        let cleaned: Vec<Value> = p
            .items
            .iter()
            .map(|s| {
                json!({
                    "item_name": s.name.as_ref().map(|n| clean_item_name(n)),
                    "quantity": s.quantity,
                    "unit": s.unit,
                    "min_stock": s.min_stock,
                    "unit_cost": s.unit_cost,
                    "selling_price": s.selling_price,
                    "total_cost": s.total_cost,
                    "currency": s.currency.as_ref().map(|c| c.to_uppercase()),
                })
            })
            .collect();
        payload.insert("items".to_string(), json!(cleaned));
    }
    // Carry a single item's lot total at the top level too, so the engine's
    // single-item path does not need to reach into the items array.
    if p.items.len() == 1 {
        if let Some(total) = p.items[0].total_cost {
            payload.insert("total_cost".to_string(), json!(total));
        }
    }

    if let Some(a) = p.amount {
        payload.insert("amount".to_string(), json!(a));
    }
    if let Some(description) = &p.description {
        if !description.trim().is_empty() {
            payload.insert("description".to_string(), json!(description));
        }
    }
    if let Some(transaction_type) = &p.transaction_type {
        payload.insert("transaction_type".to_string(), json!(transaction_type));
    }
    if let Some(reference) = &p.reference {
        payload.insert("reference".to_string(), json!(reference));
    }
    if let Some(c) = &p.currency {
        if !payload.contains_key("currency") {
            payload.insert("currency".to_string(), json!(c.to_uppercase()));
        }
    }
    if let Some(c) = &p.category {
        payload.insert("category".to_string(), json!(c));
    }
    if let Some(pt) = &p.paid_to {
        payload.insert("paid_to".to_string(), json!(pt));
    }
    if let Some(pb) = &p.paid_by {
        payload.insert("paid_by".to_string(), json!(pb));
    }
    if let Some(pr) = &p.project {
        payload.insert("project".to_string(), json!(pr));
    }
    if let Some(q) = &p.query_text {
        payload.insert("query".to_string(), json!(q));
    }
    if let Some(cust) = &p.customer {
        payload.insert("customer".to_string(), json!(cust));
    }
    if let Some(lim) = p.limit {
        payload.insert("limit".to_string(), json!(lim));
    }
    if let Some(metric) = &p.report_metric {
        payload.insert("report_metric".to_string(), json!(metric));
    }

    if let Some(u) = &p.target_user_id {
        payload.insert("target_user_id".to_string(), json!(u));
    }
    if let Some(r) = &p.new_role {
        payload.insert("new_role".to_string(), json!(r));
    }
    if let Some(c) = &p.from_currency {
        payload.insert("from_currency".to_string(), json!(c));
    }
    if let Some(c) = &p.to_currency {
        payload.insert("to_currency".to_string(), json!(c));
    }
    if let Some(r) = p.rate {
        payload.insert("rate".to_string(), json!(r));
    }
    if let Some(n) = &p.account_name {
        payload.insert("account_name".to_string(), json!(n));
    }
    if let Some(t) = &p.account_type {
        payload.insert("account_type".to_string(), json!(t));
    }

    if let Some(position) = p.position {
        payload.insert("position".to_string(), json!(position));
    }

    payload.insert(
        "date_range".to_string(),
        json!(format!("{:?}", p.date_range)),
    );
    if matches!(
        classified.intent,
        UserIntent::ExpenseCreate
            | UserIntent::IncomeCreate
            | UserIntent::InventoryAdd
            | UserIntent::InventoryReceive
            | UserIntent::InventoryIssue
            | UserIntent::InventoryAdjust
            | UserIntent::InventorySale
            | UserIntent::InventoryPurchase
    ) {
        let original_text = p
            .source_text
            .as_deref()
            .or_else(|| p.raw.as_str())
            .filter(|text| !text.trim().is_empty());
        if let Some(original_text) = original_text {
            payload.insert("original_text".to_string(), json!(original_text));
        }
    }

    let needs_item = payload
        .get("item_name")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().is_empty())
        .unwrap_or(true);
    if needs_item
        && (domain == Domain::Inventory)
        && (action == yakassist_core::Action::Adjust || action == yakassist_core::Action::StockIn)
    {
        if let Some(s) = session {
            if let Some(last) = s.context.last_item_name.clone() {
                payload.insert("item_name".to_string(), json!(last));
            }
            let needs_unit = payload
                .get("unit")
                .and_then(|v| v.as_str())
                .map(|s| s.trim().is_empty())
                .unwrap_or(true);
            if needs_unit {
                if let Some(u) = s.context.last_unit.clone() {
                    payload.insert("unit".to_string(), json!(u));
                }
            }
        }
    }

    // Clarification requirements
    let mut clarification_required = false;
    let mut clarification_question = None;
    match (domain, action) {
        (
            Domain::Inventory,
            yakassist_core::Action::CreateItem
            | yakassist_core::Action::StockIn
            | yakassist_core::Action::Adjust
            | yakassist_core::Action::Sale
            | yakassist_core::Action::Purchase
            | yakassist_core::Action::Issue
            | yakassist_core::Action::Return,
        ) => {
            let has_item = payload
                .get("item_name")
                .and_then(|v| v.as_str())
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
                || payload
                    .get("items")
                    .and_then(|v| v.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(false);
            let has_qty = crate::command::payload_decimal(payload.get("quantity"))
                .map(|q| q > rust_decimal::Decimal::ZERO)
                .unwrap_or(false)
                || payload
                    .get("items")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter().any(|i| {
                            crate::command::payload_decimal(i.get("quantity"))
                                .map(|q| q > rust_decimal::Decimal::ZERO)
                                .unwrap_or(false)
                        })
                    })
                    .unwrap_or(false);
            if !has_item {
                clarification_required = true;
                clarification_question = Some(if classified.intent == UserIntent::InventoryAdd {
                    // language not passed; default english-ish handled by caller? keep english
                    "Please include the item name.".to_string()
                } else {
                    "Please include the item name.".to_string()
                });
            } else if !has_qty && action != yakassist_core::Action::CreateItem {
                if !(payload
                    .get("items")
                    .and_then(|v| v.as_array())
                    .map(|a| !a.is_empty())
                    .unwrap_or(false))
                {
                    clarification_required = true;
                    clarification_question = Some("Please include the quantity.".to_string());
                }
            }
        }
        (Domain::Admin, yakassist_core::Action::AssignRole) => {
            if payload.get("target_user_id").is_none() || payload.get("new_role").is_none() {
                clarification_required = true;
                clarification_question = Some("Please include target user id and new role.".to_string());
            }
        }
        (Domain::Admin, yakassist_core::Action::RecordExchangeRate) => {
            if payload.get("from_currency").is_none()
                || payload.get("to_currency").is_none()
                || payload.get("rate").is_none()
            {
                clarification_required = true;
                clarification_question = Some("Please include from, to, and rate.".to_string());
            }
        }
        (Domain::Admin, yakassist_core::Action::CreateAccount) => {
            if payload.get("account_name").is_none()
                || payload.get("account_type").is_none()
                || payload.get("from_currency").is_none()
            {
                clarification_required = true;
                clarification_question = Some("Please include account name, type, and currency.".to_string());
            }
        }
        (Domain::Expense, yakassist_core::Action::Create) => {
            if payload.get("amount").is_none()
                || payload.get("amount").map(|v| v.is_null()).unwrap_or(true)
            {
                clarification_required = true;
                clarification_question =
                    Some("Please include the amount, e.g. 'paid 10,000 AFN'.".to_string());
            }
        }
        _ => {}
    }

    NormalizedCommand {
        request_id: yakassist_core::RecordId::new(),
        session_id: session
            .map(|s| s.id)
            .unwrap_or_else(yakassist_core::RecordId::new),
        domain,
        action,
        payload: Value::Object(payload),
        confidence: Some(classified.confidence),
        clarification_required,
        clarification_question,
        execution_mode: mode,
    }
}

#[cfg(test)]
mod routing_tests {
    use super::*;

    #[test]
    fn classified_expense_creation_reaches_transaction_input_with_dari_details() {
        let original = "یک مصرف جدید ثبت کن: مبلغ ۱۰۰ افغانی بابت خرید تیل آزمایشی، پرداخت به احمد، تاریخ امروز.";
        let classified = crate::intent::classify(original, None, yakassist_core::Language::Dari);
        let cmd = build_normalized_command(&classified, None, ExecutionMode::DirectRust);
        let description = cmd.payload["description"].as_str();
        let original_text = cmd.payload["original_text"].as_str();

        assert_eq!(description, Some("خرید تیل آزمایشی"));
        assert_eq!(original_text, Some(original));
        assert_ne!(description, original_text);
    }

    #[test]
    fn simple_intent_source_text_falls_back_from_null_raw() {
        let mut classified = crate::intent::ClassifiedIntent::simple(
            UserIntent::ExpenseCreate,
            0.9,
            crate::intent::IntentSource::Rules,
        );
        classified.parameters.source_text = Some("original telegram input".to_string());
        let cmd = build_normalized_command(&classified, None, ExecutionMode::DirectRust);
        assert_eq!(cmd.payload["original_text"], "original telegram input");
    }

    fn income_summary_ai() -> yakassist_ai::UnderstandResponse {
        yakassist_ai::UnderstandResponse {
            intent: "income.summary".to_string(),
            language: None,
            confidence: 0.95,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({}),
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        }
    }

    #[test]
    fn income_list_and_summary_map_to_income_actions() {
        let list = crate::intent::classify("Show income records", None, yakassist_core::Language::English);
        let list_cmd = build_normalized_command(&list, None, ExecutionMode::DirectRust);
        assert_eq!(list_cmd.domain, Domain::Expense);
        assert_eq!(list_cmd.action, yakassist_core::Action::ListIncome);
        assert!(crate::command::validate(&list_cmd).is_ok());
        assert_eq!(
            crate::permissions::command_permission(&list_cmd),
            ("expense", "list", false)
        );

        let summary = crate::intent::classify("Total income this month", None, yakassist_core::Language::English);
        let summary_cmd = build_normalized_command(&summary, None, ExecutionMode::DirectRust);
        assert_eq!(summary_cmd.domain, Domain::Expense);
        assert_eq!(summary_cmd.action, yakassist_core::Action::SummarizeIncome);
        assert!(crate::command::validate(&summary_cmd).is_ok());
        assert_eq!(
            crate::permissions::command_permission(&summary_cmd),
            ("expense", "list", false)
        );

        // AI summaries must resolve to the dedicated summary action, not the
        // combined/list route.
        let ai = crate::intent::classify("income", Some(&income_summary_ai()), yakassist_core::Language::English);
        assert_eq!(ai.intent, UserIntent::IncomeSummary);
        let ai_cmd = build_normalized_command(&ai, None, ExecutionMode::DirectRust);
        assert_eq!(ai_cmd.action, yakassist_core::Action::SummarizeIncome);
        assert_eq!(
            crate::permissions::command_permission(&ai_cmd),
            ("expense", "list", false)
        );
    }

    #[test]
    fn combined_summary_maps_to_combined_read_only_route() {
        let classified = crate::intent::classify(
            "مجموع عواید و مصارف ثبت‌شده را جداگانه نشان بده",
            None,
            yakassist_core::Language::Dari,
        );
        assert_eq!(classified.intent, UserIntent::CombinedSummary);
        let cmd = build_normalized_command(&classified, None, ExecutionMode::DirectRust);
        assert_eq!(cmd.domain, Domain::Expense);
        assert_eq!(cmd.action, yakassist_core::Action::ListExpenses);
        assert!(crate::command::validate(&cmd).is_ok());
        assert_eq!(
            crate::permissions::command_permission(&cmd),
            ("expense", "list", false)
        );
    }

    fn normalized_expense(text: &str, language: yakassist_core::Language) -> NormalizedCommand {
        let classified = crate::intent::classify(text, None, language);
        build_normalized_command(&classified, None, ExecutionMode::DirectRust)
    }

    #[test]
    fn dari_expense_purpose_and_original_text_survive_normalization() {
        let original = "یک مصرف جدید ثبت کن: مبلغ ۱۰۰ افغانی بابت خرید تیل آزمایشی، پرداخت به احمد، تاریخ امروز.";
        let cmd = normalized_expense(original, yakassist_core::Language::Dari);
        assert_eq!(cmd.payload["description"], "خرید تیل آزمایشی");
        assert_eq!(cmd.payload["original_text"], original);
    }

    #[test]
    fn english_expense_purpose_and_original_text_survive_normalization() {
        let original =
            "Record a new expense: amount 100 AFN for vehicle fuel purchase, paid to Ahmad, today.";
        let cmd = normalized_expense(original, yakassist_core::Language::English);
        assert_eq!(cmd.payload["description"], "vehicle fuel purchase");
        assert_eq!(cmd.payload["original_text"], original);
    }

    #[test]
    fn missing_expense_purpose_does_not_copy_instruction_into_description() {
        let original = "یک مصرف جدید ثبت کن: مبلغ ۱۰۰ افغانی، پرداخت به احمد، تاریخ امروز.";
        let cmd = normalized_expense(original, yakassist_core::Language::Dari);
        assert!(cmd.payload.get("description").is_none());
        assert_eq!(cmd.payload["original_text"], original);
    }

    #[test]
    fn reverse_without_reference_is_valid_and_targets_latest() {
        let classified = crate::intent::classify(
            "reverse last transaction",
            None,
            yakassist_core::Language::English,
        );
        assert_eq!(classified.intent, UserIntent::TransactionReversal);
        let cmd = build_normalized_command(&classified, None, ExecutionMode::DirectRust);
        assert_eq!(cmd.domain, Domain::Expense);
        assert_eq!(cmd.action, yakassist_core::Action::Reverse);
        assert!(cmd.payload.get("reference").is_none());
        assert!(
            crate::command::validate(&cmd).is_ok(),
            "reversing the latest transaction needs no reference"
        );
    }

    #[test]
    fn reverse_with_reference_carries_it_in_payload() {
        let classified = crate::intent::classify(
            "reverse TXN-12345",
            None,
            yakassist_core::Language::English,
        );
        assert_eq!(classified.intent, UserIntent::TransactionReversal);
        let cmd = build_normalized_command(&classified, None, ExecutionMode::DirectRust);
        assert_eq!(cmd.payload["reference"], "TXN-12345");
        assert!(crate::command::validate(&cmd).is_ok());
    }
}

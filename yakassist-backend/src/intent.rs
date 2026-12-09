//! Structured intent recognition.
//!
//! Two classifiers run for every message:
//!   1. the AI classifier (natural language, handles paraphrases), and
//!   2. a deterministic rule-based fallback for common financial requests.
//!
//! The rules protect the assistant from model drift: "What are today's
//! expenses?" is recognised even when the model is unavailable, slow, or
//! returns a slightly different entity shape. A clear financial request is
//! never downgraded to a generic clarification just because the model was
//! vague.

use chrono::Duration;
use rust_decimal::Decimal;
use serde_json::Value;
use std::str::FromStr;
use yakassist_ai::UnderstandResponse;
use yakassist_core::Language;

use crate::dates::{self, DateRangeSpec};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserIntent {
    GeneralChat,
    Help,
    ExpenseList,
    ExpenseSummary,
    ExpenseCreate,
    ExpenseUpdate,
    ExpenseDelete,
    ExpenseSearch,
    IncomeList,
    IncomeSummary,
    CombinedSummary,
    IncomeCreate,
    BalanceQuery,
    CashflowQuery,
    EmployeeQuery,
    ContractorQuery,
    MachineryQuery,
    InventoryQuery,
    InventoryList,
    InventoryHelp,
    InventoryAdd,
    InventoryReceive,
    InventoryIssue,
    InventoryAdjust,
    /// Set stock to an absolute target quantity (not a delta).
    InventorySetQuantity,
    InventorySale,
    InventoryPurchase,
    InventorySearch,
    InventoryValuation,
    /// Reporting: quantities/revenue sold (not a stock movement).
    InventorySalesReport,
    /// Update an existing item's cost and/or selling price.
    InventoryPriceUpdate,
    /// Report stock movements (issued/sold/purchased) for an item.
    InventoryMovementReport,
    /// Soft-delete an inventory item (archive; history is preserved).
    InventoryArchive,
    /// Physically delete an inventory item only when it is safe to do so.
    InventoryDelete,
    /// Restore an archived inventory item to the active list.
    InventoryRestore,
    ReportGenerate,
    MemoryStore,
    MemorySearch,
    TransactionReversal,
    AdminAssignRole,
    AdminRecordExchangeRate,
    AdminCreateAccount,
    Unknown,
}

impl UserIntent {
    pub fn as_str(self) -> &'static str {
        match self {
            UserIntent::GeneralChat => "general.chat",
            UserIntent::Help => "help",
            UserIntent::ExpenseList => "expense.list",
            UserIntent::ExpenseSummary => "expense.summary",
            UserIntent::ExpenseCreate => "expense.create",
            UserIntent::ExpenseUpdate => "expense.update",
            UserIntent::ExpenseDelete => "expense.delete",
            UserIntent::ExpenseSearch => "expense.search",
            UserIntent::IncomeList => "income.list",
            UserIntent::IncomeSummary => "income.summary",
            UserIntent::CombinedSummary => "finance.combined_summary",
            UserIntent::IncomeCreate => "income.create",
            UserIntent::BalanceQuery => "balance.query",
            UserIntent::CashflowQuery => "cashflow.query",
            UserIntent::EmployeeQuery => "employee.query",
            UserIntent::ContractorQuery => "contractor.query",
            UserIntent::MachineryQuery => "machinery.query",
            UserIntent::InventoryQuery => "inventory.query",
            UserIntent::InventoryList => "inventory.list",
            UserIntent::InventoryHelp => "inventory.help",
            UserIntent::InventoryAdd => "inventory.add",
            UserIntent::InventoryReceive => "inventory.receive",
            UserIntent::InventoryIssue => "inventory.issue",
            UserIntent::InventoryAdjust => "inventory.adjust",
            UserIntent::InventorySetQuantity => "inventory.set_quantity",
            UserIntent::InventorySale => "inventory.sale",
            UserIntent::InventoryPurchase => "inventory.purchase",
            UserIntent::InventorySearch => "inventory.search",
            UserIntent::InventoryValuation => "inventory.valuation",
            UserIntent::InventorySalesReport => "inventory.sales_report",
            UserIntent::InventoryPriceUpdate => "inventory.price_update",
            UserIntent::InventoryMovementReport => "inventory.movement_report",
            UserIntent::InventoryArchive => "inventory.archive",
            UserIntent::InventoryDelete => "inventory.delete",
            UserIntent::InventoryRestore => "inventory.restore",
            UserIntent::ReportGenerate => "report.generate",
            UserIntent::MemoryStore => "memory.store",
            UserIntent::MemorySearch => "memory.search",
            UserIntent::TransactionReversal => "transaction.reversal",
            UserIntent::AdminAssignRole => "admin.assign_role",
            UserIntent::AdminRecordExchangeRate => "admin.record_exchange_rate",
            UserIntent::AdminCreateAccount => "admin.create_account",
            UserIntent::AdminAssignRole => "admin.assign_role",
            UserIntent::AdminRecordExchangeRate => "admin.record_exchange_rate",
            UserIntent::AdminCreateAccount => "admin.create_account",
            UserIntent::Unknown => "unknown",
        }
    }

    pub fn is_expense_query(self) -> bool {
        matches!(
            self,
            UserIntent::ExpenseList | UserIntent::ExpenseSummary | UserIntent::ExpenseSearch
        )
    }
}

/// A single inventory item extracted from a multi-item request.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct InventoryItemSpec {
    pub name: Option<String>,
    pub quantity: Option<Decimal>,
    pub unit: Option<String>,
    pub min_stock: Option<Decimal>,
    pub unit_cost: Option<Decimal>,
    pub selling_price: Option<Decimal>,
    /// A lot total the user stated without a per-unit marker (e.g. Dari
    /// "مبلغ ۵۰۰۰" for 120 liters). Kept separate from `unit_cost` because
    /// dividing it would invent a per-unit price the user never stated.
    pub total_cost: Option<Decimal>,
    pub currency: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntentParameters {
    pub date_range: DateRangeSpec,
    pub category: Option<String>,
    pub paid_to: Option<String>,
    pub paid_by: Option<String>,
    pub project: Option<String>,
    pub limit: Option<i64>,
    pub amount: Option<Decimal>,
    pub currency: Option<String>,
    pub description: Option<String>,
    pub transaction_type: Option<String>,
    pub reference: Option<String>,
    pub query_text: Option<String>,
    // Inventory-specific
    pub item_name: Option<String>,
    pub unit: Option<String>,
    pub quantity: Option<Decimal>,
    pub min_stock: Option<Decimal>,
    pub low_stock: bool,
    pub unit_cost: Option<Decimal>,
    pub selling_price: Option<Decimal>,
    pub inventory_currency: Option<String>,
    pub customer: Option<String>,
    pub items: Vec<InventoryItemSpec>,
    pub target_user_id: Option<String>,
    pub new_role: Option<String>,
    pub from_currency: Option<String>,
    pub to_currency: Option<String>,
    pub rate: Option<Decimal>,
    pub account_name: Option<String>,
    pub account_type: Option<String>,
    /// Sales report metric: "quantity", "revenue", "cogs" or "by_item".
    pub report_metric: Option<String>,
    /// 1-based position of an item in the user's active inventory listing
    /// ("item number 4", "4th item"). Resolved against the live list; never a
    /// database id.
    pub position: Option<i64>,
    pub raw: Value,
    pub source_text: Option<String>,
}

impl Default for IntentParameters {
    fn default() -> Self {
        Self {
            date_range: DateRangeSpec::All,
            category: None,
            paid_to: None,
            paid_by: None,
            project: None,
            limit: None,
            amount: None,
            currency: None,
            description: None,
            transaction_type: None,
            reference: None,
            query_text: None,
            item_name: None,
            unit: None,
            quantity: None,
            min_stock: None,
            low_stock: false,
            unit_cost: None,
            selling_price: None,
            inventory_currency: None,
            customer: None,
            items: vec![],
            target_user_id: None,
            new_role: None,
            from_currency: None,
            to_currency: None,
            rate: None,
            account_name: None,
            account_type: None,
            report_metric: None,
            position: None,
            raw: Value::Null,
            source_text: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IntentSource {
    Ai,
    Rules,
    AiAndRules,
    Default,
}

#[derive(Debug, Clone)]
pub struct ClassifiedIntent {
    pub intent: UserIntent,
    pub parameters: IntentParameters,
    pub confidence: f32,
    pub source: IntentSource,
}

impl ClassifiedIntent {
    pub fn simple(intent: UserIntent, confidence: f32, source: IntentSource) -> Self {
        Self {
            intent,
            parameters: IntentParameters::default(),
            confidence,
            source,
        }
    }
}

/// Classify a message, combining AI output with deterministic rules.
pub fn classify(text: &str, ai: Option<&UnderstandResponse>, _lang: Language) -> ClassifiedIntent {
    let rule = rule_based(text);
    let ai_intent = ai.and_then(from_ai);

    let mut classified = match (rule, ai_intent) {
        (Some(rule), Some(ai)) => {
            // Rules win for clear financial requests; the AI only fills in
            // parameters it understood better (payee, limit, ...).
            if matches!(ai.intent, UserIntent::GeneralChat | UserIntent::Unknown)
                && !matches!(rule.intent, UserIntent::GeneralChat | UserIntent::Unknown)
            {
                rule
            } else if matches!(rule.intent, UserIntent::GeneralChat)
                && !matches!(ai.intent, UserIntent::GeneralChat | UserIntent::Unknown)
            {
                ai
            } else {
                let intent = choose_intent(rule.intent, ai.intent);
                let mut parameters = rule.parameters.clone();
                merge_parameters(&mut parameters, &ai.parameters);
                ClassifiedIntent {
                    intent,
                    parameters,
                    confidence: ai.confidence.max(rule.confidence),
                    source: IntentSource::AiAndRules,
                }
            }
        }
        (Some(rule), None) => rule,
        (None, Some(ai)) => ai,
        (None, None) => ClassifiedIntent::simple(UserIntent::Unknown, 0.0, IntentSource::Default),
    };
    if classified.parameters.source_text.is_none() {
        classified.parameters.source_text = Some(text.to_string());
    }
    // An explicit date in the user's own message outranks one the model
    // inferred. Without this, a message saying "today" can be stored with the
    // model's guessed absolute date (often the UTC day) and land on the wrong
    // business day. `All` is left alone because "همه"/"all" is not a specific
    // date and should not override a real one.
    if let Some(spec) = parse_date_from_text(&dates::normalize_fa(text)) {
        if spec != DateRangeSpec::All {
            classified.parameters.date_range = spec;
        }
    }
    classified
}

fn choose_intent(rule: UserIntent, ai: UserIntent) -> UserIntent {
    if rule == ai {
        return rule;
    }
    // A stock movement the rules recognised must not be replaced by a plain
    // expense/income record. Example: "we bought 120 liters of diesel for
    // 9600 AFN, record it" is an inventory receipt (qty + unit + item), not
    // an expense — even if the model labels it expense.create.
    if matches!(
        ai,
        UserIntent::ExpenseCreate | UserIntent::IncomeCreate
    ) && matches!(
        rule,
        UserIntent::InventoryAdd
            | UserIntent::InventoryReceive
            | UserIntent::InventoryIssue
            | UserIntent::InventoryPurchase
            | UserIntent::InventorySale
            | UserIntent::InventoryAdjust
    ) {
        return rule;
    }
    // Explicit inventory reporting/price phrases are deterministic; a generic
    // expense/income label from the model must not swallow them.
    if matches!(ai, UserIntent::ExpenseCreate | UserIntent::IncomeCreate)
        && matches!(
            rule,
            UserIntent::InventorySalesReport
                | UserIntent::InventoryMovementReport
                | UserIntent::InventoryPriceUpdate
        )
    {
        return rule;
    }
    // Inventory lifecycle commands (archive/delete/restore) are explicit
    // mutations recognised by the rules. Never let a generic expense/income
    // label from the model downgrade them ("delete item number 4" must not
    // become expense.delete).
    if matches!(
        rule,
        UserIntent::InventoryArchive | UserIntent::InventoryDelete | UserIntent::InventoryRestore
    ) && !matches!(
        ai,
        UserIntent::InventoryArchive | UserIntent::InventoryDelete | UserIntent::InventoryRestore
    ) {
        return rule;
    }
    // A create/update/delete operation is never downgraded to a read query by
    // the rule fallback when the AI recognised an explicit mutation.
    if matches!(
        ai,
        UserIntent::ExpenseCreate
            | UserIntent::IncomeCreate
            | UserIntent::ExpenseUpdate
            | UserIntent::ExpenseDelete
            | UserIntent::TransactionReversal
    ) {
        return ai;
    }
    // Keep summary intents more specific than their corresponding list intents.
    if ai == UserIntent::IncomeSummary && rule == UserIntent::IncomeList {
        return ai;
    }
    if rule == UserIntent::IncomeSummary && ai == UserIntent::IncomeList {
        return rule;
    }
    if ai == UserIntent::CombinedSummary
        && matches!(rule, UserIntent::ExpenseList | UserIntent::IncomeList)
    {
        return ai;
    }
    // A summary is more specific than a plain list.
    if ai == UserIntent::ExpenseSummary && rule == UserIntent::ExpenseList {
        return ai;
    }
    if rule == UserIntent::ExpenseSummary && ai == UserIntent::ExpenseList {
        return rule;
    }
    // Inventory mutations (add/adjust/sale/purchase) must not be downgraded to
    // read queries (list/query/help) when the AI recognised an explicit stock
    // movement.
    if matches!(
        ai,
        UserIntent::InventoryAdd
            | UserIntent::InventoryAdjust
            | UserIntent::InventoryReceive
            | UserIntent::InventoryIssue
            | UserIntent::InventorySale
            | UserIntent::InventoryPurchase
    ) && matches!(
        rule,
        UserIntent::InventoryList
            | UserIntent::InventoryQuery
            | UserIntent::InventoryHelp
            | UserIntent::InventorySale
            | UserIntent::InventoryPurchase
            | UserIntent::InventoryAdjust
            | UserIntent::InventoryAdd
    ) {
        return ai;
    }
    rule
}

fn merge_parameters(target: &mut IntentParameters, source: &IntentParameters) {
    if target.date_range == DateRangeSpec::All && source.date_range != DateRangeSpec::All {
        target.date_range = source.date_range.clone();
    }
    if target.category.is_none() {
        target.category = source.category.clone();
    }
    if target.paid_to.is_none() {
        target.paid_to = source.paid_to.clone();
    }
    if target.paid_by.is_none() {
        target.paid_by = source.paid_by.clone();
    }
    if target.project.is_none() {
        target.project = source.project.clone();
    }
    if target.limit.is_none() {
        target.limit = source.limit;
    }
    if target.amount.is_none() {
        target.amount = source.amount;
    }
    if target.currency.is_none() {
        target.currency = source.currency.clone();
    }
    if target.description.is_none() {
        target.description = source.description.clone();
    }
    if target.transaction_type.is_none() {
        target.transaction_type = source.transaction_type.clone();
    }
    if target.reference.is_none() {
        target.reference = source.reference.clone();
    }
    if target.query_text.is_none() {
        target.query_text = source.query_text.clone();
    }
    if target.item_name.is_none() {
        target.item_name = source.item_name.clone();
    }
    if target.unit.is_none() {
        target.unit = source.unit.clone();
    }
    if target.quantity.is_none() {
        target.quantity = source.quantity;
    }
    if target.min_stock.is_none() {
        target.min_stock = source.min_stock;
    }
    if !target.low_stock && source.low_stock {
        target.low_stock = true;
    }
    if target.unit_cost.is_none() {
        target.unit_cost = source.unit_cost;
    }
    if target.selling_price.is_none() {
        target.selling_price = source.selling_price;
    }
    if target.inventory_currency.is_none() {
        target.inventory_currency = source.inventory_currency.clone();
    }
    if target.items.is_empty() && !source.items.is_empty() {
        target.items = source.items.clone();
    }
    if target.target_user_id.is_none() {
        target.target_user_id = source.target_user_id.clone();
    }
    if target.new_role.is_none() {
        target.new_role = source.new_role.clone();
    }
    if target.from_currency.is_none() {
        target.from_currency = source.from_currency.clone();
    }
    if target.to_currency.is_none() {
        target.to_currency = source.to_currency.clone();
    }
    if target.rate.is_none() {
        target.rate = source.rate;
    }
    if target.account_name.is_none() {
        target.account_name = source.account_name.clone();
    }
    if target.account_type.is_none() {
        target.account_type = source.account_type.clone();
    }
    if target.report_metric.is_none() {
        target.report_metric = source.report_metric.clone();
    }
    if target.raw.is_null() {
        target.raw = source.raw.clone();
    }
    if target.source_text.is_none() {
        target.source_text = source.source_text.clone();
    }
    if target.position.is_none() {
        target.position = source.position;
    }
}

// ---------------------------------------------------------------------------
// AI mapping
// ---------------------------------------------------------------------------

fn from_ai(resp: &UnderstandResponse) -> Option<ClassifiedIntent> {
    let raw = if resp.parameters.is_object() {
        resp.parameters.clone()
    } else if resp.entities.is_object() {
        resp.entities.clone()
    } else {
        serde_json::json!({})
    };

    let intent = match resp.intent.as_str() {
        "general.chat" | "general_conversation" => UserIntent::GeneralChat,
        "help" => UserIntent::Help,
        "expense.list" | "business.query" => UserIntent::ExpenseList,
        "expense.summary" => UserIntent::ExpenseSummary,
        "expense.create" | "business.transaction" => UserIntent::ExpenseCreate,
        "expense.update" => UserIntent::ExpenseUpdate,
        "expense.delete" => UserIntent::ExpenseDelete,
        "expense.search" => UserIntent::ExpenseSearch,
        "income.list" => UserIntent::IncomeList,
        "income.summary" => UserIntent::IncomeSummary,
        "income.create" => UserIntent::IncomeCreate,
        "balance.query" => UserIntent::BalanceQuery,
        "cashflow.query" => UserIntent::CashflowQuery,
        "employee.query" => UserIntent::EmployeeQuery,
        "contractor.query" => UserIntent::ContractorQuery,
        "machinery.query" => UserIntent::MachineryQuery,
        "inventory.query" => UserIntent::InventoryQuery,
        "inventory.list" => UserIntent::InventoryList,
        "inventory.help" => UserIntent::InventoryHelp,
        "inventory.add" | "inventory.create" | "inventory.store" => UserIntent::InventoryAdd,
        "inventory.receive" | "inventory.stock_in" | "inventory.receive_stock" => {
            UserIntent::InventoryReceive
        }
        "inventory.issue" | "inventory.issue_stock" | "inventory.consume" => {
            UserIntent::InventoryIssue
        }
        "inventory.adjust" | "inventory.update_stock" | "inventory.stock_adjust" => {
            UserIntent::InventoryAdjust
        }
        "inventory.set_quantity" | "inventory.set_stock" | "inventory.stock_level" => {
            UserIntent::InventorySetQuantity
        }
        "inventory.sale" | "inventory.sell" => UserIntent::InventorySale,
        "inventory.purchase" | "inventory.buy" => UserIntent::InventoryPurchase,
        "inventory.search" => UserIntent::InventorySearch,
        "inventory.valuation" => UserIntent::InventoryValuation,
        "inventory.sales_report" | "inventory.sales" | "inventory.sold"
        | "inventory.sales_summary" => UserIntent::InventorySalesReport,
        "inventory.price_update" | "inventory.update_prices" | "inventory.set_prices"
        | "inventory.update_price" => UserIntent::InventoryPriceUpdate,
        "inventory.movement_report" | "inventory.movements" | "inventory.issue_report"
        | "inventory.stock_movements" => UserIntent::InventoryMovementReport,
        "inventory.archive" | "inventory.archive_item" => UserIntent::InventoryArchive,
        "inventory.delete" | "inventory.delete_item" | "inventory.remove_item" => {
            UserIntent::InventoryDelete
        }
        "inventory.restore" | "inventory.restore_item" | "inventory.unarchive" => {
            UserIntent::InventoryRestore
        }
        "report.generate" => UserIntent::ReportGenerate,
        "memory.store" | "memory_save" => UserIntent::MemoryStore,
        "memory.search" | "memory_search" => UserIntent::MemorySearch,
        "business.reversal" | "transaction.reversal" => UserIntent::TransactionReversal,
        "admin.assign_role" | "assign_role" => UserIntent::AdminAssignRole,
        "admin.record_exchange_rate" | "record_exchange_rate" => UserIntent::AdminRecordExchangeRate,
        "admin.create_account" | "create_account" => UserIntent::AdminCreateAccount,
        _ => UserIntent::Unknown,
    };

    let mut parameters = parameters_from_json(&raw, &resp.intent);

    // The model's `query_type`/`query_scope` tells us whether it wanted a
    // record list or a total, even when the coarse intent name was the same.
    let intent = match (intent, parameters.transaction_type.as_deref()) {
        (UserIntent::ExpenseList | UserIntent::ExpenseSearch, Some("__summary__")) => {
            UserIntent::ExpenseSummary
        }
        (UserIntent::ExpenseList | UserIntent::ExpenseSearch, Some("__list__")) => {
            UserIntent::ExpenseList
        }
        (other, _) => other,
    };
    if matches!(
        parameters.transaction_type.as_deref(),
        Some("__summary__") | Some("__list__")
    ) {
        parameters.transaction_type = None;
    }

    Some(ClassifiedIntent {
        intent,
        parameters,
        confidence: resp.confidence.clamp(0.0, 1.0),
        source: IntentSource::Ai,
    })
}

fn parameters_from_json(raw: &Value, intent_name: &str) -> IntentParameters {
    let mut p = IntentParameters {
        raw: raw.clone(),
        ..Default::default()
    };

    p.date_range = date_spec_from_json(raw).unwrap_or(DateRangeSpec::All);
    p.category = string_field(raw, &["category", "expense_category", "type"])
        .and_then(|s| normalize_category(&s));
    p.paid_to = string_field(raw, &["paid_to", "payee", "contact_name", "person_name"])
        .or_else(|| first_string_in_array(raw, "person_names"))
        .map(|s| clean_person(&s));
    p.paid_by = string_field(raw, &["paid_by", "payer"]).map(|s| clean_person(&s));
    p.project = string_field(raw, &["project", "project_name"]);
    p.limit = int_field(raw, &["limit", "count", "n", "latest"]).map(|n| n.clamp(1, 100));
    p.amount = decimal_field(raw, &["amount", "total_amount", "value"]);
    p.currency = string_field(raw, &["currency"]).map(|s| s.to_uppercase());
    p.description = string_field(raw, &["description", "note", "memo"]);
    p.transaction_type = string_field(raw, &["transaction_type", "txn_type"]);
    p.reference = string_field(
        raw,
        &["reference", "transaction_reference", "txn_reference"],
    );
    p.query_text = string_field(raw, &["query", "search", "query_text"]);
    // 1-based position of the item in the user's live listing, for lifecycle
    // commands ("delete item number 4"). Kept as-is (including 0/negative) so
    // the resolver can reject an invalid ordinal with a clear message.
    p.position = int_field(raw, &["position", "item_position", "item_number", "index"]);
    p.report_metric = string_field(raw, &["report_metric", "metric", "report_type"])
        .map(|s| s.trim().to_ascii_lowercase());

    // Inventory parameters
    p.item_name = string_field(raw, &["item_name", "item", "stock_item", "product"])
        .map(|s| clean_item_name(&s));
    p.unit = string_field(raw, &["unit", "uom", "measure"]).and_then(|s| normalize_unit(&s));
    p.quantity = decimal_field(raw, &["quantity", "qty", "stock_quantity", "amount_stock"]);
    p.min_stock = decimal_field(
        raw,
        &["min_stock", "minimum_stock", "min_stock_level", "minimum"],
    );
    p.unit_cost = decimal_field(
        raw,
        &["unit_cost", "cost", "unit_price", "price_each", "each_cost"],
    );
    p.selling_price = decimal_field(raw, &["selling_price", "sell_price", "sale_price", "price"]);
    p.inventory_currency = string_field(raw, &["currency"]).map(|s| s.to_uppercase());
    p.low_stock = raw
        .get("low_stock")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    // Multi-item inventory lists from the AI.
    if let Some(arr) = raw.get("items").and_then(|v| v.as_array()) {
        for entry in arr {
            let name = entry
                .get("item_name")
                .or_else(|| entry.get("item"))
                .or_else(|| entry.get("product"))
                .and_then(|v| v.as_str())
                .map(|s| clean_item_name(s));
            let unit = entry
                .get("unit")
                .and_then(|v| v.as_str())
                .and_then(normalize_unit);
            let quantity =
                decimal_field(entry, &["quantity", "qty"]).map(|d| d.round_dp(4));
            let min_stock = decimal_field(entry, &["min_stock", "minimum"]).map(|d| d.round_dp(4));
            let unit_cost = decimal_field(
                entry,
                &[
                    "unit_cost",
                    "cost",
                    "cost_each",
                    "per_unit_cost",
                    "each_cost",
                    "unit_price",
                    "price_each",
                ],
            )
            .map(|d| d.round_dp(4));
            let selling_price = decimal_field(
                entry,
                &[
                    "selling_price",
                    "sell_price",
                    "sale_price",
                    "price",
                    "sell",
                    "sale",
                    "sells_for",
                ],
            )
            .map(|d| d.round_dp(4));
            let currency = entry
                .get("currency")
                .or_else(|| entry.get("cur"))
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            if name.is_some() || quantity.is_some() {
                p.items.push(crate::intent::InventoryItemSpec {
                    name,
                    quantity,
                    unit,
                    min_stock,
                    unit_cost,
                    selling_price,
                    total_cost: None,
                    currency,
                });
            }
        }
    }

    // Admin parameters
    p.target_user_id = string_field(raw, &["target_user_id", "target_user", "user_id"]);
    p.new_role = string_field(raw, &["new_role", "role"]);
    p.from_currency = string_field(raw, &["from_currency", "from"]).map(|s| s.to_uppercase());
    p.to_currency = string_field(raw, &["to_currency", "to"]).map(|s| s.to_uppercase());
    p.rate = decimal_field(raw, &["rate"]);
    p.account_name = string_field(raw, &["account_name", "name"]);
    p.account_type = string_field(raw, &["account_type", "type"]);

    // The legacy `query_type`/`query_scope` fields are what the previous
    // prompt actually produced. Honour them instead of dropping the answer.
    let query_shape = string_field(raw, &["query_type", "query_scope", "query_kind"])
        .unwrap_or_default()
        .to_lowercase();
    if query_shape.contains("summary")
        || query_shape.contains("total")
        || query_shape.contains("aggregate")
    {
        p.transaction_type = Some("__summary__".to_string());
    } else if query_shape.contains("list")
        || query_shape.contains("all")
        || query_shape.contains("records")
    {
        p.transaction_type = Some("__list__".to_string());
    }

    if intent_name.contains("income") {
        p.transaction_type = Some("income".to_string());
    }
    p
}

fn date_spec_from_json(raw: &Value) -> Option<DateRangeSpec> {
    if let Some(value) = raw.get("date_range") {
        if let Some(spec) = date_spec_from_value(value) {
            return Some(spec);
        }
    }
    for key in ["time_period", "period", "date", "when", "date_expression"] {
        if let Some(value) = raw.get(key).and_then(|v| v.as_str()) {
            if let Some(spec) = parse_date_expression(value) {
                return Some(spec);
            }
        }
    }

    if let (Some(from), Some(to)) = (
        raw.get("from_date").and_then(|v| v.as_str()),
        raw.get("to_date").and_then(|v| v.as_str()),
    ) {
        if let (Some(from), Some(to)) = (parse_iso_date(from), parse_iso_date(to)) {
            return Some(DateRangeSpec::Absolute { from, to });
        }
    }
    if let (Some(from), Some(to)) = (
        raw.get("date_from").and_then(|v| v.as_str()),
        raw.get("date_to").and_then(|v| v.as_str()),
    ) {
        if let (Some(from), Some(to)) = (parse_iso_date(from), parse_iso_date(to)) {
            return Some(DateRangeSpec::Absolute { from, to });
        }
    }

    let month = int_field(raw, &["month"]);
    let year = int_field(raw, &["year"]).map(|y| y as i32);
    match (year, month) {
        (Some(y), Some(m)) if (1..=12).contains(&m) => Some(DateRangeSpec::Month {
            year: Some(y),
            month: m as u32,
        }),
        (None, Some(m)) if (1..=12).contains(&m) => Some(DateRangeSpec::Month {
            year: None,
            month: m as u32,
        }),
        (Some(y), None) => Some(DateRangeSpec::Year(y)),
        _ => None,
    }
}

fn date_spec_from_value(value: &Value) -> Option<DateRangeSpec> {
    if let Some(s) = value.as_str() {
        return parse_date_expression(s);
    }
    let obj = value.as_object()?;
    let kind = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
    let raw_value = obj
        .get("value")
        .and_then(|v| v.as_str())
        .or_else(|| obj.get("from").and_then(|v| v.as_str()))
        .unwrap_or("");
    if kind == "absolute" {
        let from = obj
            .get("from")
            .and_then(|v| v.as_str())
            .and_then(parse_iso_date);
        let to = obj
            .get("to")
            .and_then(|v| v.as_str())
            .and_then(parse_iso_date);
        if let (Some(from), Some(to)) = (from, to) {
            return Some(DateRangeSpec::Absolute { from, to });
        }
    }
    parse_date_expression(raw_value)
}

fn parse_date_expression(value: &str) -> Option<DateRangeSpec> {
    let n = dates::normalize_fa(value).replace("'s", "").to_lowercase();
    let compact = n.trim_matches(|c: char| !c.is_alphanumeric() && c != '-' && c != '/');

    match compact {
        "today" | "امروز" => return Some(DateRangeSpec::Today),
        "yesterday" | "دیروز" => return Some(DateRangeSpec::Yesterday),
        "this week" | "این هفته" => return Some(DateRangeSpec::ThisWeek),
        "last week" | "هفته گذشته" | "هفته قبل" => {
            return Some(DateRangeSpec::LastWeek);
        }
        "this month" | "این ماه" | "ماه جاری" | "ماه حاضر" => {
            return Some(DateRangeSpec::ThisMonth);
        }
        "last month" | "ماه گذشته" | "ماه قبل" => {
            return Some(DateRangeSpec::LastMonth);
        }
        "this year" | "امسال" | "این سال" => return Some(DateRangeSpec::ThisYear),
        "last year" | "سال گذشته" | "سال قبل" => {
            return Some(DateRangeSpec::LastYear);
        }
        "all" | "all time" | "everything" | "تمام" | "همه" | "همه وقت" => {
            return Some(DateRangeSpec::All);
        }
        _ => {}
    }

    if let Some(date) = parse_iso_date(compact) {
        return Some(DateRangeSpec::Absolute {
            from: date,
            to: date,
        });
    }

    if let Some(month) = dates::shamsi_month_from_name(&n) {
        return Some(DateRangeSpec::ShamsiMonth { year: None, month });
    }
    if let Some(month) = dates::gregorian_month_from_name(&n) {
        return Some(DateRangeSpec::Month { year: None, month });
    }
    if let Ok(year) = compact.parse::<i32>() {
        if (1900..=2200).contains(&year) {
            return Some(DateRangeSpec::Year(year));
        }
    }
    None
}

fn parse_iso_date(value: &str) -> Option<chrono::NaiveDate> {
    let cleaned = value.trim().replace('/', "-");
    chrono::NaiveDate::parse_from_str(&cleaned, "%Y-%m-%d").ok()
}

// ---------------------------------------------------------------------------
// Deterministic rules
// ---------------------------------------------------------------------------

pub(crate) fn extract_transaction_purpose(normalized: &str) -> Option<String> {
    let lower = normalized.to_lowercase();
    let start_markers = [" بابت ", " for "];
    let end_markers = [
        "، پرداخت",
        ", paid",
        "، تاریخ",
        ", today",
        " تاریخ امروز",
        " today",
    ];
    let mut start = None;
    for marker in start_markers {
        if let Some(pos) = lower.find(marker) {
            let candidate = pos + marker.len();
            start = Some(start.map_or(candidate, |current: usize| current.min(candidate)));
        }
    }
    let start = start?;
    let tail = &normalized[start..];
    let tail_lower = tail.to_lowercase();
    let end = end_markers
        .iter()
        .filter_map(|marker| tail_lower.find(marker))
        .min()
        .unwrap_or(tail.len());
    let purpose = tail[..end]
        .trim_matches(|c: char| c.is_ascii_punctuation() || c == '،' || c == '؛' || c == '؟')
        .trim();
    (!purpose.is_empty()).then(|| purpose.to_string())
}

pub(crate) fn transaction_description(explicit: Option<&str>, original_text: &str) -> Option<String> {
    explicit
        .filter(|description| {
            !description.trim().is_empty() && description.trim() != original_text.trim()
        })
        .map(str::to_string)
        .or_else(|| {
            extract_transaction_purpose(&dates::normalize_fa(original_text))
        })
}

pub fn rule_based(text: &str) -> Option<ClassifiedIntent> {
    let n = dates::normalize_fa(text);
    if n.trim().is_empty() {
        return None;
    }

    let help_lower = n.to_lowercase();
    if help_lower == "/help"
        || n.contains("راهنما")
        || help_lower == "help"
        || help_lower.starts_with("help ")
    {
        // A help request may carry a topic. Route inventory help to the
        // dedicated intent (and keep the text so the engine can pick a
        // context); everything else stays generic help.
        let inventory_topic = contains_any(
            &help_lower,
            &[
                "inventory",
                "stock",
                "warehouse",
                "انبار",
                "گدام",
                "موجودی",
                "کالا",
                "جنس",
                "اجناس",
            ],
        );
        let intent = if inventory_topic {
            UserIntent::InventoryHelp
        } else {
            UserIntent::Help
        };
        let mut classified = ClassifiedIntent::simple(intent, 0.95, IntentSource::Rules);
        classified.parameters.query_text = Some(n.to_string());
        return Some(classified);
    }

    if is_reversal(&n) {
        let mut classified =
            ClassifiedIntent::simple(UserIntent::TransactionReversal, 0.9, IntentSource::Rules);
        classified.parameters.reference = extract_reference(&n);
        return Some(classified);
    }

    // Deletion requests must never be treated as read-only expense queries.
    if contains_any(&n, &["delete", "حذف", "remove"])
        && contains_any(
            &n,
            &[
                "expense",
                "transaction",
                "deal",
                "معامله",
                "مصرف",
                "هزینه",
                "هزینې",
            ],
        )
    {
        return Some(ClassifiedIntent::simple(
            UserIntent::ExpenseDelete,
            0.9,
            IntentSource::Rules,
        ));
    }

    let has_expense = contains_any(
        &n,
        &[
            "expense",
            "expenses",
            "spending",
            "spend",
            "spent",
            "cost",
            "costs",
            "paid",
            "pay ",
            "payment",
            "مصرف",
            "مصارف",
            "مصارفات",
            "مصرفها",
            "خرچ",
            "خراجات",
            "هزینه",
            "هزینې",
            "لګښت",
        ],
    );
    let has_income = contains_any(
        &n,
        &[
            "income",
            "earned",
            "earnings",
            "revenue",
            "sales",
            "sale",
            "receipt",
            "عاید",
            "درآمد",
            "عواید",
            "عوائد",
            "فروش",
            "داخل",
        ],
    );

    // Inventory is checked before the expense/income block: phrases like
    // "cement used from inventory" contain an expense word but are stock
    // movements, not ledger expenses.
    if let Some(classified) = inventory_intent(&n, text) {
        return Some(classified);
    }

    if has_expense || has_income {
        if has_expense && has_income && is_summary_request(&n) {
            let mut classified = ClassifiedIntent::simple(
                UserIntent::CombinedSummary,
                0.95,
                IntentSource::Rules,
            );
            classified.parameters.date_range =
                parse_date_from_text(&n).unwrap_or(DateRangeSpec::All);
            return Some(classified);
        }
        let intent_family = if has_income && !has_expense {
            IncomeFamily
        } else {
            ExpenseFamily
        };

        let amount = extract_amount(&n);
        let create_verb = is_create_request(&n);
        if amount.is_some() && create_verb {
            let mut classified = ClassifiedIntent::simple(
                if intent_family == IncomeFamily {
                    UserIntent::IncomeCreate
                } else {
                    UserIntent::ExpenseCreate
                },
                0.85,
                IntentSource::Rules,
            );
            classified.parameters.amount = amount;
            classified.parameters.currency = extract_currency(&n);
            classified.parameters.category = category_from_text(&n);
            classified.parameters.description = extract_transaction_purpose(&n);
            classified.parameters.paid_to = extract_paid_to(&n);
            classified.parameters.paid_by = extract_paid_by(&n);
            classified.parameters.project = extract_project(&n);
            classified.parameters.date_range =
                parse_date_from_text(&n).unwrap_or(DateRangeSpec::All);
            classified.parameters.transaction_type = Some(if intent_family == IncomeFamily {
                "income".to_string()
            } else {
                "expense".to_string()
            });
            classified.parameters.source_text = Some(text.to_string());
            return Some(classified);
        }

        let summary = is_summary_request(&n);
        let intent = if summary {
            if intent_family == IncomeFamily {
                UserIntent::IncomeSummary
            } else {
                UserIntent::ExpenseSummary
            }
        } else if intent_family == IncomeFamily {
            UserIntent::IncomeList
        } else {
            UserIntent::ExpenseList
        };

        let mut classified = ClassifiedIntent::simple(intent, 0.9, IntentSource::Rules);
        classified.parameters.date_range = parse_date_from_text(&n).unwrap_or(DateRangeSpec::All);
        classified.parameters.category = category_from_text(&n);
        classified.parameters.paid_to = extract_paid_to(&n);
        classified.parameters.paid_by = extract_paid_by(&n);
        classified.parameters.project = extract_project(&n);
        classified.parameters.limit = extract_limit(&n);
        classified.parameters.source_text = Some(text.trim().to_string());
        return Some(classified);
    }

    if contains_any(&n, &["balance", "بیلانس", "موجودی حساب", "بیلانس حساب"])
    {
        return Some(ClassifiedIntent::simple(
            UserIntent::BalanceQuery,
            0.85,
            IntentSource::Rules,
        ));
    }
    if contains_any(&n, &["cash flow", "cashflow", "گردش نقدی", "جریان نقدی"]) {
        return Some(ClassifiedIntent::simple(
            UserIntent::CashflowQuery,
            0.85,
            IntentSource::Rules,
        ));
    }
    if contains_any(
        &n,
        &[
            "inventory",
            "stock level",
            "انبار",
            "موجودی کالا",
            "موجودی گدام",
        ],
    ) {
        return Some(ClassifiedIntent::simple(
            UserIntent::InventoryQuery,
            0.85,
            IntentSource::Rules,
        ));
    }
    if contains_any(
        &n,
        &[
            "machinery",
            "machine status",
            "ماشین آلات",
            "ماشینآلات",
            "موتر آلات",
        ],
    ) {
        return Some(ClassifiedIntent::simple(
            UserIntent::MachineryQuery,
            0.8,
            IntentSource::Rules,
        ));
    }
    if contains_any(&n, &["contractor", "قراردادی", "قرارداد"]) {
        return Some(ClassifiedIntent::simple(
            UserIntent::ContractorQuery,
            0.8,
            IntentSource::Rules,
        ));
    }
    if contains_any(&n, &["salary", "payroll", "معاش", "معاشات"]) {
        let mut classified =
            ClassifiedIntent::simple(UserIntent::EmployeeQuery, 0.75, IntentSource::Rules);
        classified.parameters.category = Some("salary".to_string());
        return Some(classified);
    }
    if contains_any(&n, &["report", "گزارش"]) {
        return Some(ClassifiedIntent::simple(
            UserIntent::ReportGenerate,
            0.8,
            IntentSource::Rules,
        ));
    }

    if contains_any(
        &n,
        &[
            "remember this",
            "save this",
            "save that",
            "note this",
            "ذخیره کن",
            "یادداشت کن",
            "ثبت کن",
        ],
    ) {
        return Some(ClassifiedIntent::simple(
            UserIntent::MemoryStore,
            0.9,
            IntentSource::Rules,
        ));
    }
    if contains_any(
        &n,
        &[
            "what did i save",
            "my notes",
            "یادآور",
            "چه ذخیره",
            "یادداشت های",
        ],
    ) {
        return Some(ClassifiedIntent::simple(
            UserIntent::MemorySearch,
            0.85,
            IntentSource::Rules,
        ));
    }
    if contains_any(
        &n,
        &[
            "who is",
            "what is",
            "tell me",
            "مسئول",
            "وظیفه",
            "چیست",
            "کسی است",
        ],
    ) {
        let mut c = ClassifiedIntent::simple(
            UserIntent::MemorySearch,
            0.8,
            IntentSource::Rules,
        );
        c.parameters.query_text = Some(text.trim().to_string());
        return Some(c);
    }

    // Admin operations — explicit phrasings only.
    if contains_any(&n, &["assign role", "assign-role"]) {
        let mut c = ClassifiedIntent::simple(UserIntent::AdminAssignRole, 0.9, IntentSource::Rules);
        c.parameters.target_user_id = extract_target_user(&n);
        c.parameters.new_role = extract_new_role(&n);
        return Some(c);
    }
    if contains_any(&n, &["exchange rate", "rate to", "convert rate"]) {
        let mut c = ClassifiedIntent::simple(UserIntent::AdminRecordExchangeRate, 0.9, IntentSource::Rules);
        c.parameters.from_currency = extract_first_currency(&n);
        c.parameters.to_currency = extract_second_currency(&n);
        c.parameters.rate = extract_amount(&n);
        return Some(c);
    }
    if contains_any(&n, &["create account", "new account", "add account"]) {
        let mut c = ClassifiedIntent::simple(UserIntent::AdminCreateAccount, 0.9, IntentSource::Rules);
        c.parameters.account_name = extract_account_name(&n);
        c.parameters.account_type = extract_account_type(&n);
        c.parameters.from_currency = extract_first_currency(&n);
        return Some(c);
    }

    if is_greeting(&n) {
        return Some(ClassifiedIntent::simple(
            UserIntent::GeneralChat,
            0.8,
            IntentSource::Rules,
        ));
    }

    None
}

#[derive(PartialEq, Eq, Clone, Copy)]
enum Family {
    ExpenseFamily,
    IncomeFamily,
}
use Family::{ExpenseFamily, IncomeFamily};

fn is_summary_request(n: &str) -> bool {
    contains_any(
        n,
        &[
            "how much",
            "total",
            "sum of",
            "summary",
            "breakdown",
            "aggregate",
            "چقدر",
            "چند",
            "مجموع",
            "جمع",
            "خلاصه",
            "تعداد",
        ],
    )
}

fn is_reversal(n: &str) -> bool {
    contains_any(
        n,
        &[
            "reverse",
            "undo",
            "cancel that",
            "cancel the transaction",
            "delete that transaction",
            "برگردان",
            "لغو کن",
            "لغو معامله",
            "حذف معامله",
            "کنسل",
        ],
    )
}

fn is_create_request(n: &str) -> bool {
    contains_any(
        n,
        &[
            "paid",
            "pay ",
            "record ",
            "add expense",
            "log expense",
            "create expense",
            "ثبت کن",
            "اضافه کن",
            "spent",
            "bought",
            "buy ",
            "purchase",
            "record ",
            "add expense",
            "log expense",
            "create expense",
            "پرداخت کردم",
            "خریدم",
            "خرید کردم",
            "خرج کردم",
            "ثبت کن",
            "اضافه کن",
            "پرداخت شد",
        ],
    )
}

fn is_greeting(n: &str) -> bool {
    let trimmed = n.trim().to_lowercase();
    matches!(
        trimmed.as_str(),
        "hey"
            | "hi"
            | "hello"
            | "salam"
            | "سلام"
            | "سلام علیکم"
            | "درود"
            | "صبح بخیر"
            | "شب بخیر"
            | "how are you"
            | "چطور هستید"
            | "چطور استی"
    ) || trimmed.starts_with("hello ")
        || trimmed.starts_with("hi ")
        || trimmed.starts_with("hey ")
        || trimmed.starts_with("سلام ")
}

fn extract_target_user(n: &str) -> Option<String> {
    // Look for a bare user id token after "user"/"to"/"for".
    for kw in ["user ", "to ", "for "] {
        if let Some(pos) = n.find(kw) {
            let rest = &n[pos + kw.len()..];
            if let Some(tok) = rest.split_whitespace().next() {
                let tok = tok.trim_matches(|c: char| c == ':' || c == ',' || c == '.');
                if tok.chars().all(|c| c.is_ascii_digit()) && !tok.is_empty() {
                    return Some(tok.to_string());
                }
            }
        }
    }
    None
}

fn extract_new_role(n: &str) -> Option<String> {
    for kw in ["role ", "as "] {
        if let Some(pos) = n.find(kw) {
            let rest = &n[pos + kw.len()..];
            if let Some(tok) = rest.split_whitespace().next() {
                let tok = tok.trim_matches(|c: char| c == ':' || c == ',' || c == '.');
                let lower = tok.to_ascii_lowercase();
                if matches!(lower.as_str(), "admin" | "accountant" | "operator" | "read_only" | "readonly") {
                    return Some(lower);
                }
            }
        }
    }
    None
}

fn extract_first_currency(n: &str) -> Option<String> {
    let lower = n.to_lowercase();
    for c in ["usd", "afn", "eur", "gbp", "try"] {
        if lower.contains(c) {
            return Some(c.to_uppercase());
        }
    }
    None
}

fn extract_second_currency(n: &str) -> Option<String> {
    // second currency token after "to"/"->"
    let lower = n.to_lowercase();
    let mut found = 0;
    for c in ["usd", "afn", "eur", "gbp", "try"] {
        if lower.contains(c) {
            found += 1;
            if found == 2 {
                return Some(c.to_uppercase());
            }
        }
    }
    None
}

fn extract_account_name(n: &str) -> Option<String> {
    // name after "account" keyword
    if let Some(pos) = n.find("account") {
        let rest = &n[pos + "account".len()..];
        let name = rest.trim().trim_start_matches(|c: char| c == ':' || c == ' ').to_string();
        if !name.is_empty() {
            let name: String = name.split_whitespace().take(3).collect::<Vec<_>>().join(" ");
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    None
}

fn extract_account_type(n: &str) -> Option<String> {
    for t in ["cash", "bank", "wallet", "receivable", "payable", "expense", "income"] {
        if n.to_lowercase().contains(t) {
            return Some(t.to_string());
        }
    }
    None
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    let lower = haystack.to_lowercase();
    needles
        .iter()
        .any(|needle| lower.contains(&needle.to_lowercase()))
}

/// Public (crate) wrapper so the command engine can pick a help context from
/// free text without duplicating keyword logic.
pub(crate) fn contains_any_for_help(haystack: &str, needles: &[&str]) -> bool {
    contains_any(haystack, needles)
}

fn parse_date_from_text(n: &str) -> Option<DateRangeSpec> {
    let lower = n.to_lowercase();
    if contains_any(&lower, &["today", "امروز"]) {
        return Some(DateRangeSpec::Today);
    }
    if contains_any(&lower, &["day before yesterday", "پریروز", "پری روز"]) {
        let today = crate::dates::today_in_kabul();
        return Some(DateRangeSpec::Absolute {
            from: today - chrono::Duration::days(2),
            to: today - chrono::Duration::days(2),
        });
    }
    if contains_any(n, &["yesterday", "دیروز"]) {
        return Some(DateRangeSpec::Yesterday);
    }
    if contains_any(&lower, &["tomorrow", "فردا"]) {
        return Some(DateRangeSpec::Absolute {
            from: crate::dates::today_in_kabul() + chrono::Duration::days(1),
            to: crate::dates::today_in_kabul() + chrono::Duration::days(1),
        });
    }
    if contains_any(n, &["last month", "ماه گذشته", "ماه قبل", "ماه پیش"]) {
        return Some(DateRangeSpec::LastMonth);
    }
    if contains_any(n, &["this month", "ماه جاری", "این ماه", "ماه حاضر"]) {
        return Some(DateRangeSpec::ThisMonth);
    }
    if contains_any(n, &["last week", "هفته گذشته", "هفته قبل"]) {
        return Some(DateRangeSpec::LastWeek);
    }
    if contains_any(n, &["this week", "این هفته"]) {
        return Some(DateRangeSpec::ThisWeek);
    }
    // Bare "week" / "hafta" without "this"/"last" still refers to the current
    // week when it appears as a time filter, not as an item name.
    if contains_word(&lower, "week") || contains_word(&lower, "hafta") {
        return Some(DateRangeSpec::ThisWeek);
    }
    if contains_any(n, &["last year", "سال گذشته", "سال قبل"]) {
        return Some(DateRangeSpec::LastYear);
    }
    if contains_any(n, &["this year", "امسال", "این سال"]) {
        return Some(DateRangeSpec::ThisYear);
    }
    if contains_any(
        n,
        &[
            "all expenses",
            "all records",
            "all time",
            "تمام مصارف",
            "همه مصارف",
            "تمام مصارفات",
            "همه",
        ],
    ) {
        return Some(DateRangeSpec::All);
    }
    if let Some(date) = extract_explicit_date(n) {
        return Some(DateRangeSpec::Absolute {
            from: date,
            to: date,
        });
    }
    if let Some(month) = dates::shamsi_month_from_name(n) {
        return Some(DateRangeSpec::ShamsiMonth { year: None, month });
    }
    for month in 1..=12 {
        if let Some(name) = gregorian_month_word(month) {
            if contains_word(&lower, name) {
                return Some(DateRangeSpec::Month { year: None, month });
            }
        }
    }
    None
}

/// Find an explicit `YYYY-MM-DD` (or `YYYY/MM/DD`) date in the text.
///
/// Persian/Arabic digits are accepted. A year below 1500 is interpreted as an
/// Afghan Shamsi year; a year from 1900 to 2200 is Gregorian. This is what
/// lets "register 25 liters yesterday" and "… 2026-11-30" both work.
fn extract_explicit_date(text: &str) -> Option<chrono::NaiveDate> {
    let ascii: Vec<char> = text
        .chars()
        .map(|c| match c {
            '۰'..='۹' => char::from_u32(c as u32 - 0x06F0 + 0x30).unwrap_or(c),
            '٠'..='٩' => char::from_u32(c as u32 - 0x0660 + 0x30).unwrap_or(c),
            _ => c,
        })
        .collect();
    let mut i = 0;
    while i < ascii.len() {
        if !ascii[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let (year, after_year) = match read_digits(&ascii, i, 4) {
            Some(v) => v,
            None => {
                i += 1;
                continue;
            }
        };
        if after_year - i == 4 {
            if let Some((month, after_month)) = read_separated_number(&ascii, after_year, 2) {
                if let Some((day, _)) = read_separated_number(&ascii, after_month, 2) {
                    let date = if (1300..1500).contains(&year) {
                        dates::shamsi_to_gregorian(year, month as u32, day as u32)
                    } else if (1900..=2200).contains(&year) {
                        chrono::NaiveDate::from_ymd_opt(year, month as u32, day as u32)
                    } else {
                        None
                    };
                    if date.is_some() {
                        return date;
                    }
                }
            }
        }
        i = after_year.max(i + 1);
    }
    None
}

/// Read up to `max` ASCII digits starting at `idx`.
fn read_digits(chars: &[char], idx: usize, max: usize) -> Option<(i32, usize)> {
    let start = idx;
    let mut value: i32 = 0;
    let mut j = idx;
    while j < chars.len() && chars[j].is_ascii_digit() && j - start < max {
        value = value * 10 + chars[j].to_digit(10)? as i32;
        j += 1;
    }
    if j == start {
        None
    } else {
        Some((value, j))
    }
}

/// Read `-`/`/` followed by 1..=max digits.
fn read_separated_number(chars: &[char], idx: usize, max: usize) -> Option<(i32, usize)> {
    let sep = *chars.get(idx)?;
    if sep != '-' && sep != '/' {
        return None;
    }
    read_digits(chars, idx + 1, max)
}

/// Whole-word containment for ASCII keyword matching against a lowercased
/// string. Substring checks would treat "maybe" as the month "May".
fn contains_word(haystack: &str, needle: &str) -> bool {
    haystack
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|word| word == needle)
}

fn gregorian_month_word(month: u32) -> Option<&'static str> {
    Some(match month {
        1 => "january",
        2 => "february",
        3 => "march",
        4 => "april",
        5 => "may",
        6 => "june",
        7 => "july",
        8 => "august",
        9 => "september",
        10 => "october",
        11 => "november",
        12 => "december",
        _ => return None,
    })
}

/// True when the message describes an actual sale movement (qty + unit +
/// sell verb), which must never be reported as a sales *report*.
fn is_sale_movement(lower: &str) -> bool {
    let qty = quantity_from_text(lower);
    let unit = unit_from_text(lower);
    let sale_verb = lower.contains("sold")
        || lower.contains("sell ")
        || lower.contains("فروش")
        || lower.contains("فروخت");
    qty.is_some() && unit.is_some() && sale_verb
}

/// Recognise a sales *reporting* request (quantity/revenue/by item/summary).
fn sales_report_metric(lower: &str) -> Option<&'static str> {
    if is_sale_movement(lower) {
        return None;
    }
    // An add/record sentence that happens to contain "sales for 98" is a stock
    // entry with a selling price, not a sales report.
    let has_qty_unit = quantity_from_text(lower).is_some() && unit_from_text(lower).is_some();
    let has_add_verb = contains_any(
        lower,
        &["add ", "record ", "register ", "stock in", "save ", "ثبت", "اضافه"],
    );
    if has_qty_unit && (has_add_verb || lower.contains("cost") || lower.contains("each")) {
        return None;
    }
    // Price labels are not reports.
    if lower.contains("selling price")
        || lower.contains("sale price")
        || lower.contains("قیمت فروش")
        || lower.contains("قیمت فروخت")
    {
        return None;
    }
    let has_sales_word = contains_any(
        lower,
        &["sold", "sales", "sell", "revenue", "فروش", "فروخت", "فروخته"],
    );
    if !has_sales_word {
        return None;
    }
    let is_report = contains_any(
        lower,
        &[
            "total",
            "how many",
            "how much",
            "report",
            "summary",
            "by item",
            "per item",
            "per product",
            "this month",
            "last month",
            "this week",
            "today",
            "revenue",
            "income",
            "مجموع",
            "چند",
            "چقدر",
            "گزارش",
            "خلاصه",
            "امروز",
            "این ماه",
            "ماه گذشته",
            "درآمد",
            "عاید",
            "به تفکیک",
        ],
    ) || lower.contains("items sold")
        || lower.contains("total sold")
        || lower.contains("sales for");
    if !is_report {
        return None;
    }
    // Cost of goods sold is not tracked per sale, so never pretend to report
    // it; fall back to the honest quantity + revenue summary.
    if contains_any(lower, &["cost of goods", "cogs", "قیمت تمام شده"]) {
        return Some("summary");
    }
    if contains_any(
        lower,
        &["by item", "per item", "per product", "به تفکیک", "هر قلم"],
    ) {
        return Some("by_item");
    }
    if contains_any(
        lower,
        &["revenue", "amount", "value", "income", "درآمد", "عاید", "مبلغ"],
    ) {
        return Some("revenue");
    }
    if contains_any(
        lower,
        &["how many", "items sold", "quantity", "عدد", "تعداد", "چند"],
    ) {
        return Some("quantity");
    }
    Some("summary")
}

/// Recognise a movement *report* request (e.g. "how much did we issue?").
fn is_movement_report(lower: &str) -> bool {
    let movement_word = contains_any(
        lower,
        &[
            "issue",
            "issued",
            "consumed",
            "received",
            "receive",
            "receipt",
            "purchased",
            "movement",
            "movements",
            "stock movement",
            "inventory movement",
            "اخراج",
            "اکرای",
            "مصرف شد",
            "استفاده شد",
            "حرکت",
            "خریداری",
            "دریافت",
        ],
    );
    let report_word = contains_any(
        lower,
        &[
            "how much",
            "how many",
            "total",
            "report",
            "history",
            "summary",
            "show",
            "list",
            "display",
            "give",
            "tell",
            "چقدر",
            "چند",
            "مجموع",
            "گزارش",
            "تاریخچه",
            "نشان",
            "بده",
        ],
    );
    // "inventory transactions" / "stock transactions" only count as a
    // movement request when the inventory domain is explicit, so a plain
    // "show transactions" is not hijacked.
    let inventory_txn = contains_any(lower, &["transaction", "transactions"])
        && contains_any(lower, &["inventory", "stock", "گدام", "انبار"]);
    (movement_word || inventory_txn) && report_word && !is_sale_movement(lower)
}

/// Return the single movement type when the request is exclusively about it.
/// A receipt-only request is left `None` so the aggregated report shows every
/// inflow kind (opening/purchase/return) instead of guessing one.
fn movement_type_from_text(lower: &str) -> Option<String> {
    let has_issue = contains_any(
        lower,
        &["issue", "issued", "consumed", "اخراج", "اکرای", "مصرف", "استفاده"],
    );
    let has_receive = contains_any(
        lower,
        &[
            "received", "receive", "receipt", "purchased", "purchase", "bought",
            "خریداری", "دریافت", "رسید",
        ],
    );
    let has_sale = contains_any(lower, &["sold", "sale", "sales", "فروش", "فروخت"]);
    let has_adjust = contains_any(
        lower,
        &["adjust", "adjustment", "correction", "تعدیل", "تصحیح"],
    );
    // Only an exclusively-mentioned kind gets a single-type report. Mixed
    // requests (e.g. "received and issued") fall through to the aggregated
    // report so every kind is shown separately.
    let count = [has_issue, has_receive, has_sale, has_adjust]
        .iter()
        .filter(|b| **b)
        .count();
    if count != 1 {
        return None;
    }
    if has_issue {
        return Some("issue".to_string());
    }
    if has_sale {
        return Some("sale".to_string());
    }
    if has_adjust {
        return Some("adjustment".to_string());
    }
    // Receive-only: aggregate all inflow kinds rather than guessing "purchase".
    None
}

/// Which aggregate the user cares about: movement count vs quantity moved.
fn movement_metric_from_text(lower: &str) -> &'static str {
    if contains_any(
        lower,
        &[
            "how many",
            "number of",
            "count",
            "transactions",
            "transaction",
            "چند تراکنش",
            "چند حرکت",
            "تعداد",
        ],
    ) {
        "count"
    } else {
        "quantity"
    }
}

/// Recognise an explicit price-update request (as opposed to adding stock
/// that happens to mention prices).
fn looks_like_price_update(lower: &str) -> bool {
    let has_verb = contains_any(
        lower,
        &[
            "set ", "update ", "change ", "adjust ", "تنظیم", "عوض", "تغییر",
        ],
    );
    let has_price_word = lower.contains("cost")
        || lower.contains("price")
        || lower.contains("قیمت");
    let has_item_ref = lower.contains(" for ")
        || lower.contains(" of ")
        || lower.contains(" را ")
        || lower.contains(" برای ");
    has_verb && has_price_word && has_item_ref
}

/// Extract the item name following "for"/"of"/"برای" (used by reports and
/// price updates). Returns None when no explicit item reference is present.
fn item_after_reference(n: &str) -> Option<String> {
    let lower = n.to_lowercase();
    for marker in [" for ", " of ", " برای "] {
        if let Some(pos) = lower.find(marker) {
            let mut tail = n[pos + marker.len()..].trim().to_string();
            // Strip a trailing "to <number>" / "به <number>".
            for sep in [" to ", " به "] {
                if let Some(p) = tail.to_lowercase().find(sep) {
                    let after = tail[p + sep.len()..].trim();
                    if after
                        .split_whitespace()
                        .next()
                        .and_then(parse_money_token)
                        .is_some()
                    {
                        tail = tail[..p].trim().to_string();
                    }
                }
            }
            if let Some(cleaned) = item_name_from_text(&tail) {
                if !cleaned.trim().is_empty() {
                    return Some(cleaned);
                }
            }
        }
    }
    None
}

/// Parse a price-update request into (item, unit_cost, selling_price, currency).
fn parse_price_update(n: &str) -> Option<(Option<String>, Option<Decimal>, Option<Decimal>, Option<String>)> {
    let item = item_after_reference(n).or_else(|| {
        // Dari shape: "قیمت <item> را <number> تنظیم کن".
        if let Some(pos) = n.find("قیمت ") {
            let rest = &n[pos + "قیمت ".len()..];
            if let Some(ra) = rest.find(" را ") {
                return item_name_from_text(&rest[..ra]);
            }
        }
        None
    });
    let cost = extract_unit_cost(n);
    let selling = extract_selling_price(n);
    let currency = extract_currency(n).or_else(|| extract_inventory_currency(n, cost, selling));
    if item.is_none() && cost.is_none() && selling.is_none() {
        return None;
    }
    Some((item, cost, selling, currency))
}

/// Return the part of a bare inventory question that names a specific item,
/// or `None` when the message only asks for the whole list ("what we have in
/// stock", "show stock"). This keeps an empty search from becoming an
/// item query that matches nothing.
fn residual_item_phrase(text: &str) -> Option<String> {
    const STOP: &[&str] = &[
        "show", "list", "display", "get", "give", "tell", "me", "us", "please", "what",
        "whats", "what's", "we", "i", "do", "does", "did", "have", "has", "had", "is",
        "are", "the", "a", "an", "of", "in", "on", "stock", "inventory", "items", "item",
        "products", "product", "all", "available", "current", "levels", "level", "hand",
        "warehouse", "store", "storage", "remaining", "quantity", "quantities", "total",
        "low", "out", "running", "my", "our", "check", "s",
        "انبار", "گدام", "موجودی", "کالا", "کالاها", "اجناس", "قلم", "اقلام", "چه", "چی",
        "چیز", "در", "را", "نشان", "بده", "داریم", "دارد", "است", "هست", "همه", "لیست",
        "موجود", "کم", "وضعیت", "چقدر", "چند",
    ];
    let cleaned: String = text
        .chars()
        .map(|c| if c.is_alphanumeric() || c.is_whitespace() { c } else { ' ' })
        .collect();
    let kept: Vec<&str> = cleaned
        .split_whitespace()
        .filter(|t| {
            let lower = t.to_lowercase();
            !STOP.contains(&lower.as_str()) && t.chars().any(|c| c.is_alphabetic())
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(" "))
    }
}

/// Determine whether the text is an inventory request, and if so which one.
/// 1-based ordinal words understood as item positions ("third item").
const ORDINAL_WORDS: [(&str, i64); 12] = [
    ("first", 1),
    ("second", 2),
    ("third", 3),
    ("fourth", 4),
    ("fifth", 5),
    ("sixth", 6),
    ("seventh", 7),
    ("eighth", 8),
    ("ninth", 9),
    ("tenth", 10),
    ("eleventh", 11),
    ("twelfth", 12),
];

fn position_number(tok: &str) -> Option<i64> {
    // Preserve an explicit negative sign so "item -5" is rejected as invalid
    // rather than silently read as item 5.
    let negative = tok.trim_start().starts_with(['-', '−']);
    let cleaned = tok
        .trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '۰'..='۹' | '٠'..='٩'));
    let d = parse_decimal(cleaned)?;
    let n = d.to_string().parse::<i64>().ok()?;
    Some(if negative { -n } else { n })
}

/// Detect a 1-based item position in the text: "item number 4", "4th item",
/// "third item", "item #2", "delete number 4", "قلم شماره ۳".
///
/// The position refers to the user's live inventory listing, never a database
/// id, so it is always resolved at request time and never at confirm time.
fn position_from_text(lower: &str) -> Option<i64> {
    let tokens: Vec<&str> = lower.split_whitespace().collect();

    // Ordinal words: "third item" / "third one" / "the third item".
    for (word, n) in ORDINAL_WORDS {
        if tokens
            .windows(2)
            .any(|w| w[0].trim_matches(|c: char| !c.is_alphanumeric()) == word
                && matches!(
                    w[1].trim_matches(|c: char| !c.is_alphanumeric()),
                    "item" | "one" | "entry" | "row" | "record"
                ))
        {
            return Some(n);
        }
    }

    for (i, tok) in tokens.iter().enumerate() {
        let t = tok.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '۰'..='۹' | '٠'..='٩'));

        // "item number 4", "item no. 4", "item #4", "item 4".
        if matches!(t, "item" | "items" | "entry" | "record" | "قلم" | "جنس" | "کالا") {
            let mut j = i + 1;
            if let Some(nt) = tokens.get(j) {
                let nt = nt.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '۰'..='۹' | '٠'..='٩'));
                if matches!(nt, "number" | "no" | "no." | "#" | "شماره" | "نمبر") {
                    j += 1;
                }
            }
            if let Some(num) = tokens.get(j).and_then(|s| position_number(s)) {
                return Some(num);
            }
        }

        // Numeric ordinal: "4th item", "21st item".
        let digits: String = t.chars().filter(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            let suffix: String = t.chars().filter(|c| c.is_alphabetic()).collect::<String>().to_lowercase();
            if matches!(suffix.as_str(), "st" | "nd" | "rd" | "th")
                && tokens.get(i + 1).is_some_and(|next| {
                    matches!(
                        next.trim_matches(|c: char| !c.is_alphanumeric()),
                        "item" | "one" | "entry" | "row" | "record"
                    )
                })
            {
                if let Ok(n) = digits.parse::<i64>() {
                    return Some(n);
                }
            }
        }
    }

    // Bare position used by lifecycle commands: "delete number 4",
    // "archive no. 4", "restore #2".
    for (i, tok) in tokens.iter().enumerate() {
        let t = tok.trim_matches(|c: char| !c.is_alphanumeric() && !matches!(c, '۰'..='۹' | '٠'..='٩'));
        if matches!(t, "number" | "num" | "no" | "no." | "#" | "شماره" | "نمبر") {
            if let Some(num) = tokens.get(i + 1).and_then(|s| position_number(s)) {
                return Some(num);
            }
        }
        // "#4" must be read from the raw token: trimming punctuation above
        // would otherwise leave just "4".
        if let Some(rest) = tok.strip_prefix('#') {
            if let Some(num) = position_number(rest) {
                return Some(num);
            }
        }
    }
    None
}

/// Detect a "set stock to absolute N" request and return the target quantity.
///
/// SET is deliberately distinct from ADD (`+N`) and ADJUST (`±N`): it assigns
/// an absolute balance. Only explicit set-phrasings qualify, so an ordinary
/// "add 15" or "used 5" never becomes a SET.
///
/// Recognized (case-insensitive, after Fa normalization):
///   "set quantity to 15", "set stock to 15", "set 15 units",
///   "stock should be 15", "موجودی را ۱۵ کن", "تعیین موجودی ۱۵"
fn set_quantity_from_text(lower: &str, quantity: Option<Decimal>) -> Option<Decimal> {
    let has_set_verb = contains_any(
        lower,
        &[
            "set quantity",
            "set stock",
            "set inventory",
            "set the quantity",
            "set the stock",
            "should be",
            "should have",
            "exactly",
            "target stock",
            "تنظیم موجودی",
            "موجودی را",
            "تعیین موجودی",
            "دقیقاً",
        ],
    ) || (lower.starts_with("set ") && contains_any(lower, &["to ", "روی ", "به "]))
    // Dari: "موجودی ... را N کن" / "موجودی ... را N بده" (set absolute stock)
    || (lower.contains("موجودی") && lower.contains(" را ") && (lower.ends_with(" کن") || lower.contains(" کن ")));

    if !has_set_verb {
        return None;
    }
    // A SET needs an explicit target quantity; without it, ask for clarification
    // rather than guessing (the caller treats None as "not a SET").
    //
    // `quantity_from_text` only returns a number adjacent to a unit
    // ("50 bags"). For bare-number SET phrasings ("set stock to 50", "stock
    // should be 15"), take the first plain decimal found in the message.
    quantity.or_else(|| {
        lower
            .split_whitespace()
            .find_map(|tok| {
                parse_decimal(tok).and_then(|d| d.clamp_scale())
            })
    })
}

/// Detect an inventory lifecycle request (archive / delete / restore).
fn inventory_lifecycle_from_text(lower: &str) -> Option<(UserIntent, Option<i64>)> {
    let archive = contains_any(lower, &["archive", "archived", "بایگانی", "آرشیو", "ارشیو"]);
    let restore = contains_any(
        lower,
        &["restore", "unarchive", "reactivate", "بازگردان", "باز فعال", "دوباره فعال"],
    );
    let delete = contains_any(lower, &["delete", "remove", "حذف", "پاک کن", "پاک کردن"]);
    if [archive, restore, delete].iter().filter(|b| **b).count() != 1 {
        return None;
    }
    let item_word = contains_any(
        lower,
        &[
            "item", "items", "inventory", "stock", "product", "products", "قلم", "جنس",
            "اجناس", "کالا", "گدام", "انبار",
        ],
    );
    let position = position_from_text(lower);
    if item_word == false && position.is_none() {
        // Bare "delete <name>" (or "حذف <name>") without an explicit item
        // keyword is still a legitimate inventory deletion: the item name is
        // extracted downstream by `item_name_from_text`. Archive and restore
        // keep the stricter item-keyword requirement.
        if !delete {
            return None;
        }
    }
    // "delete expense / transaction" is a ledger deletion, not inventory.
    if delete
        && !item_word
        && contains_any(
            lower,
            &["expense", "transaction", "deal", "معامله", "هزینه", "مصرف", "مصارف"],
        )
    {
        return None;
    }
    let intent = if archive {
        UserIntent::InventoryArchive
    } else if restore {
        UserIntent::InventoryRestore
    } else {
        UserIntent::InventoryDelete
    };
    Some((intent, position))
}

fn inventory_intent(n: &str, raw: &str) -> Option<ClassifiedIntent> {
    let normalized = dates::normalize_fa(n);
    let lower = normalized.to_lowercase();

    // "How do I ..." questions are help, never executions. Require both a
    // how-marker and an inventory topic/action so ordinary prose is untouched.
    // Word-boundary aware: a naive substring check made "show total items
    // sold" match "how to" inside "s-how to-tal" and become inventory help.
    let how_marker = contains_any(&lower, &["چطور", "چگونه", "چه طور", "چسان"])
        || ["how do i", "how can i", "how to", "how does"]
            .iter()
            .any(|m| lower.starts_with(m) || lower.contains(&format!(" {m}")));
    let help_topic = contains_any(
        &lower,
        &[
            "inventory",
            "stock",
            "item",
            "items",
            "product",
            "products",
            "انبار",
            "گدام",
            "موجودی",
            "کالا",
            "جنس",
            "اجناس",
            "قلم",
            "روغن",
            "تیل",
            "موتور",
            "ماشین",
            "موتر",
            "بوری",
            "سمنت",
            "اخراج",
            "اکرای",
            "دریافت",
            "بده",
            "بدهم",
        ],
    );
    if how_marker && help_topic {
        let mut c = ClassifiedIntent::simple(UserIntent::InventoryHelp, 0.95, IntentSource::Rules);
        c.parameters.query_text = Some(n.to_string());
        return Some(c);
    }

    // Inventory HELP: explain how to use inventory; never execute a handler.
    let help_phrases = [
        "how can i add items in inventory",
        "how can i add items to inventory",
        "how do i record stock",
        "how can i register products",
        "help me add inventory",
        "help me record stock",
        "how does inventory work",
        "how do i record a purchase",
        "how to add items",
        "راهنمای انبار",
        "راهنمای گدام",
        "چگونه انبار را ثبت کنم",
    ];
    if help_phrases.iter().any(|p| lower.contains(p)) {
        let mut c = ClassifiedIntent::simple(UserIntent::InventoryHelp, 0.95, IntentSource::Rules);
        c.parameters.query_text = Some(n.to_string());
        return Some(c);
    }

    let early_qty = quantity_from_text(&lower);
    let early_unit = unit_from_text(&lower);
    let early_qty_unit = early_qty.is_some() && early_unit.is_some();

    // Inventory lifecycle: archive / delete / restore. Checked before reports
    // and price handling so "delete item number 4" is a lifecycle request, not
    // a stock movement or a generic expense deletion.
    if !early_qty_unit {
        if let Some((intent, position)) = inventory_lifecycle_from_text(&lower) {
            let mut c = ClassifiedIntent::simple(intent, 0.93, IntentSource::Rules);
            c.parameters.position = position;
            if position.is_none() {
                c.parameters.item_name = item_name_from_text(&normalized);
            }
            c.parameters.source_text = Some(raw.to_string());
            return Some(c);
        }
    }

    // Price update: "set cost 5000 sale 6000 for Engine Oil 25L". Checked
    // before reports so a price clause is never mistaken for a sales report.
    if !early_qty_unit && looks_like_price_update(&lower) {
        if let Some((item, cost, selling, currency)) = parse_price_update(&normalized) {
            if item.is_some() && (cost.is_some() || selling.is_some()) {
                let mut c = ClassifiedIntent::simple(
                    UserIntent::InventoryPriceUpdate,
                    0.93,
                    IntentSource::Rules,
                );
                c.parameters.item_name = item;
                c.parameters.unit_cost = cost;
                c.parameters.selling_price = selling;
                c.parameters.inventory_currency = currency.clone();
                c.parameters.currency = currency;
                c.parameters.source_text = Some(raw.to_string());
                return Some(c);
            }
        }
    }

    // Sales report: "show total items sold", "show sales this month".
    if let Some(metric) = sales_report_metric(&lower) {
        let mut c = ClassifiedIntent::simple(
            UserIntent::InventorySalesReport,
            0.92,
            IntentSource::Rules,
        );
        c.parameters.report_metric = Some(metric.to_string());
        c.parameters.date_range =
            parse_date_from_text(&lower).unwrap_or(DateRangeSpec::All);
        c.parameters.item_name = item_after_reference(&normalized);
        c.parameters.source_text = Some(raw.to_string());
        return Some(c);
    }

    // Movement report: "how much Engine Oil did we issue?", "total items
    // movement in a week", "show received and issued quantities this year".
    if !early_qty_unit && is_movement_report(&lower) {
        let mut c = ClassifiedIntent::simple(
            UserIntent::InventoryMovementReport,
            0.92,
            IntentSource::Rules,
        );
        c.parameters.transaction_type = movement_type_from_text(&lower);
        c.parameters.item_name = item_name_from_text(&normalized);
        c.parameters.date_range =
            parse_date_from_text(&lower).unwrap_or(DateRangeSpec::All);
        c.parameters.report_metric = Some(movement_metric_from_text(&lower).to_string());
        c.parameters.source_text = Some(raw.to_string());
        return Some(c);
    }

    // Inventory VALUATION: total stock value (grouped per currency).
    if contains_any(
        &lower,
        &[
            "inventory valuation",
            "inventory value",
            "stock valuation",
            "stock value",
            "value of inventory",
            "value of stock",
            "ارزش انبار",
            "ارزش گدام",
            "ارزش موجودی",
            "ارزیابی انبار",
            "ارزیابی گدام",
        ],
    ) {
        return Some(ClassifiedIntent::simple(
            UserIntent::InventoryValuation,
            0.95,
            IntentSource::Rules,
        ));
    }

    // Inventory SEARCH: only explicit "search ... for <term>" shapes. A bare
    // "search <term>" is deliberately not claimed.
    for marker in [
        "search inventory for ",
        "search stock for ",
        "search inventory ",
        "search stock ",
        "جستجو در گدام ",
        "جستجوی گدام ",
        "جستجو در انبار ",
        "جستجوی انبار ",
    ] {
        if let Some(pos) = lower.find(marker) {
            let term = normalized[pos + marker.len()..]
                .trim()
                .trim_matches(|c: char| c == '?' || c == '؟' || c == '.' || c == '،')
                .to_string();
            if !term.is_empty() {
                let mut c = ClassifiedIntent::simple(
                    UserIntent::InventorySearch,
                    0.92,
                    IntentSource::Rules,
                );
                c.parameters.item_name = Some(term.clone());
                c.parameters.query_text = Some(term);
                return Some(c);
            }
        }
    }

    // Inventory LIST: return all items when no product filter is requested.
    let list_phrases = [
        "items",
        "inventory",
        "list inventory",
        "list inventory items",
        "show inventory",
        "show me the inventory",
        "show stock",
        "show inventory stock",
        "what do we have in stock",
        "what we have in stock",
        "what's in stock",
        "whats in stock",
        "what is in stock",
        "what do we have",
        "what do we have in inventory",
        "what items do we have",
        "what items are in stock",
        "what is available",
        "what's available",
        "inventory list",
        "stock list",
        "available items",
        "available stock",
        "list available items",
        "list available stock",
        "list all items",
        "list all inventory",
        "list products",
        "list items",
        "show all items",
        "show all inventory",
        "show all stock",
        "show items",
        "show products",
        "show warehouse",
        "warehouse stock",
        "stock on hand",
        "items in stock",
        "all inventory",
        "all stock",
        "انبار",
        "موجودی",
        "موجودی انبار",
        "اجناس موجود",
        "کالاهای موجود",
        "چه چیزی در انبار داریم",
        "چی در انبار داریم",
        "لیست انبار",
        "show stock levels",
        "show low stock items",
        "show low stock",
        "stock levels",
        "low stock items",
        "انبار را نشان بده",
        "موجودی کالا را نشان بده",
        "موجودی کم را نشان بده",
        "موجودی را نشان بده",
    ];
    // A request is a "list" when the (trimmed, lowercased) message is one of
    // the known list phrases — not a substring match, which would swallow
    // add/sale/adjust requests that happen to contain "items"/"inventory".
    let trimmed = lower.trim();
    let is_list = list_phrases
        .iter()
        .any(|p| trimmed == *p || trimmed == format!("{}s", p));
    if is_list {
        let mut c = ClassifiedIntent::simple(UserIntent::InventoryList, 0.95, IntentSource::Rules);
        c.parameters.query_text = None;
        c.parameters.item_name = None;
        let low = contains_any(&lower, &["low stock", "موجودی کم", "کم موجود", "کم موجودی"]);
        c.parameters.low_stock = low;
        return Some(c);
    }

    let has_inventory = contains_any(
        &lower,
        &[
            "inventory",
            "stock",
            "stock level",
            "stock levels",
            "stock on hand",
            "انبار",
            "موجودی کالا",
            "موجودی گدام",
            "کالا",
            "موجودی",
        ],
    );

    // Action verbs that signal adding stock.
    let add_verbs = contains_any(
        &lower,
        &[
            "add ",
            "added ",
            "register stock",
            "stock in",
            "added stock",
            "record ",
            "record these",
            "save",
            "save these",
            "store ",
            "stored ",
            "ثبت کن",
            "ثبت شد",
            "موجودی اضافه",
            "اضافه کن",
            "اضافه شده",
            "به انبار اضافه",
            "به انبار ",
            "ذخیره",
            "ثبت",
        ],
    );
    // Action verbs that signal consuming / reducing stock.
    let adjust_verbs = contains_any(
        &lower,
        &[
            "used",
            "consumed",
            "took from stock",
            "reduced stock",
            "take ",
            "out of ",
            "decrease",
            "decreased",
            "adjust",
            "reduce",
            "reduced",
            "کم کن",
            "کاهش بده",
            "کم شد",
            "مصرف شد",
            "صرف شد",
            "از انبار کم",
            "انبار کم",
            "تنظیم",
        ],
    );
    let low_stock = contains_any(
        &lower,
        &[
            "low stock",
            "out of stock",
            "running low",
            "stock out",
            "کم موجود",
            "موجودی کم",
            "تمام شده",
        ],
    );
    // Directional "down" token (word-boundary aware so "download" never counts).
    let down = lower.contains(" down ") || lower.ends_with(" down") || lower == "down";

    let quantity = quantity_from_text(&lower);
    let has_qty_unit = quantity.is_some() && unit_from_text(&lower).is_some();

    // Count how many item-like segments (qty+unit pairs) the message contains,
    // and whether it mentions money for stock (cost/price).
    let parsed_items = parse_inventory_items(raw);
    let itemish = parsed_items
        .iter()
        .filter(|s| s.quantity.is_some() && s.unit.is_some())
        .count();
    let has_cost_price = contains_any(
        &lower,
        &[
            "cost",
            "price",
            "each",
            "sales",
            "dollar",
            "dollars",
            "$",
            "usd",
            "افغانی",
            "دالر",
            "قیمت",
        ],
    );

    // Strong decrease words signal an adjustment even without a quantity.
    let has_decrease = contains_any(
        &lower,
        &[
            "used",
            "consumed",
            "took",
            "reduced",
            "sold",
            "decreased",
            "کم شد",
            "مصرف شد",
            "صرف شد",
            "فروخته",
            "برداشته",
            "کاسته",
        ],
    );

    // SET path: set an item's stock to an absolute target (not a delta).
    // Fires only for explicit "set ... to N" style phrasings with a quantity,
    // so "add 15" / "adjust down 15" keep their delta semantics.
    let set_quantity = set_quantity_from_text(&lower, quantity);
    if let Some(target) = set_quantity {
        let mut classified =
            ClassifiedIntent::simple(UserIntent::InventorySetQuantity, 0.92, IntentSource::Rules);
        classified.parameters.quantity = Some(target);
        classified.parameters.unit = unit_from_text(&lower).map(|s| s.to_string());
        classified.parameters.item_name = item_name_from_text(&normalized);
        classified.parameters.query_text = classified.parameters.item_name.clone();
        return Some(classified);
    }

    // Receive path: stock coming *in* to an existing item.
    let receive_verbs = contains_any(
        &lower,
        &[
            "receive",
            "received",
            "restock",
            "stock in",
            "دریافت",
            "رسید",
        ],
    );
    if receive_verbs && has_qty_unit {
        let (head, _) = split_recipient(&normalized);
        let head_lower = head.to_lowercase();
        let mut classified =
            ClassifiedIntent::simple(UserIntent::InventoryReceive, 0.9, IntentSource::Rules);
        classified.parameters.items = parse_inventory_items(&head);
        classified.parameters.item_name = item_name_from_text(&head);
        classified.parameters.unit = unit_from_text(&head_lower).map(|s| s.to_string());
        classified.parameters.quantity = quantity_from_text(&head_lower);
        classified.parameters.min_stock = min_stock_from_text(&head_lower);
        if let Some(first) = classified.parameters.items.first() {
            if classified.parameters.unit_cost.is_none() {
                classified.parameters.unit_cost = first.unit_cost;
            }
            if classified.parameters.inventory_currency.is_none() {
                classified.parameters.inventory_currency = first.currency.clone();
            }
        }
        classified.parameters.query_text = classified.parameters.item_name.clone();
        return Some(classified);
    }

    // Issue path: stock going *out* to a destination (machine, person, site).
    let issue_verbs = lower.contains("issue")
        || lower.contains("issued")
        || contains_any(
            &lower,
            &["اخراج", "اکرای", "بده", "بدهم", "بدهید", "تحویل"],
        );
    if issue_verbs && has_qty_unit {
        let (head, destination) = split_recipient(&normalized);
        let head_lower = head.to_lowercase();
        let mut classified =
            ClassifiedIntent::simple(UserIntent::InventoryIssue, 0.9, IntentSource::Rules);
        classified.parameters.items = parse_inventory_items(&head);
        classified.parameters.item_name = item_name_from_text(&head);
        classified.parameters.unit = unit_from_text(&head_lower).map(|s| s.to_string());
        classified.parameters.quantity = quantity_from_text(&head_lower);
        classified.parameters.min_stock = min_stock_from_text(&head_lower);
        if let Some(first) = classified.parameters.items.first() {
            if classified.parameters.unit_cost.is_none() {
                classified.parameters.unit_cost = first.unit_cost;
            }
            if classified.parameters.inventory_currency.is_none() {
                classified.parameters.inventory_currency = first.currency.clone();
            }
        }
        classified.parameters.reference = destination;
        classified.parameters.query_text = classified.parameters.item_name.clone();
        return Some(classified);
    }

    // Sale path: qty+unit sold to a customer (inventory stock-out), even without
    // an inventory keyword. A real sale is an action verb indicating stock-out,
    // not a price phrase.
    // "selling price" / "sale price" / "قیمت فروش" are price labels, not a
    // sale. Without this a stock add that carries both a cost and a selling
    // price would be misread as selling the item.
    let price_label = lower.contains("selling price")
        || lower.contains("sale price")
        || lower.contains("selling ")
        || lower.contains("قیمت فروش")
        || lower.contains("قیمت فروخت")
        || lower.contains("قیمت خرید");
    let sale_verbs = !price_label
        && (lower.contains("sold")
            || lower.contains("sell ")
            || lower.contains("sale of")
            || lower.contains("sale to")
            || lower.contains("فروش")
            || lower.contains("فروخت"));

    if sale_verbs && has_qty_unit {
        // Split the customer off first so the destination never becomes part
        // of the item name (which would make the lookup fail).
        let (head, customer) = split_recipient(&normalized);
        let head_lower = head.to_lowercase();
        let mut classified =
            ClassifiedIntent::simple(UserIntent::InventorySale, 0.88, IntentSource::Rules);
        classified.parameters.items = parse_inventory_items(&head);
        classified.parameters.quantity = quantity_from_text(&head_lower);
        classified.parameters.unit = unit_from_text(&head_lower).map(|s| s.to_string());
        classified.parameters.item_name = item_name_from_text(&head);
        classified.parameters.query_text = classified.parameters.item_name.clone();
        classified.parameters.customer = customer;
        return Some(classified);
    }

    // A quantity+unit stock movement (e.g. "10 bags cement used") is
    // inherently inventory even when no explicit inventory keyword is present.
    if (adjust_verbs || has_decrease) && has_qty_unit && !has_cost_price {
        let intent = UserIntent::InventoryAdjust;
        let mut classified = ClassifiedIntent::simple(intent, 0.88, IntentSource::Rules);
        classified.parameters.item_name = item_name_from_text(&normalized);
        classified.parameters.unit = unit_from_text(&lower).map(|s| s.to_string());
        classified.parameters.quantity = quantity;
        classified.parameters.min_stock = min_stock_from_text(&lower);
        classified.parameters.query_text = classified.parameters.item_name.clone();
        classified.parameters.items = parsed_items;
        return Some(classified);
    }

    // Add path: this fires when the message clearly records stock, i.e.
    //   - an explicit add/save verb plus a qty+unit pair, OR
    //   - a structured item list (2+ qty+unit items), OR
    //   - a single qty+unit item that also carries a cost/price,
    // even when no literal "inventory"/"stock" keyword is present.
    let structured_list = itemish >= 2;
    let single_with_price = has_qty_unit && has_cost_price;
    // A bare structured line like "Engine Oil 25L — 50 units" (name, em-dash,
    // quantity + unit) is clearly a stock record even without a verb or price.
    let bare_structured = itemish >= 1
        && (normalized.contains('—') || normalized.contains('-') || normalized.contains(':'));
    if (add_verbs && has_qty_unit) || structured_list || single_with_price || bare_structured {
        // An explicit decrease ("sold 5 ...") should adjust, not add.
        if has_decrease && !has_cost_price {
            let mut classified =
                ClassifiedIntent::simple(UserIntent::InventoryAdjust, 0.86, IntentSource::Rules);
            classified.parameters.items = parsed_items;
            classified.parameters.quantity = quantity;
            classified.parameters.unit = unit_from_text(&lower).map(|s| s.to_string());
            classified.parameters.item_name = item_name_from_text(&normalized);
            classified.parameters.query_text = classified.parameters.item_name.clone();
            return Some(classified);
        }
        let mut classified =
            ClassifiedIntent::simple(UserIntent::InventoryAdd, 0.88, IntentSource::Rules);
        classified.parameters.items = parsed_items;
        if let Some(first) = classified.parameters.items.first() {
            classified.parameters.item_name = first.name.clone();
            classified.parameters.unit = first.unit.clone();
            classified.parameters.quantity = first.quantity;
            classified.parameters.min_stock = first.min_stock;
            classified.parameters.unit_cost = first.unit_cost;
            classified.parameters.selling_price = first.selling_price;
            classified.parameters.inventory_currency = first.currency.clone();
        }
        classified.parameters.query_text = classified.parameters.item_name.clone();
        return Some(classified);
    }

    if !has_inventory {
        return None;
    }

    let residual = residual_item_phrase(&normalized);
    let intent = if adjust_verbs && (quantity.is_some() || has_decrease) {
        UserIntent::InventoryAdjust
    } else if residual.is_none() {
        // A bare "what we have in stock" / "show stock" asks for the whole
        // list, not a search for an empty item name.
        UserIntent::InventoryList
    } else {
        UserIntent::InventoryQuery
    };

    let items = parse_inventory_items(raw);

    let mut classified = ClassifiedIntent::simple(intent, 0.88, IntentSource::Rules);
    if low_stock {
        classified.parameters.low_stock = true;
    }
    if intent == UserIntent::InventoryQuery {
        if let Some(name) = residual {
            classified.parameters.item_name = Some(name.clone());
            classified.parameters.query_text = Some(name);
        }
    }
    // Populate single-item fields from the first parsed item for backward compat.
    if let Some(first) = items.first() {
        if classified.parameters.item_name.is_none() {
            classified.parameters.item_name = first.name.clone();
        }
        if classified.parameters.unit.is_none() {
            classified.parameters.unit = first.unit.clone();
        }
        if classified.parameters.quantity.is_none() {
            classified.parameters.quantity = first.quantity;
        }
        if classified.parameters.min_stock.is_none() {
            classified.parameters.min_stock = first.min_stock;
        }
        if classified.parameters.unit_cost.is_none() {
            classified.parameters.unit_cost = first.unit_cost;
        }
        if classified.parameters.selling_price.is_none() {
            classified.parameters.selling_price = first.selling_price;
        }
        if classified.parameters.inventory_currency.is_none() {
            classified.parameters.inventory_currency = first.currency.clone();
        }
    } else {
        classified.parameters.item_name = item_name_from_text(&normalized);
        classified.parameters.unit = unit_from_text(&lower).map(|s| s.to_string());
        classified.parameters.quantity = quantity;
        classified.parameters.min_stock = min_stock_from_text(&lower);
    }
    classified.parameters.items = items;
    classified.parameters.query_text = classified.parameters.item_name.clone();
    Some(classified)
}

/// Strip price/cost phrases from a product name.
///
/// Examples:
///   "Engine Oil 25L each one costs $"   -> "Engine Oil 25L"
///   "Engine Oil 25L cost $70 each"      -> "Engine Oil 25L"
///   "Engine Oil 5L selling price $20"   -> "Engine Oil 5L"
fn strip_price_phrases(name: &str) -> String {
    let mut out = name.to_string();
    // Cut at the first price/cost keyword or dollar sign.
    for marker in [
        " each one costs",
        " each one cost",
        " each costs",
        " each cost",
        " costs",
        " cost ",
        " cost",
        " each",
        " price",
        " prices",
        " selling",
        " sells",
        " sell ",
        " sale",
        " $",
        "$",
    ] {
        let lower = out.to_lowercase();
        if let Some(pos) = lower.find(marker) {
            out.truncate(pos);
        }
    }
    // Drop any trailing stray single letters left behind (e.g. a leading "s").
    out = out.trim().to_string();
    if out.len() == 1 {
        return String::new();
    }
    out.trim_matches(|c: char| c == ',' || c == '.' || c == '،' || c == ';' || c == ':')
        .trim()
        .to_string()
}

/// Parse a money amount token that may carry a currency symbol or suffix.
///
/// Handles "$80", "98$", "80.", "1,200", "80USD". Unlike `parse_decimal`
/// (which is strict so that "25L" is never read as 25), this extracts the
/// leading numeric run and ignores surrounding currency characters.
fn parse_money_token(tok: &str) -> Option<Decimal> {
    let mut s = tok.to_string();
    for sym in [
        "$", "€", "£", "؋",        "usd", "us$", "afn", "dollar", "dollars", "afghani", "afghanis", "افغانی", "افغانۍ", "دالر", "ډالر",
    ] {
        s = s.replace(sym, "");
        s = s.replace(&sym.to_uppercase(), "");
    }
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if !s.chars().all(|c| {
        c.is_ascii_digit()
            || matches!(c, '۰'..='۹' | '٠'..='٩')
            || c == '.'
            || c == ','
    }) {
        return None;
    }
    parse_decimal(s)
}

/// Extract a unit cost from text. Supports "$80", "cost $80", "costs $80 each",
/// "cost 70 USD each", "per unit cost 80 dollars", "each costs $70".
fn extract_unit_cost(text: &str) -> Option<Decimal> {
    // Pattern: "<amount> <currency> each" / "each <amount>" — a trailing
    // "each" qualifies the preceding amount as a per-unit price. Only accept
    // it when the amount is unambiguously a price (followed by a currency
    // word, or coming right after "each") so a bare "10 units each" is never
    // mistaken for a price.
    {
        let toks: Vec<&str> = text.split_whitespace().collect();
        let is_currency = |t: &str| {
            matches!(
                t.trim_matches(|c: char| !c.is_alphanumeric()),
                "afghani" | "afghanis" | "usd" | "dollar" | "dollars" | "افغانی" | "افغانۍ"
                    | "دالر" | "ډالر"
            )
        };
        for (i, tok) in toks.iter().enumerate() {
            if *tok != "each" {
                continue;
            }
            // "each 5 dollars": the amount follows "each".
            if let Some(n) = toks.get(i + 1).and_then(|t| parse_money_token(t)) {
                return Some(n);
            }
            // "320 afghani each": the amount sits before a currency token.
            if let (Some(cur), Some(amt)) = (
                i.checked_sub(1).and_then(|j| toks.get(j)),
                i.checked_sub(2).and_then(|j| toks.get(j)),
            ) {
                if is_currency(cur) {
                    if let Some(n) = parse_money_token(amt) {
                        return Some(n);
                    }
                }
            }
        }
    }
    // Pattern: cost(s) <amount>
    for marker in [
        "each costs ",
        "each cost ",
        "unit cost ",
        "costs ",
        "cost ",
        // Dari/Pashto per-unit cost phrasings. Longer markers first so
        // "قیمت هر کدام" wins over "قیمت".
        "قیمت هر کدام ",
        "قیمت هر واحد ",
        "قیمت خرید ",
        "هر کدام ",
        "هر لیتر ",
        "هر کیلو ",
        "هر کیلوگرام ",
        "هر کانتینر ",
        "هر بوری ",
        "هر عدد ",
        "هر تن ",
        "هر متر ",
        "هر گالن ",
        "هر بوتل ",
        "هر قوطی ",
        "هر درام ",
        "هر رول ",
        "قیمت ",
        "sales for ",
    ] {
        if let Some(pos) = text.find(marker) {
            let rest = &text[pos + marker.len()..];
            // "قیمت فروش" is a selling price, never a unit cost.
            if marker == "قیمت " && (rest.starts_with("فروش") || rest.starts_with("فروخت")) {
                continue;
            }
            // "total cost 12000" / "قیمت مجموعی ..." describe a lot total, not
            // a per-unit cost. Skip a cost/price marker that is qualified by a
            // preceding total word so it is handled by `extract_total_cost`.
            let before_lower = text[..pos].trim_end().to_lowercase();
            let total_prefixed = before_lower.ends_with("total")
                || before_lower.ends_with("مجموعی")
                || before_lower.ends_with("مبلغ")
                || before_lower.ends_with("مجموع");
            if total_prefixed {
                continue;
            }
            // "قیمت خرید 120 لیتر ..." means the purchase-price line is
            // followed by quantity + unit, so the number is a quantity, not
            // the unit cost. Do not treat it as cost here; the quantity
            // extractor handles it.
            if marker.starts_with("قیمت خرید") || marker == "قیمت " {
                if let Some(num) = rest.split_whitespace().next() {
                    if parse_decimal(num).is_some()
                        && rest
                            .split_whitespace()
                            .nth(1)
                            .map(|t| unit_from_single(t).is_some())
                            .unwrap_or(false)
                    {
                        continue;
                    }
                }
            }
            if let Some(num) = rest.split_whitespace().next().and_then(parse_money_token) {
                return Some(num);
            }
        }
    }
    // Pattern: $<amount> — the first "$" that is not preceded by a sell word.
    let mut search = text;
    while let Some(pos) = search.find('$') {
        let rest = &search[pos + 1..];
        if let Some(num) = rest.split_whitespace().next().and_then(parse_money_token) {
            let before_lower = search[..pos].to_lowercase();
            let is_sell = ["sell ", "selling ", "price ", "sale "]
                .iter()
                .any(|m| before_lower.trim_end().ends_with(m.trim_end()));
            if !is_sell {
                return Some(num);
            }
        }
        search = &search[pos + 1..];
        if search.is_empty() {
            break;
        }
    }
    None
}

/// Extract an explicitly labeled lot total ("مبلغ ۵۰۰۰", "total 5000",
/// "مجموعی 5000"). This is the full-lot cost, not a per-unit price. The
/// caller must keep it separate from `unit_cost` and must never divide it
/// without asking the user.
fn extract_total_cost(text: &str) -> Option<Decimal> {
    for marker in [
        "مبلغ ",
        "مبلغ مجموعی ",
        "قیمت مجموعی ",
        "مجموعی ",
        "total cost ",
        "total price ",
        "in total ",
        "total ",
        "مجموع ",
    ] {
        if let Some(pos) = text.find(marker) {
            let rest = &text[pos + marker.len()..];
            // Skip a bare "total" that is part of a report phrase rather than
            // a price label (e.g. "show total items sold").
            if marker == "total " || marker == "مجموع " {
                let next = rest.split_whitespace().next().unwrap_or("");
                if parse_money_token(next).is_none() && parse_decimal(next).is_none() {
                    continue;
                }
            }
            if let Some(num) = rest.split_whitespace().next().and_then(parse_money_token) {
                return Some(num);
            }
        }
    }
    None
}

/// Extract a selling price from text. Supports "selling price $98", "sells for $98",
/// "price $98", "sell $98", "sale price 98$", "sale $98".
fn extract_selling_price(text: &str) -> Option<Decimal> {
    for marker in [
        "selling price ",
        "sell price ",
        "sale price ",
        "sells for ",
        "sell for ",
        "sells at ",
        "selling ",
        "sale ",
        "sell ",
        "price ",
        "قیمت فروش ",
        "قیمت فروخت ",
        "فروش ",
        "sales for ",
    ] {
        if let Some(pos) = text.find(marker) {
            let rest = &text[pos + marker.len()..];
            if let Some(num) = rest.split_whitespace().next().and_then(parse_money_token) {
                return Some(num);
            }
        }
    }
    // Fallback: second "$" amount.
    let mut dollars = Vec::new();
    let mut search = text;
    while let Some(pos) = search.find('$') {
        let rest = &search[pos + 1..];
        if let Some(num) = rest.split_whitespace().next().and_then(parse_money_token) {
            dollars.push(num);
        }
        search = &search[pos + 1..];
        if search.is_empty() {
            break;
        }
    }
    if dollars.len() >= 2 {
        return Some(dollars[1]);
    }
    None
}

/// Determine the currency mentioned in the text. Returns None when no explicit
/// currency is present so callers can apply the configured default.
/// Recognises "$", "us$", "usd", "dollar(s)", "afn", "afghani(s)" and their
/// Dari/Pashto forms. Both may appear; the first occurrence wins so totals are
/// never silently mixed.
fn extract_inventory_currency(
    text: &str,
    _uc: Option<Decimal>,
    _sp: Option<Decimal>,
) -> Option<String> {
    let lower = text.to_lowercase();
    let usd_markers = ["$", "us$", "usd", "dollar", "دالر", "ډالر"];
    let afn_markers = ["afn", "afghani", "افغانی", "افغانۍ"];

    let usd_pos = usd_markers.iter().filter_map(|m| lower.find(m)).min();
    let afn_pos = afn_markers.iter().filter_map(|m| lower.find(m)).min();

    match (usd_pos, afn_pos) {
        (Some(u), Some(a)) => Some(if u <= a { "USD" } else { "AFN" }.to_string()),
        (Some(_), None) => Some("USD".to_string()),
        (None, Some(_)) => Some("AFN".to_string()),
        (None, None) => None,
    }
}

/// Split a (possibly multi-item) inventory request into individual items.
///
/// Strategy:
/// 1. Split the message into segments at item-boundary markers: newlines,
///    semicolons, " and " / " و ", sentence-final periods (only when followed by
///    a space or end), and standalone commas that sit between two qty+unit
///    pairs (so "10 units, 15 units" splits, but "cost $70 each" does not).
/// 2. Within each segment, the em-dash ("—") separates attributes (name, qty,
///    cost, price) rather than items — a price-only clause without a name/qty
///    is merged into the preceding segment instead of becoming its own item.
/// 3. For each segment extract name, quantity, unit, unit cost, selling price
///    and currency independently, stripping price phrases from the name.
fn parse_inventory_items(raw: &str) -> Vec<InventoryItemSpec> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return vec![];
    }

    // ---- Step 1: segment into item-boundary chunks -------------------------
    let mut segments: Vec<String> = vec![trimmed.to_string()];

    // Hard structural boundaries first.
    segments = split_flat(&segments, &['\n', ';']);

    // Sentence boundaries: a period followed by whitespace (or at the end).
    segments = split_sentences(&segments);

    // " and " / " و " boundaries between items.
    segments = split_word_boundaries(&segments, &[" and ", " و "]);

    // Standalone commas that separate two quantity+unit pairs (e.g.
    // "Engine Oil 25L — 10 units, Engine Oil 5L — 15 units"). A comma that
    // sits inside an attribute list (e.g. "cost $70 each") is NOT a boundary.
    segments = split_comma_between_qty_unit(&segments);

    // Trim and drop empties.
    let mut segments: Vec<String> = segments
        .into_iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();

    // ---- Step 2: merge price-only clauses into previous segment -----------
    let mut merged: Vec<String> = Vec::new();
    for seg in segments {
        let looks_price_only = price_only_clause(&seg);
        if looks_price_only && !merged.is_empty() {
            let last = merged.last_mut().unwrap();
            last.push(' ');
            last.push_str(&seg);
        } else {
            merged.push(seg);
        }
    }

    // ---- Step 3: parse each segment into a spec ---------------------------
    let mut result: Vec<InventoryItemSpec> = Vec::new();
    for seg in merged {
        // Normalize Persian/Arabic variants and collapse whitespace per segment.
        let seg = dates::normalize_fa(&seg);
        let seg_lower = seg.to_lowercase();
        let name = item_name_from_text(&seg);
        let qty = quantity_from_text(&seg_lower);
        let unit = unit_from_text(&seg_lower);
        if name.is_none() && qty.is_none() {
            continue;
        }
        let clean_name = name.as_ref().map(|n| strip_price_phrases(n));
        let mut uc = extract_unit_cost(&seg_lower);
        let sp = extract_selling_price(&seg_lower);
        // A lot total ("مبلغ ۵۰۰۰", "total 5000", "مجموعی 5000") describes the
        // full-lot cost, not a per-unit price. Store it separately and never
        // divide it silently: dividing would invent a unit cost the user did
        // not state. If the same segment also has an explicit per-unit marker,
        // the unit cost wins and the total is ignored here.
        let total = extract_total_cost(&seg_lower);
        if uc.is_none() {
            if let Some(total) = total {
                // Leave unit_cost empty; the total is attached to the spec and
                // the user is asked to confirm the role of the amount.
                uc = None;
                let cur = extract_inventory_currency(&seg_lower, None, sp);
                result.push(InventoryItemSpec {
                    name: clean_name.or(name),
                    quantity: qty,
                    unit,
                    min_stock: min_stock_from_text(&seg_lower),
                    unit_cost: None,
                    selling_price: sp,
                    total_cost: Some(total),
                    currency: cur,
                });
                continue;
            }
        }
        let cur = extract_inventory_currency(&seg_lower, uc, sp);
        result.push(InventoryItemSpec {
            name: clean_name.or(name),
            quantity: qty,
            unit,
            min_stock: min_stock_from_text(&seg_lower),
            unit_cost: uc,
            selling_price: sp,
            total_cost: if uc.is_none() { total } else { None },
            currency: cur,
        });
    }

    // Dedup by lowercased name (keep first occurrence).
    let mut seen = std::collections::HashSet::new();
    let mut deduped = Vec::new();
    for spec in result {
        let key = spec.name.clone().unwrap_or_default().to_lowercase();
        if !key.is_empty() && !seen.insert(key) {
            continue;
        }
        deduped.push(spec);
    }
    deduped
}

/// Split every string in `segments` on each of the given single-char
/// delimiters, flattening the result.
fn split_flat(segments: &[String], delims: &[char]) -> Vec<String> {
    let mut out = Vec::new();
    for s in segments {
        let mut cur = String::new();
        for ch in s.chars() {
            if delims.contains(&ch) {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.push(ch);
            }
        }
        out.push(std::mem::take(&mut cur));
    }
    out
}

/// Split every string in `segments` at sentence-final periods ("." followed by
/// whitespace or end of string). Periods inside numbers ("$70.50") are kept.
fn split_sentences(segments: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for s in segments {
        let chars: Vec<char> = s.chars().collect();
        let mut cur = String::new();
        let mut i = 0;
        while i < chars.len() {
            let ch = chars[i];
            if ch == '.' {
                let next_is_space = chars.get(i + 1).map_or(true, |c| c.is_whitespace());
                // Keep decimal points (".5", "70.50"): previous and next are digits.
                let prev_is_digit = i > 0 && chars[i - 1].is_ascii_digit();
                let next_is_digit = chars.get(i + 1).map_or(false, |c| c.is_ascii_digit());
                if next_is_space && !(prev_is_digit && next_is_digit) {
                    out.push(std::mem::take(&mut cur));
                    i += 1;
                    continue;
                }
            }
            cur.push(ch);
            i += 1;
        }
        out.push(std::mem::take(&mut cur));
    }
    out
}

/// Split on exact word-boundary needles (" and ", " و ").
fn split_word_boundaries(segments: &[String], needles: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for s in segments {
        let mut remaining = s.as_str();
        while !remaining.is_empty() {
            let mut best: Option<(usize, usize)> = None;
            for needle in needles {
                let l = remaining.to_lowercase();
                if let Some(pos) = l.find(needle) {
                    let cand = (pos, needle.len());
                    best = match best {
                        None => Some(cand),
                        Some((bp, _)) if pos < bp => Some(cand),
                        other => other,
                    };
                }
            }
            match best {
                Some((pos, len)) => {
                    let part = remaining[..pos].to_string();
                    if !part.trim().is_empty() {
                        out.push(part);
                    }
                    remaining = &remaining[pos + len..];
                }
                None => {
                    out.push(remaining.to_string());
                    remaining = "";
                }
            }
        }
    }
    out
}

/// Split on commas only when both sides contain a recognized quantity+unit
/// pair (so "10 units, 15 units" splits but "cost $70 each" does not).
fn split_comma_between_qty_unit(segments: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for s in segments {
        let mut start = 0;
        let mut split_any = false;
        while let Some(pos) = s[start..].find(',') {
            let abs = start + pos;
            let left = &s[start..abs];
            let right = &s[abs + 1..];
            let left_has = has_leading_qty_unit(left);
            let right_has = has_leading_qty_unit(right);
            if left_has && right_has {
                out.push(s[start..abs].to_string());
                start = abs + 1;
                split_any = true;
            } else {
                start = abs + 1;
            }
        }
        if split_any {
            let tail = s[start..].to_string();
            if !tail.trim().is_empty() {
                out.push(tail);
            }
        } else {
            out.push(s.clone());
        }
    }
    out
}

/// True if `text` contains at least one number adjacent to a recognized unit.
fn has_qty_unit(text: &str) -> bool {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if unit_from_single(tok).is_some() {
            let has_num = i
                .checked_sub(1)
                .map_or(false, |j| parse_decimal(tokens[j]).is_some())
                || tokens
                    .get(i + 1)
                    .map_or(false, |t| parse_decimal(t).is_some());
            if has_num {
                return true;
            }
        }
        if parse_decimal(tok).is_some()
            && tokens
                .get(i + 1)
                .map_or(false, |t| unit_from_single(t).is_some())
        {
            return true;
        }
    }
    false
}

/// True if `text` contains at least one number immediately before a
/// recognized unit (the canonical "25 liters" quantity shape). A number after
/// a unit ("لیتر ۳۵۰") is a price, not a quantity.
fn has_leading_qty_unit(text: &str) -> bool {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if unit_from_single(tok).is_some() {
            if i.checked_sub(1)
                .and_then(|j| parse_decimal(tokens[j]))
                .is_some()
            {
                return true;
            }
        }
    }
    false
}

/// True if the segment looks like a price/cost-only clause with no item name
/// or quantity (e.g. "selling price $98", "cost $70 each").
fn price_only_clause(seg: &str) -> bool {
    let l = seg.to_lowercase();
    let has_price_word = l.contains("cost")
        || l.contains("price")
        || l.contains("sell")
        || l.contains("sales for")
        || l.contains("dollar")
        || l.contains("$")
        || l.contains("each")
        || l.contains("قیمت")
        || l.contains("فروش")
        || l.contains("فروخت")
        || l.contains("مبلغ")
        || l.contains("افغانی")
        || l.contains("دالر")
        || l.contains("دالر");
    let has_unit = unit_from_text(&l).is_some();
    // A money amount may be written as "$80", "80", "AFN 80" etc.; scan the
    // digit run of every token rather than requiring a bare numeric token.
    let has_number = seg.split_whitespace().any(|t| {
        t.chars()
            .filter(|c| c.is_ascii_digit() || matches!(c, '۰'..='۹' | '٠'..='٩'))
            .count()
            > 0
    });
    has_price_word && !has_unit && has_number
}

/// Extract a quantity from text: a number immediately before or near a unit token.
fn quantity_from_text(text: &str) -> Option<Decimal> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if unit_from_single(tok).is_some() {
            if let Some(prev) = i.checked_sub(1).and_then(|j| parse_decimal(tokens[j])) {
                return Some(prev.clamp_scale()?);
            }
            if let Some(next) = tokens.get(i + 1).and_then(|t| parse_decimal(t)) {
                return Some(next.clamp_scale()?);
            }
        }
        if let Some(num) = parse_decimal(tok) {
            // Look ahead: if the next token is a unit, this number is the quantity.
            if tokens.get(i + 1).map(|t| unit_from_single(t)).is_some() {
                return Some(num.clamp_scale()?);
            }
        }
    }
    None
}

/// Extract a unit token from text.
fn unit_from_text(text: &str) -> Option<String> {
    text.split_whitespace()
        .find(|tok| unit_from_single(tok).is_some())
        .map(|tok| unit_from_single(tok).unwrap().to_string())
}

fn unit_from_single(tok: &str) -> Option<&'static str> {
    let t = tok
        .trim_matches(|c: char| c == ',' || c == '.' || c == '،' || c == ';' || c == ':')
        .to_lowercase();
    match t.as_str() {
        "bag" | "bags" | "بوری" | "بورى" | "بوړې" => Some("bag"),
        "kg" | "kgs" | "kilo" | "kilos" | "kilogram" | "kilograms" | "کیلو" | "کیلوگرام" => {
            Some("kg")
        }
        "ton" | "tons" | "tonne" | "tonnes" | "تن" => Some("ton"),
        "liter" | "liters" | "litre" | "litres" | "لیتر" | "ل" | "l" => Some("liter"),
        "piece" | "pieces" | "pcs" | "unit" | "units" | "عدد" | "ادد" => Some("piece"),
        "meter" | "meters" | "metre" | "metres" | "متر" => Some("meter"),
        "roll" | "rolls" | "رول" => Some("roll"),
        "container" | "containers" | "کانتینر" | "کانتینرها" => Some("container"),
        "can" | "cans" | "قوطی" => Some("can"),
        "drum" | "drums" | "درام" => Some("drum"),
        "bottle" | "bottles" | "بوتل" | "بوتلها" => Some("bottle"),
        "gallon" | "gallons" | "گالن" => Some("gallon"),
        _ => None,
    }
}

/// Normalize a unit token ("containers", "لیتر", ...) to its canonical form.
pub(crate) fn normalize_unit_token(raw: &str) -> Option<String> {
    unit_from_single(raw).map(|u| u.to_string())
}

/// Extract the item name: text minus verbs, quantity, unit, and filler words.
fn item_name_from_text(text: &str) -> Option<String> {
    let cleaned = strip_date_phrases(&dates::normalize_fa(text));

    // Multi-word phrases to drop (matched case-insensitively on the whole text).
    let mut out = cleaned.to_string();
    for stop in [
        "record these items",
        "record these",
        "record this item",
        "record item",
        "register stock",
        "stock in",
        "receive stock",
        "received",
        "receive",
        "issue stock",
        "issued",
        "issue",
        "used from stock",
        "took from stock",
        "reduced stock",
        "adjusted stock",
        "اضافه کن",
        "اضافه شده",
        "ثبت کن",
        "ثبت شد",
        "موجودی اضافه",
        "کم شد",
        "مصرف شد",
        "صرف شد",
        "از انبار کم",
        "انبار کم",
        "to inventory",
        "to stock",
        " dollar",
        " dollars",
        "each costs",
        "each cost",
        "each one costs",
        "cost per container",
        "cost per unit",
        "per unit cost",
        "به انبار اضافه",
        "به انبار",
        "به گدام اضافه کن",
        "به گدام اضافه",
        "به گدام",
        "گدام",
        "قیمت مجموعی",
        "قیمت",
    ] {
        out = replace_case_insensitive(&out, stop, " ");
    }

    // Drop a leading colon and any "items:" label residue.
    let out = out.replace(':', " ");

    // Single-word fillers dropped per token.
    let stop_words = [
        "add",
        "added",
        "adjust",
        "adjusted",
        "decrease",
        "decreased",
        "reduce",
        "reduced",
        "take",
        "taken",
        "inventory",
        "stock",
        "the",
        "a",
        "an",
        "of",
        "on",
        "from",
        "used",
        "consumed",
        "took",
        "reduced",
        "to",
        "in",
        "out",
        "and",
        "record",
        "these",
        "this",
        "item",
        "items",
        "save",
        "receive",
        "received",
        "issue",
        "issued",
        "each",
        "costs",
        "cost",
        "price",
        "selling",
        "sells",
        "sell",
        "sold",
        "sale",
        "for",
        "at",
        "dollar",
        "dollars",
        " usd ",
        " afn ",
        "usd",
        "afn",
        " dollar ",
        " dollars ",
        " sales for ",
        "afghani",
        "afghanis",
        "افغانی",
        "افغانۍ",
        "دالر",
        "ډالر",
        "با",
        "مجموعی",
        "مبلغ",
        "قیمت",
        "قیمت خرید",
        "قیمت فروش",
        "قیمت هر",
        "that",
        "which",
        "to",
        "برای",
        "کالا",
        "موجودی",
        "انبار",
        "را",
        "به",
        "از",
        "ثبت",
        "کن",
        "دریافت",
        "اختراج",
        "اخراج",
        "اکرای",
        "در",
        "هر",
        "فی",
        "کدام",
        "فروش",
        "فروخت",
        "خرید",
        "خریدم",
        "خریدیم",
        "خریداری",
        "خریداری کردم",
        "کردم",
        "کردیم",
        "دانه",
        "مجموع",
        "شد",
        "که",
        "این",
        "آن",
        "امروز",
        "دیروز",
        "چقدر",
        "چند",
        "کردیم",
        "کردم",
        "کرد",
        "کرده",
        "کنیم",
        "کنم",
        "می",
        "bought",
        "buy",
        "bought them",
        "purchased",
        "purchase",
        "did",
        "do",
        "does",
        "we",
        "i",
        "have",
        "has",
        "had",
        "how",
        "much",
        "many",
        "show",
        "total",
        "report",
        "history",
        "movement",
        "movements",
        "transaction",
        "transactions",
        "happened",
        "check",
        "tell",
        "give",
        "please",
        "me",
        "us",
        "my",
        "our",
        "all",
        "some",
        "you",
        "them",
        "everything",
        "nothing",
        "available",
        "list",
        "what",
        "s",
        "more",
        "other",
        "new",
        "set",
        // Lifecycle verbs must never become part of an item name.
        "archive",
        "archived",
        "delete",
        "remove",
        "restore",
        "unarchive",
        "reactivate",
        "بایگانی",
        "آرشیو",
        "ارشیو",
        "حذف",
        "پاک",
        "بازگردان",
        "بازگردانی",
        // Temporal/date-filter words must never become item names.
        "week",
        "weeks",
        "month",
        "months",
        "year",
        "years",
        "today",
        "yesterday",
        "بده",
        "بدهم",
        "بدهید",
        "دیگر",
        "جدید",
        "تنظیم",
        "up",
        "down",
    ];

    let kept: Vec<String> = out
        .split_whitespace()
        .filter(|tok| {
            let tok = tok.trim_matches(|c: char| {
                c == ',' || c == '.' || c == '،' || c == '?' || c == '؟' || c == '!' || c == '—' || c == '-'
            });
            if tok.is_empty() {
                return false;
            }
            let lower = tok.to_lowercase();
            if stop_words.contains(&lower.as_str()) {
                return false;
            }
            // Drop pure numbers and money tokens (e.g. "11", "11$", "$11"),
            // but KEEP product-size tokens like "5L" / "25L" that mix digits
            // and letters.
            if parse_decimal(tok).is_some() {
                return false;
            }
            if parse_money_token(tok).is_some() {
                return false;
            }
            if unit_from_single(tok).is_some() {
                return false;
            }
            true
        })
        .map(|tok| {
            tok.trim_matches(|c: char| {
                c == ',' || c == '.' || c == '،' || c == '?' || c == '؟' || c == '!' || c == '—' || c == '-'
            })
        })
        .filter(|tok| !tok.is_empty() && *tok != "—" && *tok != "-")
        .map(|tok| tok.to_string())
        .collect();

    let result = kept.join(" ").trim().to_string();
    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

/// Replace all case-insensitive occurrences of `needle` in `haystack` with
/// `replacement`, returning the new string.
pub(crate) fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    let lower_hay = haystack.to_lowercase();
    let lower_needle = needle.to_lowercase();
    let mut result = String::new();
    let mut start = 0;
    let bytes = haystack.as_bytes();
    let _ = bytes;
    while let Some(pos) = lower_hay[start..].find(&lower_needle) {
        let abs = start + pos;
        result.push_str(&haystack[start..abs]);
        result.push_str(replacement);
        start = abs + lower_needle.len();
    }
    result.push_str(&haystack[start..]);
    result
}

/// Extract minimum stock level from "minimum N" / "min stock N" / "حداقل N".
fn min_stock_from_text(text: &str) -> Option<Decimal> {
    let lower = text.to_lowercase();
    for marker in [
        "minimum ",
        "min stock ",
        "min stock of ",
        "min of ",
        "at least ",
        "حداقل ",
        "حداقل_stock ",
        "stock minimum ",
    ] {
        if let Some(pos) = lower.find(marker) {
            let rest = &text[pos + marker.len()..];
            if let Some(num) = parse_decimal(rest.split_whitespace().next().unwrap_or("")) {
                return Some(num.clamp_scale()?);
            }
        }
    }
    None
}

/// Parse a decimal from a token that may contain Persian/Arabic digits or punctuation.
fn parse_decimal(tok: &str) -> Option<Decimal> {
    let cleaned: String = tok
        .chars()
        .map(|c| match c {
            '۰'..='۹' => char::from_u32(c as u32 - 0x06F0 + 0x30),
            '٠'..='٩' => char::from_u32(c as u32 - 0x0660 + 0x30),
            c if c.is_ascii_digit() || c == '.' || c == ',' => Some(c),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let cleaned = cleaned.replace(',', "");
    Decimal::from_str(cleaned.trim()).ok()
}

/// Normalize a unit to its canonical English form.
fn normalize_unit(value: &str) -> Option<String> {
    unit_from_single(value).map(|s| s.to_string())
}

/// Clean an item name: remove trailing stop words and punctuation.
fn clean_item_name(value: &str) -> String {
    let stop_words = [
        " today",
        " yesterday",
        " this",
        " last",
        " for",
        " from",
        " in",
        " on",
        " inventory",
        " stock",
        " را",
        " امروز",
        " دیروز",
        " ماه",
        " هفته",
        " بوری",
        " کلو",
        " Litr",
        "Count",
    ];
    let mut out = value.trim().to_string();
    for stop in stop_words {
        if let Some(pos) = out.find(stop) {
            out.truncate(pos);
        }
    }
    out.trim_matches(|c: char| c == ',' || c == '.' || c == '،' || c == '?' || c == '!')
        .trim()
        .to_string()
}

/// Clamp scale to 4 decimals to match the DB NUMERIC(18,4) type.
trait ClampScale {
    fn clamp_scale(self) -> Option<Decimal>;
}
impl ClampScale for Decimal {
    fn clamp_scale(self) -> Option<Decimal> {
        Some(self.round_dp(4))
    }
}

pub fn normalize_category(value: &str) -> Option<String> {
    if let Some(canonical) = category_from_text(value) {
        return Some(canonical);
    }
    let cleaned = value.trim();
    let words = cleaned.split_whitespace().count();
    if cleaned.is_empty()
        || cleaned.eq_ignore_ascii_case("expenses")
        || cleaned.eq_ignore_ascii_case("expense")
        || cleaned == "مصارف"
        || words > 3
    {
        None
    } else {
        Some(cleaned.to_string())
    }
}

fn category_from_text(n: &str) -> Option<String> {
    let lower = dates::normalize_fa(n).to_lowercase();
    let mappings: &[(&str, &[&str])] = &[
        (
            "fuel",
            &[
                "fuel",
                "petrol",
                "diesel",
                "gas",
                "تیل",
                "پترول",
                "دیزل",
                "بنزین",
                "تیل موتر",
            ],
        ),
        (
            "salary",
            &[
                "salary",
                "wage",
                "wages",
                "payroll",
                "معاش",
                "معاشات",
                "حقوق",
            ],
        ),
        (
            "food",
            &[
                "food",
                "meal",
                "lunch",
                "dinner",
                "غذا",
                "ناهار",
                "شام",
                "ناشتا",
            ],
        ),
        (
            "transport",
            &[
                "transport",
                "transportation",
                "taxi",
                "fare",
                "ترانسپورت",
                "کرایه",
                "موتر",
            ],
        ),
        ("rent", &["rent", "lease", "اجاره", "کرایه خانه"]),
        (
            "utilities",
            &[
                "electricity",
                "water bill",
                "utility",
                "برق",
                "آب",
                "بل برق",
            ],
        ),
        (
            "materials",
            &[
                "material",
                "materials",
                "cement",
                "steel",
                "مواد",
                "سمنت",
                "آهن",
            ],
        ),
        ("maintenance", &["repair", "maintenance", "تعمیر", "ترمیم"]),
        ("office", &["office", "stationery", "اداری", "قرطاسیه"]),
    ];
    for (canonical, synonyms) in mappings {
        if synonyms.iter().any(|s| lower.contains(s)) {
            return Some((*canonical).to_string());
        }
    }
    None
}

fn extract_paid_to(n: &str) -> Option<String> {
    if !contains_any(
        n,
        &["paid to", "payment to", "پرداخت به", "پرداخت شده به", "به "],
    ) {
        return None;
    }
    if let Some(pos) = n.find("paid to ") {
        return Some(clean_person(&n[pos + "paid to ".len()..]));
    }
    if let Some(pos) = n.find("payment to ") {
        return Some(clean_person(&n[pos + "payment to ".len()..]));
    }
    if let Some(pos) = n.find("پرداخت شده به ") {
        return Some(clean_person(&n[pos + "پرداخت شده به ".len()..]));
    }
    if let Some(pos) = n.find("پرداخت به ") {
        return Some(clean_person(&n[pos + "پرداخت به ".len()..]));
    }
    // "مصرفهایی که به احمد پرداخت شده" / "expenses to Ahmad"
    if contains_any(n, &["پرداخت", "مصرف", "expense"]) {
        if let Some(pos) = n.find(" به ") {
            return Some(clean_person(&n[pos + " به ".len()..]));
        }
        if let Some(pos) = n.find(" to ") {
            return Some(clean_person(&n[pos + " to ".len()..]));
        }
    }
    None
}

fn extract_paid_by(n: &str) -> Option<String> {
    for marker in ["paid by ", "by me", "توسط من", "از طرف من", "خودم"] {
        if n.contains(marker) {
            if marker == "paid by " {
                let value = clean_person(&n[n.find(marker).unwrap() + marker.len()..]);
                if !value.is_empty() {
                    return Some(value);
                }
            }
            return Some("me".to_string());
        }
    }
    None
}

fn extract_project(n: &str) -> Option<String> {
    for marker in ["project ", "پروژه "] {
        if let Some(pos) = n.find(marker) {
            let value = clean_person(&n[pos + marker.len()..]);
            if !value.is_empty() {
                return Some(value);
            }
        }
    }
    None
}

fn extract_limit(n: &str) -> Option<i64> {
    let lower = n.to_lowercase();
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    for (index, token) in tokens.iter().enumerate() {
        if matches!(*token, "latest" | "last" | "recent" | "آخری" | "اخیر") {
            if let Some(next) = tokens.get(index + 1).and_then(|t| parse_digits(t)) {
                return Some(next.clamp(1, 100));
            }
        }
        if matches!(*token, "expenses" | "records" | "معامله" | "مصرف") {
            if let Some(prev) = index.checked_sub(1).and_then(|i| parse_digits(tokens[i])) {
                return Some(prev.clamp(1, 100));
            }
        }
    }
    None
}

fn parse_digits(value: &str) -> Option<i64> {
    let normalized: String = value
        .chars()
        .map(|c| match c {
            '۰'..='۹' => char::from_u32(c as u32 - 0x06F0 + 0x30).unwrap_or(c),
            '٠'..='٩' => char::from_u32(c as u32 - 0x0660 + 0x30).unwrap_or(c),
            c => c,
        })
        .filter(|c| c.is_ascii_digit())
        .collect();
    normalized.parse::<i64>().ok()
}

fn extract_amount(n: &str) -> Option<Decimal> {
    for token in n.split_whitespace() {
        if let Some(value) = parse_decimal(token.trim_matches(|c: char| c == '،' || c == ',' || c == '.')) {
            return Some(value);
        }
        let cleaned: String = token
            .chars()
            .filter(|c| c.is_ascii_digit() || *c == '.' || *c == ',')
            .collect();
        if cleaned.is_empty() {
            continue;
        }
        let cleaned = cleaned.replace(',', "");
        if let Ok(value) = Decimal::from_str(&cleaned) {
            // Ignore years and tiny counts; a real amount is >= 1 and not a
            // 4-digit year.
            let as_i64 = value.to_string().parse::<i64>().unwrap_or(0);
            if !(1900..=2200).contains(&as_i64) {
                return Some(value);
            }
        }
    }
    None
}

fn extract_currency(n: &str) -> Option<String> {
    let lower = n.to_lowercase();
    for code in ["AFN", "USD", "EUR", "GBP", "TRY"] {
        if lower.contains(&code.to_lowercase()) {
            return Some(code.to_string());
        }
    }
    if n.contains("افغانی") || n.contains("افغانۍ") {
        return Some("AFN".to_string());
    }
    if n.contains("دالر") || n.contains("دلار") {
        return Some("USD".to_string());
    }
    None
}

fn extract_reference(n: &str) -> Option<String> {
    for token in n.split_whitespace() {
        let upper = token.to_uppercase();
        if upper.starts_with("TXN-") || upper.starts_with("REV-") {
            return Some(
                token
                    .trim_matches(|c: char| !c.is_alphanumeric() && c != '-')
                    .to_string(),
            );
        }
    }
    None
}

fn clean_person(value: &str) -> String {
    let stop_words = [
        " today",
        " yesterday",
        " this",
        " last",
        " for",
        " from",
        " in",
        " on",
        " expenses",
        " expense",
        " را",
        " امروز",
        " دیروز",
        " ماه",
        " هفته",
        " پرداخت",
        " شده",
        " نشان",
        " بده",
        " است",
        " بود",
        "،",
        ".",
        "?",
        "!",
        "۔",
    ];
    let mut out = value.trim().to_string();
    for stop in stop_words {
        if let Some(pos) = out.find(stop) {
            out.truncate(pos);
        }
    }
    out.trim_matches(|c: char| c == ',' || c == '.' || c == '،' || c == '?' || c == '!')
        .trim()
        .to_string()
}

fn string_field(raw: &Value, keys: &[&str]) -> Option<String> {
    for key in keys {
        if let Some(value) = raw.get(*key) {
            if let Some(s) = value.as_str() {
                let s = s.trim();
                if !s.is_empty() && !s.eq_ignore_ascii_case("null") {
                    return Some(s.to_string());
                }
            }
        }
    }
    None
}

fn first_string_in_array(raw: &Value, key: &str) -> Option<String> {
    raw.get(key)?
        .as_array()?
        .iter()
        .find_map(|v| v.as_str().map(|s| s.to_string()))
}

fn int_field(raw: &Value, keys: &[&str]) -> Option<i64> {
    for key in keys {
        if let Some(value) = raw.get(*key) {
            if let Some(n) = value.as_i64() {
                return Some(n);
            }
            if let Some(s) = value.as_str() {
                if let Some(n) = parse_digits(s) {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn decimal_field(raw: &Value, keys: &[&str]) -> Option<Decimal> {
    for key in keys {
        if let Some(value) = raw.get(*key) {
            if let Some(f) = value.as_f64() {
                return Decimal::from_f64_retain(f);
            }
            if let Some(s) = value.as_str() {
                let cleaned = s.replace(',', "");
                if let Ok(d) = Decimal::from_str(cleaned.trim()) {
                    return Some(d);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod purpose_regression_tests {
    use super::*;

    #[test]
    fn expense_create_extracts_dari_purpose_and_preserves_source() {
        let original = "یک مصرف جدید ثبت کن: مبلغ ۱۰۰ افغانی بابت خرید تیل آزمایشی، پرداخت به احمد، تاریخ امروز.";
        let classified = classify(original, None, Language::Dari);
        assert_eq!(classified.intent, UserIntent::ExpenseCreate);
        assert_eq!(classified.parameters.amount, Some(Decimal::from(100)));
        assert_eq!(classified.parameters.source_text.as_deref(), Some(original));
        assert_eq!(
            classified.parameters.description.as_deref(),
            Some("خرید تیل آزمایشی")
        );
        assert!(classified.parameters.raw.is_null());
    }

    #[test]
    fn expense_create_extracts_english_purpose_and_preserves_source() {
        let original =
            "Record a new expense: amount 100 AFN for vehicle fuel purchase, paid to Ahmad, today.";
        let classified = classify(original, None, Language::English);
        assert_eq!(classified.parameters.source_text.as_deref(), Some(original));
        assert_eq!(
            classified.parameters.description.as_deref(),
            Some("vehicle fuel purchase")
        );
    }

    #[test]
    fn expense_create_without_purpose_does_not_use_instruction_as_description() {
        let original = "یک مصرف جدید ثبت کن: مبلغ ۱۰۰ افغانی، پرداخت به احمد، تاریخ امروز.";
        let classified = classify(original, None, Language::Dari);
        assert_eq!(classified.parameters.source_text.as_deref(), Some(original));
        assert_eq!(classified.parameters.description, None);
    }

    #[test]
    fn simple_classification_retains_source_when_raw_is_null() {
        let original = "show me expenses";
        let classified = classify(original, None, Language::English);
        assert_eq!(classified.parameters.source_text.as_deref(), Some(original));
        assert!(classified.parameters.raw.is_null());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(text: &str) -> ClassifiedIntent {
        classify(text, None, Language::English)
    }

    fn assert_expense(text: &str, intent: UserIntent) {
        let classified = c(text);
        assert_eq!(classified.intent, intent, "text: {text}");
    }

    #[test]
    fn english_expense_lists() {
        assert_expense("What are today's expenses?", UserIntent::ExpenseList);
        assert_expense("Show today's expenses", UserIntent::ExpenseList);
        assert_expense("Show me all expenses", UserIntent::ExpenseList);
        assert_expense("Show last month's expenses", UserIntent::ExpenseList);
        assert_expense("Show expenses from November", UserIntent::ExpenseList);
        assert_expense("Show expenses from yesterday", UserIntent::ExpenseList);
        assert_expense("List fuel expenses this month", UserIntent::ExpenseList);
        assert_expense("Show salary expenses", UserIntent::ExpenseList);
        assert_expense("Show all expenses paid to Ahmad", UserIntent::ExpenseList);
        assert_expense("Show expenses paid by me", UserIntent::ExpenseList);
        assert_expense("Show the latest 20 expenses", UserIntent::ExpenseList);
    }

    #[test]
    fn english_summaries() {
        assert_expense("How much did we spend today?", UserIntent::ExpenseSummary);
        assert_expense(
            "How much did we spend last month?",
            UserIntent::ExpenseSummary,
        );
    }

    #[test]
    fn combined_income_expense_summary_is_classified_as_combined() {
        let classified = classify(
            "Show total income and expenses separately",
            None,
            Language::English,
        );
        assert_eq!(classified.intent, UserIntent::CombinedSummary);

        let classified = classify(
            "مجموع عواید و مصارف ثبت‌شده را جداگانه نشان بده",
            None,
            Language::Dari,
        );
        assert_eq!(classified.intent, UserIntent::CombinedSummary);
    }

    #[test]
    fn income_list_and_summary_routes_are_classified() {
        assert_eq!(c("Show income records").intent, UserIntent::IncomeList);
        assert_eq!(c("Total income this month").intent, UserIntent::IncomeSummary);
    }

    #[test]
    fn ai_income_list_and_summary_intents_are_recognized() {
        for (intent_name, expected) in [
            ("income.list", UserIntent::IncomeList),
            ("income.summary", UserIntent::IncomeSummary),
        ] {
            let ai = UnderstandResponse {
                intent: intent_name.to_string(),
                language: None,
                confidence: 0.95,
                entities: serde_json::json!({}),
                parameters: serde_json::json!({}),
                requires_confirmation: false,
                uncertain_fields: vec![],
                clarification_needed: false,
                clarification_question: None,
            };
            assert_eq!(classify("income", Some(&ai), Language::English).intent, expected);
        }
    }

    #[test]
    fn english_date_ranges() {
        assert_eq!(
            c("What are today's expenses?").parameters.date_range,
            DateRangeSpec::Today
        );
        assert_eq!(
            c("Show last month's expenses").parameters.date_range,
            DateRangeSpec::LastMonth
        );
        assert_eq!(
            c("Show expenses from yesterday").parameters.date_range,
            DateRangeSpec::Yesterday
        );
        assert_eq!(
            c("Show expenses from November").parameters.date_range,
            DateRangeSpec::Month {
                year: None,
                month: 11
            }
        );
        assert_eq!(
            c("Show me all expenses").parameters.date_range,
            DateRangeSpec::All
        );
        assert_eq!(c("What are today's expenses?").parameters.category, None);
        assert_eq!(c("Show the latest 20 expenses").parameters.limit, Some(20));
    }

    #[test]
    fn month_names_only_match_whole_words() {
        assert_eq!(parse_date_from_text("maybe next time"), None);
        assert_eq!(parse_date_from_text("marching orders"), None);
        assert_eq!(
            parse_date_from_text("show expenses from may"),
            Some(DateRangeSpec::Month { year: None, month: 5 })
        );
    }

    #[test]
    fn parse_dari_relative_dates() {
        let today = crate::dates::today_in_kabul();
        // Day before yesterday (پریروز)
        let result = parse_date_from_text("پریروز");
        assert!(matches!(
            result,
            Some(DateRangeSpec::Absolute { from, to })
                if from == today - chrono::Duration::days(2)
                    && to == today - chrono::Duration::days(2)
        ));
        // Tomorrow (فردا)
        let result = parse_date_from_text("فردا");
        assert!(matches!(
            result,
            Some(DateRangeSpec::Absolute { from, to })
                if from == today + chrono::Duration::days(1)
                    && to == today + chrono::Duration::days(1)
        ));
        // English equivalents still work
        assert_eq!(
            parse_date_from_text("day before yesterday"),
            Some(DateRangeSpec::Absolute {
                from: today - chrono::Duration::days(2),
                to: today - chrono::Duration::days(2),
            })
        );
        assert_eq!(
            parse_date_from_text("tomorrow"),
            Some(DateRangeSpec::Absolute {
                from: today + chrono::Duration::days(1),
                to: today + chrono::Duration::days(1),
            })
        );
    }

    #[test]
    fn inventory_choose_intent_prefers_mutation_over_read() {
        // AI says InventoryAdd, rule says InventoryList → AI (mutation) wins.
        assert_eq!(
            choose_intent(UserIntent::InventoryList, UserIntent::InventoryAdd),
            UserIntent::InventoryAdd
        );
        // AI says InventoryAdjust, rule says InventoryQuery → AI wins.
        assert_eq!(
            choose_intent(UserIntent::InventoryQuery, UserIntent::InventoryAdjust),
            UserIntent::InventoryAdjust
        );
        // AI says InventorySale, rule says InventoryList → AI wins.
        assert_eq!(
            choose_intent(UserIntent::InventoryList, UserIntent::InventorySale),
            UserIntent::InventorySale
        );
        // AI says InventoryReceive, rule says InventoryQuery → AI wins.
        assert_eq!(
            choose_intent(UserIntent::InventoryQuery, UserIntent::InventoryReceive),
            UserIntent::InventoryReceive
        );
        // AI says InventoryIssue, rule says InventoryList → AI wins.
        assert_eq!(
            choose_intent(UserIntent::InventoryList, UserIntent::InventoryIssue),
            UserIntent::InventoryIssue
        );
        // Read-vs-read: rule wins by default.
        assert_eq!(
            choose_intent(UserIntent::InventoryList, UserIntent::InventoryQuery),
            UserIntent::InventoryList
        );
    }

    #[test]
    fn english_filters() {
        assert_eq!(
            c("List fuel expenses this month")
                .parameters
                .category
                .as_deref(),
            Some("fuel")
        );
        assert_eq!(
            c("Show salary expenses").parameters.category.as_deref(),
            Some("salary")
        );
        assert_eq!(
            c("Show all expenses paid to Ahmad")
                .parameters
                .paid_to
                .as_deref(),
            Some("Ahmad")
        );
        assert_eq!(
            c("Show expenses paid by me").parameters.paid_by.as_deref(),
            Some("me")
        );
    }

    #[test]
    fn dari_expense_lists() {
        assert_expense("تمام مصارف را نشان بده", UserIntent::ExpenseList);
        assert_expense("مصارف امروز را نشان بده", UserIntent::ExpenseList);
        assert_expense("مصارف دیروز را نشان بده", UserIntent::ExpenseList);
        assert_expense("مصارف ماه گذشته را نشان بده", UserIntent::ExpenseList);
        assert_expense("مصارف ماه جاری را نشان بده", UserIntent::ExpenseList);
        assert_expense("مصارف ماه عقرب را نشان بده", UserIntent::ExpenseList);
        assert_expense(
            "برای لیست تمام مصارفات انجام شده را بده",
            UserIntent::ExpenseList,
        );
        assert_expense("لیست مصارف را میخواهم", UserIntent::ExpenseList);
        assert_expense("مصارف تیل را نشان بده", UserIntent::ExpenseList);
        assert_expense("مصارف معاشات را نشان بده", UserIntent::ExpenseList);
        assert_expense(
            "مصرفهایی که به احمد پرداخت شده را نشان بده",
            UserIntent::ExpenseList,
        );
        assert_expense(
            "مصارف انجامشده توسط من را نشان بده",
            UserIntent::ExpenseList,
        );
    }

    #[test]
    fn dari_summaries() {
        assert_expense("مجموع مصارف امروز چقدر است؟", UserIntent::ExpenseSummary);
        assert_expense("امروز چقدر مصرف کرده ایم؟", UserIntent::ExpenseSummary);
        assert_expense("مجموع مصرف ماه گذشته چقدر شده؟", UserIntent::ExpenseSummary);
    }

    #[test]
    fn dari_date_ranges() {
        assert_eq!(
            c("مصارف امروز را نشان بده").parameters.date_range,
            DateRangeSpec::Today
        );
        assert_eq!(
            c("مصارف ماه گذشته را نشان بده").parameters.date_range,
            DateRangeSpec::LastMonth
        );
        assert_eq!(
            c("مصارف ماه جاری را نشان بده").parameters.date_range,
            DateRangeSpec::ThisMonth
        );
        assert_eq!(
            c("مصارف ماه عقرب را نشان بده").parameters.date_range,
            DateRangeSpec::ShamsiMonth {
                year: None,
                month: 8
            }
        );
        assert_eq!(
            c("تمام مصارف را نشان بده").parameters.date_range,
            DateRangeSpec::All
        );
        assert_eq!(c("مصارف ماه گذشته را نشان بده").parameters.category, None);
    }

    #[test]
    fn dari_filters() {
        assert_eq!(
            c("مصارف تیل را نشان بده").parameters.category.as_deref(),
            Some("fuel")
        );
        assert_eq!(
            c("مصارف معاشات را نشان بده").parameters.category.as_deref(),
            Some("salary")
        );
        assert_eq!(
            c("مصرفهایی که به احمد پرداخت شده را نشان بده")
                .parameters
                .paid_to
                .as_deref(),
            Some("احمد")
        );
        assert_eq!(
            c("مصارف انجامشده توسط من را نشان بده")
                .parameters
                .paid_by
                .as_deref(),
            Some("me")
        );
    }

    #[test]
    fn greetings_are_not_financial() {
        assert_eq!(c("hey").intent, UserIntent::GeneralChat);
        assert_eq!(c("hello").intent, UserIntent::GeneralChat);
        assert_eq!(c("سلام").intent, UserIntent::GeneralChat);
        assert_eq!(c("سلام علیکم").intent, UserIntent::GeneralChat);
    }

    #[test]
    fn inventory_list_is_recognized() {
        assert_eq!(c("Show inventory").intent, UserIntent::InventoryList);
        assert_eq!(c("Show stock levels").intent, UserIntent::InventoryList);
        assert_eq!(c("انبار را نشان بده").intent, UserIntent::InventoryList);
        assert_eq!(
            c("موجودی کالا را نشان بده").intent,
            UserIntent::InventoryList
        );
        assert_eq!(c("Show low stock items").intent, UserIntent::InventoryList);
        assert!(c("Show low stock items").parameters.low_stock);
        assert!(c("موجودی کم را نشان بده").parameters.low_stock);
    }

    #[test]
    fn inventory_list_search_characterization() {
        // A7: lock current list/search behavior with tests instead of switching
        // to substring matching (which would swallow add/sale requests).
        for text in [
            "لیست انبار",
            "موجودی",
            "show inventory",
            "items",
            "list inventory",
            "لیست موجودی",
        ] {
            assert_eq!(
                c(text).intent,
                UserIntent::InventoryList,
                "expected list for: {text}"
            );
        }

        // "show low stock" is a list with the low_stock flag set.
        let low = c("show low stock");
        assert_eq!(low.intent, UserIntent::InventoryList);
        assert!(low.parameters.low_stock, "low_stock flag expected");

        // "what do you have in stock" is currently a specific inventory query
        // (a read path) — characterized as-is so a change is caught.
        assert_eq!(
            c("what do you have in stock").intent,
            UserIntent::InventoryQuery
        );

        // Search keeps the term and never degrades into list.
        let en = c("search inventory for oil");
        assert_eq!(en.intent, UserIntent::InventorySearch);
        assert_eq!(en.parameters.item_name.as_deref(), Some("oil"));
        let fa = c("جستجو در گدام روغن");
        assert_eq!(fa.intent, UserIntent::InventorySearch);
        assert_eq!(fa.parameters.item_name.as_deref(), Some("روغن"));

        // Mutation phrases must never be misread as list/search.
        assert_eq!(
            c("add 5 liters of oil to inventory").intent,
            UserIntent::InventoryAdd
        );
        assert_ne!(
            c("sell 2 units of Engine Oil").intent,
            UserIntent::InventoryList
        );
    }

    #[test]
    fn inventory_list_variants_and_specific_item_query() {
        for text in [
            "what we have in stock",
            "what's in stock",
            "list available items",
            "show all items",
            "show all inventory",
            "show stock on hand",
            "items in stock",
        ] {
            assert_eq!(
                c(text).intent,
                UserIntent::InventoryList,
                "expected list for: {text}"
            );
        }

        let specific = c("show Engine Oil stock");
        assert_eq!(specific.intent, UserIntent::InventoryQuery);
        assert_eq!(specific.parameters.item_name.as_deref(), Some("Engine Oil"));
    }

    #[test]
    fn inventory_sales_report_is_recognized() {
        let sold = c("show total items sold");
        assert_eq!(sold.intent, UserIntent::InventorySalesReport);
        assert_eq!(sold.parameters.report_metric.as_deref(), Some("quantity"));

        assert_eq!(
            c("how many items have we sold?").intent,
            UserIntent::InventorySalesReport
        );

        let monthly = c("show sales this month");
        assert_eq!(monthly.intent, UserIntent::InventorySalesReport);
        assert_eq!(monthly.parameters.date_range, DateRangeSpec::ThisMonth);

        let revenue = c("total sales revenue");
        assert_eq!(revenue.intent, UserIntent::InventorySalesReport);
        assert_eq!(revenue.parameters.report_metric.as_deref(), Some("revenue"));
    }

    #[test]
    fn inventory_reports_are_recognized_in_dari() {
        assert_eq!(
            c("چه چیزی در انبار داریم").intent,
            UserIntent::InventoryList
        );
        assert_eq!(
            c("موجودی انبار را نشان بده").intent,
            UserIntent::InventoryList
        );

        let sold = classify(
            "مجموع اجناس فروخته شده را نشان بده",
            None,
            Language::Dari,
        );
        assert_eq!(sold.intent, UserIntent::InventorySalesReport);

        let issued = classify("چقدر سمنت اخراج کردیم؟", None, Language::Dari);
        assert_eq!(issued.intent, UserIntent::InventoryMovementReport);
        assert_eq!(issued.parameters.item_name.as_deref(), Some("سمنت"));
    }

    #[test]
    fn inventory_price_update_is_recognized() {
        let classified = c("set cost 5000 sale 6000 for Engine Oil 25L");
        assert_eq!(classified.intent, UserIntent::InventoryPriceUpdate);
        assert_eq!(
            classified.parameters.item_name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(classified.parameters.unit_cost, Some(Decimal::from(5000)));
        assert_eq!(
            classified.parameters.selling_price,
            Some(Decimal::from(6000))
        );

        let dari = classify(
            "قیمت خرید ۵۰۰۰ فروش ۶۰۰۰ برای روغن موتور ۲۵ لیتری را تنظیم کن",
            None,
            Language::Dari,
        );
        assert_eq!(dari.intent, UserIntent::InventoryPriceUpdate);
        assert_eq!(dari.parameters.unit_cost, Some(Decimal::from(5000)));
        assert_eq!(dari.parameters.selling_price, Some(Decimal::from(6000)));
    }

    #[test]
    fn inventory_movement_report_is_recognized() {
        let classified = c("how much Engine Oil did we issue?");
        assert_eq!(classified.intent, UserIntent::InventoryMovementReport);
        assert_eq!(
            classified.parameters.item_name.as_deref(),
            Some("Engine Oil")
        );
        assert_eq!(
            classified.parameters.transaction_type.as_deref(),
            Some("issue")
        );
    }

    #[test]
    fn inventory_movement_report_weekly_and_all() {
        // The reported regression: temporal "week" must be a date filter, not
        // an item name, and must not default the range to "All".
        let weekly = c("give me the total items movement in a week");
        assert_eq!(weekly.intent, UserIntent::InventoryMovementReport);
        assert_eq!(weekly.parameters.date_range, DateRangeSpec::ThisWeek);
        assert!(
            weekly.parameters.item_name.is_none(),
            "temporal word must not become an item: {:?}",
            weekly.parameters.item_name
        );
        assert!(
            weekly.parameters.transaction_type.is_none(),
            "no explicit type means every movement kind"
        );
        assert_eq!(weekly.parameters.report_metric.as_deref(), Some("quantity"));

        let this_week = c("show inventory movements this week");
        assert_eq!(this_week.intent, UserIntent::InventoryMovementReport);
        assert_eq!(this_week.parameters.date_range, DateRangeSpec::ThisWeek);

        let last_week = c("show stock movement last week");
        assert_eq!(last_week.intent, UserIntent::InventoryMovementReport);
        assert_eq!(last_week.parameters.date_range, DateRangeSpec::LastWeek);

        let month = c("show all movements this month");
        assert_eq!(month.intent, UserIntent::InventoryMovementReport);
        assert_eq!(month.parameters.date_range, DateRangeSpec::ThisMonth);

        let year = c("show received and issued quantities this year");
        assert_eq!(year.intent, UserIntent::InventoryMovementReport);
        assert_eq!(year.parameters.date_range, DateRangeSpec::ThisYear);
        assert!(year.parameters.transaction_type.is_none());

        let count = c("how many inventory transactions happened this week?");
        assert_eq!(count.intent, UserIntent::InventoryMovementReport);
        assert_eq!(count.parameters.date_range, DateRangeSpec::ThisWeek);
        assert_eq!(count.parameters.report_metric.as_deref(), Some("count"));

        let item = c("show movement history for Engine Oil 25L");
        assert_eq!(item.intent, UserIntent::InventoryMovementReport);
        assert_eq!(
            item.parameters.item_name.as_deref(),
            Some("Engine Oil 25L")
        );

        // A plain finance "transactions" question is not hijacked.
        assert_ne!(
            c("show transactions").intent,
            UserIntent::InventoryMovementReport
        );
    }

    #[test]
    fn inventory_lifecycle_positional_references() {
        let archive = c("archive item number 2");
        assert_eq!(archive.intent, UserIntent::InventoryArchive);
        assert_eq!(archive.parameters.position, Some(2));
        assert!(archive.parameters.item_name.is_none());

        let delete = c("delete item number 4");
        assert_eq!(delete.intent, UserIntent::InventoryDelete);
        assert_eq!(delete.parameters.position, Some(4));

        let restore = c("restore item 3");
        assert_eq!(restore.intent, UserIntent::InventoryRestore);
        assert_eq!(restore.parameters.position, Some(3));

        let numeric_ordinal = c("archive the 2nd item");
        assert_eq!(numeric_ordinal.intent, UserIntent::InventoryArchive);
        assert_eq!(numeric_ordinal.parameters.position, Some(2));

        let word_ordinal = c("archive the second item");
        assert_eq!(word_ordinal.intent, UserIntent::InventoryArchive);
        assert_eq!(word_ordinal.parameters.position, Some(2));

        let bare = c("delete number 4");
        assert_eq!(bare.intent, UserIntent::InventoryDelete);
        assert_eq!(bare.parameters.position, Some(4));

        let named = c("archive item Cement");
        assert_eq!(named.intent, UserIntent::InventoryArchive);
        assert!(named.parameters.position.is_none());
        assert_eq!(named.parameters.item_name.as_deref(), Some("Cement"));

        // A ledger deletion is not an inventory lifecycle request.
        assert_ne!(
            c("delete the fuel expense").intent,
            UserIntent::InventoryDelete
        );
    }

    #[test]
    fn lifecycle_rule_survives_generic_ai_classification() {
        // When AI NLI is available it may answer "general.chat". The
        // deterministic lifecycle rule must still win, and the position must
        // survive the merge.
        let ai = UnderstandResponse {
            intent: "general.chat".to_string(),
            language: Some(Language::English),
            confidence: 0.35,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({}),
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let classified = classify("archive item number 2", Some(&ai), Language::English);
        assert_eq!(classified.intent, UserIntent::InventoryArchive);
        assert_eq!(classified.parameters.position, Some(2));
    }

    #[test]
    fn ai_lifecycle_intent_and_position_are_honoured() {
        // When the deterministic rules do not recognise the phrasing, the AI's
        // lifecycle intent and 1-based position must be used.
        let ai = UnderstandResponse {
            intent: "inventory.delete".to_string(),
            language: Some(Language::English),
            confidence: 0.9,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({ "position": 5 }),
            requires_confirmation: true,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let classified = classify("purge listing 5", Some(&ai), Language::English);
        assert_eq!(classified.intent, UserIntent::InventoryDelete);
        assert_eq!(classified.parameters.position, Some(5));

        // A recognised lifecycle rule must not be downgraded to expense.delete
        // by the model.
        let expense_ai = UnderstandResponse {
            intent: "expense.delete".to_string(),
            language: Some(Language::English),
            confidence: 0.9,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({}),
            requires_confirmation: true,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let protected = classify("delete item number 4", Some(&expense_ai), Language::English);
        assert_eq!(protected.intent, UserIntent::InventoryDelete);
        assert_eq!(protected.parameters.position, Some(4));
    }

    #[test]
    fn inventory_purchase_is_not_downgraded_to_expense() {
        assert_eq!(
            choose_intent(UserIntent::InventoryAdd, UserIntent::ExpenseCreate),
            UserIntent::InventoryAdd
        );
        assert_eq!(
            choose_intent(UserIntent::InventoryReceive, UserIntent::IncomeCreate),
            UserIntent::InventoryReceive
        );
    }

    #[test]
    fn conversational_fragments_are_stripped_from_item_names() {
        assert_eq!(
            item_name_from_text("روغن انجن خریداری کردم هر"),
            Some("روغن انجن".to_string())
        );
        assert_eq!(
            item_name_from_text("فلتر تیل خریدیم هر دانه"),
            Some("فلتر تیل".to_string())
        );
    }

    #[test]
    fn inventory_add_is_recognized() {
        let classified = c("Add 40 bags of cement to inventory");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.item_name.as_deref(), Some("cement"));
        assert_eq!(classified.parameters.unit.as_deref(), Some("bag"));
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(40)));

        let classified = c("ثبت ۴۰ بوری سمنت را به انبار اضافه کن");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.unit.as_deref(), Some("bag"));
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(40)));
        assert_eq!(classified.parameters.item_name.as_deref(), Some("سمنت"));

        // Missing quantity does not become an add.
        let classified = c("Add cement to inventory");
        assert_ne!(classified.intent, UserIntent::InventoryAdd);
    }

    #[test]
    fn inventory_adjust_is_recognized() {
        let classified = c("10 bags of cement used from stock");
        assert_eq!(classified.intent, UserIntent::InventoryAdjust);
        assert_eq!(classified.parameters.item_name.as_deref(), Some("cement"));
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(10)));

        let classified = c("۱۰ بوری سمنت مصرف شد");
        assert_eq!(classified.intent, UserIntent::InventoryAdjust);
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(10)));

        // A decrease must still be classified as adjust (not add).
        let classified = c("Take 5 kilos of flour out of inventory");
        assert_eq!(classified.intent, UserIntent::InventoryAdjust);
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(5)));
    }

    #[test]
    fn inventory_set_quantity_is_recognized() {
        // Explicit "set ... to N" phrasings become the absolute SET intent.
        let classified = c("Set stock of cement to 50");
        assert_eq!(classified.intent, UserIntent::InventorySetQuantity);
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(50)));

        let classified = c("set quantity of floor to 15 bags");
        assert_eq!(classified.intent, UserIntent::InventorySetQuantity);
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(15)));

        let classified = c("موجودی سمنت را ۵۰ کن");
        assert_eq!(classified.intent, UserIntent::InventorySetQuantity);
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(50)));

        // Delta phrasings must NOT become SET.
        assert_ne!(
            c("add 50 bags of cement").intent,
            UserIntent::InventorySetQuantity
        );
        assert_ne!(
            c("10 bags of cement used").intent,
            UserIntent::InventorySetQuantity
        );
    }

    #[test]
    fn fallback_classify_parity_for_set_and_direction() {
        // The fallback (rule-only) classifier must agree with the full
        // classifier so behaviour does not depend on the AI provider.
        let fb = classify("Set stock of cement to 50", None, Language::English);
        assert_eq!(fb.intent, UserIntent::InventorySetQuantity);
        assert_eq!(fb.parameters.quantity, Some(Decimal::from(50)));

        let fb = classify("adjust 50 bags down", None, Language::English);
        assert_eq!(fb.intent, UserIntent::InventoryAdjust);
        assert_eq!(classify("adjust 50 bags up", None, Language::English).intent, UserIntent::InventoryAdjust);
    }

    #[test]
    fn inventory_is_not_misclassified_as_expense() {
        assert_eq!(
            c("Cement used from inventory").intent,
            UserIntent::InventoryAdjust
        );
        // A bare "stock on hand" asks for the whole list, not an item search.
        assert_eq!(c("Show stock on hand").intent, UserIntent::InventoryList);
    }

    #[test]
    fn inventory_multi_item_parsing() {
        let classified = c("Record these items: Engine Oil 25L 10 units, Engine Oil 5L 15 units.");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.items.len(), 2);
        assert_eq!(
            classified.parameters.items[0].name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(
            classified.parameters.items[0].quantity,
            Some(Decimal::from(10))
        );
        assert_eq!(
            classified.parameters.items[0].unit.as_deref(),
            Some("piece")
        );
        assert_eq!(
            classified.parameters.items[1].name.as_deref(),
            Some("Engine Oil 5L")
        );
        assert_eq!(
            classified.parameters.items[1].quantity,
            Some(Decimal::from(15))
        );
    }

    #[test]
    fn inventory_unit_keyword_recognized() {
        let classified = c("Add 10 unit of Engine Oil 25L to inventory.");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(10)));
        assert_eq!(classified.parameters.unit.as_deref(), Some("piece"));
        assert_eq!(
            classified.parameters.item_name.as_deref(),
            Some("Engine Oil 25L")
        );
    }

    #[test]
    fn inventory_test1_two_items_clean_names() {
        // Real Test 1 from the conversation (multi-line, bulleted).
        let text = "Save:\n- Engine Oil 25L — 50 units\n- Engine Oil 5L — 15 units";
        let classified = c(text);
        assert_eq!(
            classified.intent,
            UserIntent::InventoryAdd,
            "intent: {:?}",
            classified.intent
        );
        assert_eq!(classified.parameters.items.len(), 2);
        assert_eq!(
            classified.parameters.items[0].name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(
            classified.parameters.items[0].quantity,
            Some(Decimal::from(50))
        );
        assert_eq!(
            classified.parameters.items[0].unit.as_deref(),
            Some("piece")
        );
        assert_eq!(
            classified.parameters.items[1].name.as_deref(),
            Some("Engine Oil 5L")
        );
        assert_eq!(
            classified.parameters.items[1].quantity,
            Some(Decimal::from(15))
        );
    }

    #[test]
    fn inventory_test2_unit_costs() {
        let classified = c("Engine Oil 25L — 10 units — cost $70 each");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.items.len(), 1);
        assert_eq!(
            classified.parameters.items[0].name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(
            classified.parameters.items[0].quantity,
            Some(Decimal::from(10))
        );
        assert_eq!(
            classified.parameters.items[0].unit_cost,
            Some(Decimal::from(70))
        );
        assert_eq!(
            classified.parameters.items[0].currency.as_deref(),
            Some("USD")
        );

        let classified = c("Engine Oil 5L — 15 units — cost $16 each");
        assert_eq!(
            classified.parameters.items[0].name.as_deref(),
            Some("Engine Oil 5L")
        );
        assert_eq!(
            classified.parameters.items[0].quantity,
            Some(Decimal::from(15))
        );
        assert_eq!(
            classified.parameters.items[0].unit_cost,
            Some(Decimal::from(16))
        );
    }

    #[test]
    fn inventory_test3_cost_and_selling_price() {
        let classified = c("Engine Oil 25L — 50 units — cost $80 each — selling price $98 each");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        let spec = &classified.parameters.items[0];
        assert_eq!(spec.name.as_deref(), Some("Engine Oil 25L"));
        assert_eq!(spec.quantity, Some(Decimal::from(50)));
        assert_eq!(spec.unit_cost, Some(Decimal::from(80)));
        assert_eq!(spec.selling_price, Some(Decimal::from(98)));
        assert_eq!(spec.currency.as_deref(), Some("USD"));

        let classified = c("Engine Oil 5L — 5 units — cost $17 each — selling price $20 each");
        let spec = &classified.parameters.items[0];
        assert_eq!(spec.name.as_deref(), Some("Engine Oil 5L"));
        assert_eq!(spec.quantity, Some(Decimal::from(5)));
        assert_eq!(spec.unit_cost, Some(Decimal::from(17)));
        assert_eq!(spec.selling_price, Some(Decimal::from(20)));
    }

    #[test]
    fn inventory_multi_line_with_costs() {
        let text = "Record:\nEngine Oil 25L — 10 units — cost $70 each\nEngine Oil 5L — 15 units — cost $16 each";
        let classified = c(text);
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.items.len(), 2);
        assert_eq!(
            classified.parameters.items[0].name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(
            classified.parameters.items[0].unit_cost,
            Some(Decimal::from(70))
        );
        assert_eq!(
            classified.parameters.items[1].name.as_deref(),
            Some("Engine Oil 5L")
        );
        assert_eq!(
            classified.parameters.items[1].unit_cost,
            Some(Decimal::from(16))
        );
    }

    #[test]
    fn inventory_natural_sentence_cost_and_price() {
        let classified =
            c("Add 50 containers of Engine Oil 25L. Each costs $80 and sells for $98.");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(
            classified.parameters.items.len(),
            1,
            "one product, price clauses merged"
        );
        let spec = &classified.parameters.items[0];
        assert_eq!(spec.name.as_deref(), Some("Engine Oil 25L"));
        assert_eq!(spec.quantity, Some(Decimal::from(50)));
        assert_eq!(spec.unit.as_deref(), Some("container"));
        assert_eq!(spec.unit_cost, Some(Decimal::from(80)));
        assert_eq!(spec.selling_price, Some(Decimal::from(98)));
        assert_eq!(spec.currency.as_deref(), Some("USD"));
    }

    #[test]
    fn inventory_natural_sentence_record() {
        let classified =
            c("Record 5 containers of Engine Oil 5L, cost $17 each, selling price $20.");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.items.len(), 1);
        let spec = &classified.parameters.items[0];
        assert_eq!(spec.name.as_deref(), Some("Engine Oil 5L"));
        assert_eq!(spec.quantity, Some(Decimal::from(5)));
        assert_eq!(spec.unit_cost, Some(Decimal::from(17)));
        assert_eq!(spec.selling_price, Some(Decimal::from(20)));
    }

    #[test]
    fn inventory_name_never_contains_price_phrases() {
        for text in [
            "Engine Oil 25L — 10 units — cost $70 each",
            "Engine Oil 25L — 50 units — cost $80 each — selling price $98 each",
            "Add 50 containers of Engine Oil 25L. Each costs $80 and sells for $98.",
        ] {
            let classified = c(text);
            let name = classified.parameters.items[0].name.as_deref().unwrap_or("");
            assert!(
                !name.to_lowercase().contains("cost"),
                "name has cost: {name}"
            );
            assert!(
                !name.to_lowercase().contains("price"),
                "name has price: {name}"
            );
            assert!(!name.contains('$'), "name has $: {name}");
            assert!(!name.contains("each"), "name has each: {name}");
        }
    }

    #[test]
    fn inventory_quantity_not_confused_with_size() {
        // "25L" / "5L" are product sizes, not quantities; the qty is 10 and 15.
        let classified = c(
            "Engine Oil 25L — 10 units — cost $70 each\nEngine Oil 5L — 15 units — cost $16 each",
        );
        assert_eq!(classified.parameters.items.len(), 2);
        assert_eq!(
            classified.parameters.items[0].name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(
            classified.parameters.items[0].quantity,
            Some(Decimal::from(10))
        );
        assert_eq!(
            classified.parameters.items[1].name.as_deref(),
            Some("Engine Oil 5L")
        );
        assert_eq!(
            classified.parameters.items[1].quantity,
            Some(Decimal::from(15))
        );
    }

    #[test]
    fn inventory_price_phrase_variants() {
        // each costs $70
        let s = &c("Engine Oil 25L — 10 units — each costs $70")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(70)));
        // cost 70 USD each
        let s = &c("Engine Oil 25L — 10 units — cost 70 USD each")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(70)));
        assert_eq!(s.currency.as_deref(), Some("USD"));
        // per unit cost 80 dollars
        let s = &c("Engine Oil 25L — 10 units — per unit cost 80 dollars")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(80)));
        assert_eq!(s.currency.as_deref(), Some("USD"));
        // sale price 98$
        let s = &c("Engine Oil 25L — 10 units — cost $80 — sale price 98$")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(80)));
        assert_eq!(s.selling_price, Some(Decimal::from(98)));
        // sells for $98
        let s = &c("Engine Oil 25L — 10 units — cost $80 — sells for $98")
            .parameters
            .items[0];
        assert_eq!(s.selling_price, Some(Decimal::from(98)));
        // cost $80 and sale $98
        let s = &c("Engine Oil 25L — 10 units — cost $80 and sale $98")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(80)));
        assert_eq!(s.selling_price, Some(Decimal::from(98)));
    }

    #[test]
    fn live_english_inventory_sentence_keeps_name_and_both_prices() {
        let classified = c("add 50 containers of Engine Oil 25L to inventory each costs 80 dollar and sales for 98 dollar");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        let item = &classified.parameters.items[0];
        assert_eq!(item.name.as_deref(), Some("Engine Oil 25L"));
        assert_eq!(item.quantity, Some(Decimal::from(50)));
        assert_eq!(item.unit.as_deref(), Some("container"));
        assert_eq!(item.unit_cost, Some(Decimal::from(80)));
        assert_eq!(item.selling_price, Some(Decimal::from(98)));
        assert_eq!(item.currency.as_deref(), Some("USD"));
    }

    #[test]
    fn live_dari_inventory_sentence_keeps_name_and_total_purchase_cost() {
        let classified = c("۵۰ لیتر تیل انجن با قیمت مجموعی ۱۵۰۰۰ افغانی به گدام اضافه کن");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        let item = &classified.parameters.items[0];
        assert_eq!(item.name.as_deref(), Some("تیل انجن"));
        assert_eq!(item.quantity, Some(Decimal::from(50)));
        assert_eq!(item.unit.as_deref(), Some("liter"));
        // A lot total is NOT divided into an invented per-unit price.
        assert_eq!(item.unit_cost, None);
        assert_eq!(item.total_cost, Some(Decimal::from(15000)));
        assert_eq!(item.currency.as_deref(), Some("AFN"));
    }

    #[test]
    fn dari_compound_prices_do_not_invent_unit_cost() {
        // quantity 120 liter, two prices: total 5000 and selling 6000 AFN.
        // The quantity 120 must not become unit_cost; the amount must not be
        // divided; no per-unit price is invented.
        let classified = c("قیمت خرید ۱۲۰ لیتر تیل دیزل مبلغ ۵۰۰۰ و قیمت فروش ۶۰۰۰ افغانی");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.items.len(), 1);
        let item = &classified.parameters.items[0];
        assert_eq!(item.name.as_deref(), Some("تیل دیزل"));
        assert_eq!(item.quantity, Some(Decimal::from(120)));
        assert_eq!(item.unit.as_deref(), Some("liter"));
        // Quantity 120 must not become unit_cost, and the lot total must not
        // be divided into an invented per-unit price.
        assert_eq!(item.unit_cost, None);
        assert_eq!(item.total_cost, Some(Decimal::from(5000)));
        assert_eq!(item.selling_price, Some(Decimal::from(6000)));
        assert_eq!(item.currency.as_deref(), Some("AFN"));
    }

    #[test]
    fn inventory_price_roles_never_invent_or_divide() {
        // Each row: (text, expected quantity, expected unit_cost,
        //            expected total_cost, expected selling_price).
        // The parser must never treat a quantity as a price, never divide a
        // lot total into an invented per-unit cost, and never read "total
        // cost N" as a unit cost.
        let cases: &[(&str, i64, Option<i64>, Option<i64>, Option<i64>)] = &[
            (
                // Dari: explicit lot total, 50 liters, no per-unit price.
                "۵۰ لیتر تیل انجن با قیمت مجموعی ۱۵۰۰۰ افغانی به گدام اضافه کن",
                50,
                None,
                Some(15000),
                None,
            ),
            (
                // Dari: buy total + sell price, quantity 120 liters.
                "قیمت خرید ۱۲۰ لیتر تیل دیزل مبلغ ۵۰۰۰ و قیمت فروش ۶۰۰۰ افغانی",
                120,
                None,
                Some(5000),
                Some(6000),
            ),
            (
                // English: lot total, never divided by 120.
                "add 120 liters of diesel total 5000 afghanis",
                120,
                None,
                Some(5000),
                None,
            ),
            (
                // English: trailing "each" is a per-unit price.
                "record 30 bags of cement at 320 afghani each",
                30,
                Some(320),
                None,
                None,
            ),
            (
                // Persian numerals, lot total.
                "۱۲۰ لیتر تیل دیزل مجموعی ۵۰۰۰ افغانی ثبت کن",
                120,
                None,
                Some(5000),
                None,
            ),
            (
                // English "total cost N" must not become a unit cost.
                "add 40 bags of sand total cost 12000 AFN",
                40,
                None,
                Some(12000),
                None,
            ),
            (
                // Dari explicit per-unit marker sets unit_cost, not total.
                "۱۰ عدد بوتل روغن هر عدد ۲۵۰ افغانی",
                10,
                Some(250),
                None,
                None,
            ),
        ];
        for (text, qty, unit_cost, total_cost, selling) in cases {
            let cl = c(text);
            let item = cl
                .parameters
                .items
                .first()
                .unwrap_or_else(|| panic!("no item parsed for: {text}"));
            let d = |v: Option<i64>| v.map(Decimal::from);
            assert_eq!(
                item.quantity,
                Some(Decimal::from(*qty)),
                "quantity mismatch for: {text}"
            );
            assert_eq!(item.unit_cost, d(*unit_cost), "unit_cost mismatch for: {text}");
            assert_eq!(
                item.total_cost,
                d(*total_cost),
                "total_cost mismatch for: {text}"
            );
            assert_eq!(
                item.selling_price,
                d(*selling),
                "selling_price mismatch for: {text}"
            );
            // A lot total must never be silently converted into a per-unit
            // price just because a quantity is present.
            if total_cost.is_some() && unit_cost.is_none() {
                assert!(
                    item.unit_cost.is_none(),
                    "lot total was divided into a unit cost for: {text}"
                );
            }
            // The name must never absorb price/quantity artifacts.
            let name = item.name.as_deref().unwrap_or("");
            for bad in ["مبلغ", "قیمت", "total", "cost", "price", "each"] {
                assert!(
                    !name.to_lowercase().contains(bad),
                    "name {name:?} absorbed {bad:?} for: {text}"
                );
            }
        }
    }

    #[test]
    fn dari_unit_price_each_sets_unit_cost() {
        // Explicit per-unit marker ("هر لیتر") must set unit_cost, not total.
        let classified = c("۲۵ لیتر روغن انجن خریداری کردم، هر لیتر ۳۵۰ افغانی، ثبت در گدام");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        let item = &classified.parameters.items[0];
        assert_eq!(item.name.as_deref(), Some("روغن انجن"));
        assert_eq!(item.quantity, Some(Decimal::from(25)));
        assert_eq!(item.unit.as_deref(), Some("liter"));
        assert_eq!(item.unit_cost, Some(Decimal::from(350)));
        assert_eq!(item.selling_price, None);
        assert_eq!(item.total_cost, None);
        assert_eq!(item.currency.as_deref(), Some("AFN"));
    }

    #[test]
    fn memory_recall_question_extracts_query() {
        let classified = c("مسئول گدام کی است و وظیفه‌اش چیست؟");
        assert_eq!(classified.intent, UserIntent::MemorySearch);
        assert_eq!(
            classified.parameters.query_text.as_deref(),
            Some("مسئول گدام کی است و وظیفه‌اش چیست؟")
        );
    }

    #[test]
    fn dari_help_how_questions_route_to_inventory_help() {
        for text in [
            "چطور میتوانم به انبار قلم اضافه کنم؟",
            "چگونه جنس جدید در گدام ثبت کنم؟",
            "چطور روغن به ماشین بدهم؟",
            "موجودی گدام را چگونه ببینم؟",
            "راهنمای انبار",
            "راهنمای گدام",
            "how do i add items to inventory",
            "help inventory",
        ] {
            let classified = c(text);
            assert_eq!(
                classified.intent,
                UserIntent::InventoryHelp,
                "text should be inventory help: {text}"
            );
        }
    }

    #[test]
    fn help_examples_are_parser_executable() {
        // Every executable example printed by the inventory help must actually
        // classify to the intent it demonstrates. If help copy changes, this
        // test (and the parser) must change with it.
        let cases: &[(&str, UserIntent, Option<&str>, Option<i64>)] = &[
            (
                "add 50 containers of Engine Oil 25L, cost $80 each, selling price $98",
                UserIntent::InventoryAdd,
                Some("Engine Oil 25L"),
                Some(50),
            ),
            (
                "receive 10 containers of Engine Oil 25L",
                UserIntent::InventoryReceive,
                Some("Engine Oil 25L"),
                Some(10),
            ),
            (
                "issue 2 containers of Engine Oil 25L to Mahmood Excavator 5",
                UserIntent::InventoryIssue,
                Some("Engine Oil 25L"),
                Some(2),
            ),
            (
                "adjust 5 containers of Engine Oil 25L up",
                UserIntent::InventoryAdjust,
                Some("Engine Oil 25L"),
                Some(5),
            ),
            (
                "5 containers of Engine Oil 25L used",
                UserIntent::InventoryAdjust,
                Some("Engine Oil 25L"),
                Some(5),
            ),
            (
                "sell 2 containers of Engine Oil 25L to Mahmood Excavator 5",
                UserIntent::InventorySale,
                Some("Engine Oil 25L"),
                Some(2),
            ),
            ("show inventory", UserIntent::InventoryList, None, None),
            ("show stock", UserIntent::InventoryList, None, None),
            ("low stock items", UserIntent::InventoryList, None, None),
            (
                "search inventory for Engine Oil",
                UserIntent::InventorySearch,
                Some("Engine Oil"),
                None,
            ),
            ("inventory valuation", UserIntent::InventoryValuation, None, None),
            (
                "۵۰ کانتینر روغن موتور، قیمت هر کدام ۸۰ دالر، قیمت فروش ۹۸ دالر را ثبت کن",
                UserIntent::InventoryAdd,
                Some("روغن موتور"),
                Some(50),
            ),
            (
                "۱۰ کانتینر روغن موتور را دریافت کن",
                UserIntent::InventoryReceive,
                Some("روغن موتور"),
                Some(10),
            ),
            (
                "۲ کانتینر روغن موتور را به ماشین بده",
                UserIntent::InventoryIssue,
                Some("روغن موتور"),
                Some(2),
            ),
            (
                "۵ کانتینر روغن موتور را تنظیم کن",
                UserIntent::InventoryAdjust,
                Some("روغن موتور"),
                Some(5),
            ),
            (
                "۵ کانتینر روغن موتور مصرف شد",
                UserIntent::InventoryAdjust,
                Some("روغن موتور"),
                Some(5),
            ),
            (
                "۲ کانتینر روغن موتور را به محمود بفروش",
                UserIntent::InventorySale,
                Some("روغن موتور"),
                Some(2),
            ),
            ("موجودی را نشان بده", UserIntent::InventoryList, None, None),
            ("موجودی کم را نشان بده", UserIntent::InventoryList, None, None),
            (
                "جستجو در گدام روغن موتور",
                UserIntent::InventorySearch,
                Some("روغن موتور"),
                None,
            ),
            ("ارزش انبار", UserIntent::InventoryValuation, None, None),
        ];
        for (text, expected, name, qty) in cases {
            let c = c(text);
            assert_eq!(c.intent, *expected, "intent for: {text}");
            assert_eq!(c.parameters.item_name.as_deref(), *name, "name for: {text}");
            assert_eq!(
                c.parameters.quantity,
                qty.map(Decimal::from),
                "quantity for: {text}"
            );
        }

        // Destinations stay out of the item name.
        let issue = c("issue 2 containers of Engine Oil 25L to Mahmood Excavator 5");
        assert_eq!(
            issue.parameters.reference.as_deref(),
            Some("Mahmood Excavator 5")
        );
        let dari_issue = c("۲ کانتینر روغن موتور را به ماشین بده");
        assert_eq!(dari_issue.parameters.reference.as_deref(), Some("ماشین"));
        let sale = c("sell 2 containers of Engine Oil 25L to Mahmood Excavator 5");
        assert_eq!(
            sale.parameters.customer.as_deref(),
            Some("Mahmood Excavator 5")
        );
        let dari_sale = c("۲ کانتینر روغن موتور را به محمود بفروش");
        assert_eq!(dari_sale.parameters.customer.as_deref(), Some("محمود"));

        // A stock add that also carries a selling price is not a sale.
        let add = c("۵۰ کانتینر روغن موتور، قیمت هر کدام ۸۰ دالر، قیمت فروش ۹۸ دالر را ثبت کن");
        assert_eq!(add.parameters.unit_cost, Some(Decimal::from(80)));
        assert_eq!(add.parameters.selling_price, Some(Decimal::from(98)));

        // "low stock" is actually requested.
        assert!(c("low stock items").parameters.low_stock);
        assert!(c("موجودی کم را نشان بده").parameters.low_stock);
    }

    #[test]
    fn movement_dates_never_become_part_of_names_or_destinations() {
        let receive = c("receive 10 containers of Engine Oil 25L yesterday");
        assert_eq!(receive.intent, UserIntent::InventoryReceive);
        assert_eq!(
            receive.parameters.item_name.as_deref(),
            Some("Engine Oil 25L"),
            "the date must not join the item name"
        );

        let issue = c("issue 2 containers of Engine Oil 25L to Site B yesterday");
        assert_eq!(issue.intent, UserIntent::InventoryIssue);
        assert_eq!(
            issue.parameters.item_name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(
            issue.parameters.reference.as_deref(),
            Some("Site B"),
            "the date must not join the destination"
        );

        let adjust = c("5 bags of Cement used day before yesterday");
        assert_eq!(adjust.intent, UserIntent::InventoryAdjust);
        assert_eq!(adjust.parameters.item_name.as_deref(), Some("Cement"));
        assert_eq!(
            adjust.parameters.date_range,
            DateRangeSpec::Absolute {
                from: crate::dates::today_in_kabul() - chrono::Duration::days(2),
                to: crate::dates::today_in_kabul() - chrono::Duration::days(2),
            }
        );

        let explicit = c("add 5 bags of Cement on 2026-11-30");
        assert_eq!(explicit.intent, UserIntent::InventoryAdd);
        assert_eq!(explicit.parameters.item_name.as_deref(), Some("Cement"));
        assert_eq!(
            explicit.parameters.date_range,
            DateRangeSpec::Absolute {
                from: chrono::NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
                to: chrono::NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
            }
        );

        let sale = c("sell 1 bag of Cement to Ahmed on 2026-11-30");
        assert_eq!(sale.intent, UserIntent::InventorySale);
        assert_eq!(sale.parameters.item_name.as_deref(), Some("Cement"));
        assert_eq!(
            sale.parameters.customer.as_deref(),
            Some("Ahmed"),
            "the date and its preposition must not join the customer"
        );
    }

    #[test]
    fn generic_help_stays_generic() {
        for text in ["help", "/help", "help expense", "راهنما"] {
            let classified = c(text);
            assert_eq!(classified.intent, UserIntent::Help, "text: {text}");
        }
    }

    #[test]
    fn dari_add_extracts_name_cost_and_currency() {
        let classified = c("۲۵ لیتر روغن انجن، هر لیتر ۳۵۰ افغانی، ثبت در گدام");
        assert_eq!(classified.intent, UserIntent::InventoryAdd);
        assert_eq!(classified.parameters.item_name.as_deref(), Some("روغن انجن"));
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(25)));
        assert_eq!(classified.parameters.unit.as_deref(), Some("liter"));
        assert_eq!(classified.parameters.unit_cost, Some(Decimal::from(350)));
        assert_eq!(
            classified.parameters.inventory_currency.as_deref(),
            Some("AFN")
        );
    }

    #[test]
    fn receive_is_deterministic() {
        let classified = c("receive 10 containers of Engine Oil 25L");
        assert_eq!(classified.intent, UserIntent::InventoryReceive);
        assert_eq!(
            classified.parameters.item_name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(10)));
        assert_eq!(classified.parameters.unit.as_deref(), Some("container"));
    }

    #[test]
    fn issue_keeps_destination() {
        let classified =
            c("issue 2 containers of Engine Oil 25L to Mahmood Excavator 5");
        assert_eq!(classified.intent, UserIntent::InventoryIssue);
        assert_eq!(
            classified.parameters.item_name.as_deref(),
            Some("Engine Oil 25L")
        );
        assert_eq!(classified.parameters.quantity, Some(Decimal::from(2)));
        assert_eq!(
            classified.parameters.reference.as_deref(),
            Some("Mahmood Excavator 5")
        );

        let dari = c("۲ کانتینر روغن موتور را به ماشین بده");
        assert_eq!(dari.intent, UserIntent::InventoryIssue);
        assert_eq!(dari.parameters.item_name.as_deref(), Some("روغن موتور"));
        assert_eq!(dari.parameters.reference.as_deref(), Some("ماشین"));
    }

    #[test]
    fn search_and_valuation_are_deterministic() {
        let search = c("search inventory for Engine Oil");
        assert_eq!(search.intent, UserIntent::InventorySearch);
        assert_eq!(search.parameters.query_text.as_deref(), Some("Engine Oil"));

        for text in ["inventory valuation", "ارزش انبار", "ارزیابی گدام"] {
            let classified = c(text);
            assert_eq!(
                classified.intent,
                UserIntent::InventoryValuation,
                "text: {text}"
            );
        }
    }

    #[test]
    fn relative_and_explicit_dates_are_classified() {
        let yesterday = parse_date_from_text("add 25 liters of Engine Oil yesterday")
            .expect("yesterday date");
        assert_eq!(yesterday, DateRangeSpec::Yesterday);

        let explicit = parse_date_from_text("add 25 liters of Engine Oil on 2026-11-30")
            .expect("explicit date");
        assert_eq!(
            explicit,
            DateRangeSpec::Absolute {
                from: chrono::NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
                to: chrono::NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(),
            }
        );
    }

    #[test]
    fn inventory_currency_afn_detected() {
        let s = &c("Engine Oil 25L — 10 units — cost 1200 AFN each")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(1200)));
        assert_eq!(s.currency.as_deref(), Some("AFN"));
        let s = &c("Engine Oil 25L — 10 units — cost 1200 افغانی each")
            .parameters
            .items[0];
        assert_eq!(s.currency.as_deref(), Some("AFN"));
    }

    #[test]
    fn inventory_currency_absent_is_none() {
        let s = &c("Engine Oil 25L — 10 units — cost 70 each")
            .parameters
            .items[0];
        assert_eq!(s.unit_cost, Some(Decimal::from(70)));
        assert_eq!(
            s.currency, None,
            "absent currency must fall back at handler level"
        );
    }

    #[test]
    fn inventory_usd_not_defaulted_to_afn() {
        let s = &c("Engine Oil 25L — 50 units — cost $80 each — selling price $98 each")
            .parameters
            .items[0];
        assert_eq!(s.currency.as_deref(), Some("USD"));
    }

    #[test]
    fn save_record_add_inventory_not_memory() {
        // Task A: these must all route to InventoryAdd, never MemorySave.
        for text in [
            "Save these items: Engine Oil 25L 50 units, Engine Oil 5L 15 units",
            "Record these items: Engine Oil 5L 10 units",
            "Add 10 units of Engine Oil 25L",
            "Save 50 containers of Engine Oil 25L",
            "Store 20 pieces of Engine Oil 5L",
        ] {
            let classified = c(text);
            assert_eq!(classified.intent, UserIntent::InventoryAdd, "text: {text}");
        }
    }

    #[test]
    fn normal_memory_save_still_works() {
        let classified = c("Remember this: call the bank tomorrow");
        assert_ne!(classified.intent, UserIntent::InventoryAdd);
    }

    #[test]
    fn gallon_preserved_as_unit() {
        let s = &c("Add 3 gallons of Engine Oil 25L").parameters.items[0];
        assert_eq!(s.unit.as_deref(), Some("gallon"));
        assert_eq!(s.quantity, Some(Decimal::from(3)));
    }

    #[test]
    fn unicode_case_insensitive_units() {
        let s = &c("ADD 10 UNITS OF ENGINE OIL 25L").parameters.items[0];
        assert_eq!(s.quantity, Some(Decimal::from(10)));
        assert_eq!(s.unit.as_deref(), Some("piece"));
    }

    #[test]
    fn clear_expense_query_beats_vague_ai() {
        let ai = UnderstandResponse {
            intent: "general.chat".to_string(),
            language: None,
            confidence: 0.9,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({}),
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let c = classify("What are today's expenses?", Some(&ai), Language::English);
        assert_eq!(c.intent, UserIntent::ExpenseList);
        assert_eq!(c.source, IntentSource::Rules);
    }

    #[test]
    fn legacy_ai_entity_shapes_are_honoured() {
        let ai = UnderstandResponse {
            intent: "business.query".to_string(),
            language: None,
            confidence: 0.95,
            entities: serde_json::json!({"query_type": "expenses_total", "time_period": "last month"}),
            parameters: serde_json::json!({"query_type": "expenses_total", "time_period": "last month"}),
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let c = classify("Show last month's expenses", Some(&ai), Language::English);
        assert_eq!(c.intent, UserIntent::ExpenseSummary);
        assert_eq!(c.parameters.date_range, DateRangeSpec::LastMonth);
    }

    #[test]
    fn explicit_today_beats_ai_absolute_date() {
        // The model often guesses the UTC day as an absolute range. The user's
        // own word "today" must win so the draft lands on the Kabul business
        // day (this was the live 03:34 Kabul / 23:04 UTC bug).
        let ai = UnderstandResponse {
            intent: "expense.create".to_string(),
            language: None,
            confidence: 0.95,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({
                "date_range": {"type": "absolute", "from": "2026-12-01", "to": "2026-12-01"},
                "amount": 100,
                "currency": "AFN"
            }),
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let c = classify("fuel for the truck today", Some(&ai), Language::English);
        assert_eq!(c.parameters.date_range, DateRangeSpec::Today);

        let c = classify("fuel for the truck yesterday", Some(&ai), Language::English);
        assert_eq!(c.parameters.date_range, DateRangeSpec::Yesterday);
    }

    #[test]
    fn ai_absolute_date_survives_when_text_has_no_date() {
        let ai = UnderstandResponse {
            intent: "expense.create".to_string(),
            language: None,
            confidence: 0.95,
            entities: serde_json::json!({}),
            parameters: serde_json::json!({
                "date_range": {"type": "absolute", "from": "2026-12-01", "to": "2026-12-01"},
                "amount": 100,
                "currency": "AFN"
            }),
            requires_confirmation: false,
            uncertain_fields: vec![],
            clarification_needed: false,
            clarification_question: None,
        };
        let c = classify("fuel for the truck", Some(&ai), Language::English);
        assert_eq!(
            c.parameters.date_range,
            DateRangeSpec::Absolute {
                from: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
                to: chrono::NaiveDate::from_ymd_opt(2026, 12, 1).unwrap(),
            }
        );
    }

    #[test]
    fn create_requires_an_amount() {
        assert_eq!(
            c("I paid 5000 AFN for fuel today").intent,
            UserIntent::ExpenseCreate
        );
        assert_eq!(
            c("How much did we spend today?").intent,
            UserIntent::ExpenseSummary
        );
    }

    #[test]
    fn item_name_drops_receive_instruction_words() {
        // English receive instruction words must not leak into item names.
        assert_eq!(
            item_name_from_text("receive 10 containers of Engine Oil 25L"),
            Some("Engine Oil 25L".to_string())
        );
        assert_eq!(
            item_name_from_text("received 5 bags of Cement"),
            Some("Cement".to_string())
        );
        assert_eq!(
            item_name_from_text("stock in 20 units of Diesel"),
            Some("Diesel".to_string())
        );
    }

    #[test]
    fn item_name_drops_issue_instruction_words() {
        // English issue instruction words must not leak into item names.
        assert_eq!(
            item_name_from_text("issue 2 containers of Engine Oil 25L"),
            Some("Engine Oil 25L".to_string())
        );
        assert_eq!(
            item_name_from_text("issued 5 bags of Cement from stock"),
            Some("Cement".to_string())
        );
    }

    #[test]
    fn strip_price_phrases_removes_cost_trailing() {
        assert_eq!(
            strip_price_phrases("Engine Oil 25L each one costs $"),
            "Engine Oil 25L"
        );
        assert_eq!(
            strip_price_phrases("Engine Oil 25L cost $70 each"),
            "Engine Oil 25L"
        );
        assert_eq!(
            strip_price_phrases("Diesel 5L selling price $20"),
            "Diesel 5L"
        );
        // Plain name with no price phrase is unchanged.
        assert_eq!(strip_price_phrases("Engine Oil 25L"), "Engine Oil 25L");
    }
}

/// Split a stock-out sentence into the item part and its destination.
///
/// `"۲ کانتینر روغن به ماشین بده"` → (`"۲ کانتینر روغن"`, `Some("ماشین")`).
/// The marker itself and a trailing action verb are removed from the
/// destination so it can be stored as a reference.
fn split_recipient(text: &str) -> (String, Option<String>) {
    let lower = text.to_lowercase();
    let markers = [" to ", " برای ", " به "];
    let mut best: Option<(usize, usize)> = None;
    for m in markers {
        if let Some(p) = lower.find(m) {
            match best {
                None => best = Some((p, m.len())),
                Some((bp, _)) if p < bp => best = Some((p, m.len())),
                _ => {}
            }
        }
    }
    let Some((p, marker_len)) = best else {
        return (text.to_string(), None);
    };
    let head = strip_date_phrases(text[..p].trim());
    let mut destination = strip_date_phrases(text[p + marker_len..].trim());
    for suffix in [
        " بدهید", " بدهم", " بده", " اخراج کن", " اکرای کن", " اختراج کن", " تحویل بده", " کنید",
        " بفروشید", " بفروش", " بفروشد", " کن",
    ] {
        if destination.ends_with(suffix) {
            destination.truncate(destination.len() - suffix.len());
            destination = destination.trim().to_string();
        }
    }
    if destination.is_empty() {
        (head, None)
    } else {
        (head, Some(destination))
    }
}

/// Remove date expressions from a name/destination so that "yesterday" or an
/// explicit date never becomes part of an item name or a stock destination.
fn strip_date_phrases(text: &str) -> String {
    let mut out = text.to_string();
    for phrase in [
        "day before yesterday",
        "پری روز",
        "پریروز",
        "yesterday",
        "today",
        "tomorrow",
        "دیروز",
        "امروز",
        "فردا",
    ] {
        out = replace_case_insensitive(&out, phrase, " ");
    }
    let kept: Vec<&str> = out
        .split_whitespace()
        .filter(|tok| !is_numeric_date_token(tok))
        .collect();
    let mut out = kept.join(" ");
    // A date is often introduced by a preposition ("to Ahmed on 2026-11-30").
    // Once the date is gone the dangling preposition must not join the name or
    // destination.
    loop {
        let lower = out.to_lowercase();
        let mut trimmed = false;
        for suffix in [" on", " at", " in", " در", " از"] {
            if lower.ends_with(suffix) {
                out.truncate(out.len() - suffix.len());
                out = out.trim_end().to_string();
                trimmed = true;
                break;
            }
        }
        if !trimmed {
            break;
        }
    }
    out
}

/// True for tokens like "2026-11-30", "2026/11/30" or "1405/9/10".
fn is_numeric_date_token(token: &str) -> bool {
    let trimmed = token.trim_matches(|c: char| {
        c == ',' || c == '،' || c == '.' || c == '?' || c == '!' || c == '؛' || c == ':' || c == ')'
    });
    let separators = trimmed.chars().filter(|c| *c == '-' || *c == '/').count();
    separators >= 2
        && trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || c == '-' || c == '/')
}







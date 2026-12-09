//! Data models for financial records.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use yakassist_core::{Currency, RecordId};

/// A financial account (cash, bank, wallet, receivable, payable, etc.).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FinancialAccount {
    pub id: RecordId,
    pub name: String,
    pub name_dari: Option<String>,
    pub account_type: String,
    pub currency: Currency,
    pub is_active: bool,
}

/// A financial transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transaction {
    pub id: RecordId,
    pub reference: String,
    pub user_id: String,
    pub financial_account_id: Option<RecordId>,
    pub contact_id: Option<RecordId>,
    pub project_id: Option<RecordId>,
    pub transaction_type: String,
    pub amount: Decimal,
    pub currency: Currency,
    pub description: Option<String>,
    pub description_dari: Option<String>,
    pub original_message_id: Option<RecordId>,
    pub original_text: Option<String>,
    pub status: String,
    pub transaction_date: chrono::NaiveDate,
    pub shamsi_date_text: Option<String>,
    pub confirmation_required: bool,
    pub confirmed_at: Option<DateTime<Utc>>,
    pub posted_at: Option<DateTime<Utc>>,
    pub reversal_of_id: Option<RecordId>,
}

/// A line within a transaction (double-entry capable).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransactionLine {
    pub id: RecordId,
    pub transaction_id: RecordId,
    pub line_number: i32,
    pub account_id: RecordId,
    pub debit: Decimal,
    pub credit: Decimal,
    pub currency: Currency,
    pub description: Option<String>,
}

/// A ledger entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LedgerEntry {
    pub id: RecordId,
    pub transaction_id: RecordId,
    pub account_id: RecordId,
    pub debit: Decimal,
    pub credit: Decimal,
    pub balance_after: Decimal,
    pub occurred_at: DateTime<Utc>,
}

/// An exchange rate record.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExchangeRate {
    pub id: RecordId,
    pub from_currency: Currency,
    pub to_currency: Currency,
    pub rate: Decimal,
    pub source: Option<String>,
    pub rate_date: chrono::NaiveDate,
    pub direction: String,
}

/// Input for creating a transaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateTransaction {
    pub user_id: String,
    pub financial_account_id: Option<RecordId>,
    pub contact_id: Option<RecordId>,
    pub project_id: Option<RecordId>,
    pub transaction_type: String,
    pub amount: Decimal,
    pub currency: Currency,
    pub description: Option<String>,
    pub description_dari: Option<String>,
    pub original_message_id: Option<RecordId>,
    pub original_text: Option<String>,
    pub transaction_date: chrono::NaiveDate,
    pub shamsi_date_text: Option<String>,
}

/// Transaction statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TransactionStatus {
    Draft,
    PendingConfirmation,
    Confirmed,
    Posted,
    Reversed,
}

impl Default for TransactionStatus {
    fn default() -> Self {
        TransactionStatus::Draft
    }
}

/// Result type: expense total grouped by currency.
#[derive(Debug, Clone)]
pub struct ExpenseTotal {
    pub currency: Currency,
    pub total: rust_decimal::Decimal,
    pub count: i32,
}

/// Result type: expense by description (category proxy) for a date range.
#[derive(Debug, Clone)]
pub struct CategoryExpense {
    pub category: String,
    pub currency: Currency,
    pub total: rust_decimal::Decimal,
    pub count: i32,
}

/// Result type: current stock level for an inventory item.
#[derive(Debug, Clone)]
pub struct InventoryStock {
    pub name: String,
    pub current_stock: rust_decimal::Decimal,
    pub unit: String,
    pub unit_cost: Option<rust_decimal::Decimal>,
    pub currency: Currency,
    pub min_stock_level: rust_decimal::Decimal,
}

/// Filters for an expense list/summary query.
///
/// `from` is inclusive and `to` is exclusive, so a day/month/year boundary can
/// never count the same transaction twice.
#[derive(Debug, Clone)]
pub struct ExpenseFilter {
    pub from: Option<chrono::NaiveDate>,
    pub to: Option<chrono::NaiveDate>,
    pub category: Option<String>,
    pub paid_to: Option<String>,
    pub paid_by: Option<String>,
    pub project: Option<String>,
    pub limit: i64,
    pub offset: i64,
}

impl Default for ExpenseFilter {
    fn default() -> Self {
        Self {
            from: None,
            to: None,
            category: None,
            paid_to: None,
            paid_by: None,
            project: None,
            limit: 20,
            offset: 0,
        }
    }
}

/// One expense row returned to a caller (the bot formats these, it never
/// invents amounts).
#[derive(Debug, Clone)]
pub struct ExpenseRecord {
    pub id: RecordId,
    pub reference: String,
    pub transaction_date: chrono::NaiveDate,
    pub amount: rust_decimal::Decimal,
    pub currency: Currency,
    pub description: Option<String>,
    pub contact_name: Option<String>,
    pub project_name: Option<String>,
    pub status: String,
}

/// Aggregated expense totals for a filter.
#[derive(Debug, Clone, Default)]
pub struct ExpenseSummary {
    /// Totals grouped by currency (multi-currency totals are never summed).
    pub by_currency: Vec<ExpenseTotal>,
    /// Totals grouped by description/category.
    pub by_category: Vec<CategoryExpense>,
    /// Total number of matching transactions.
    pub count: i64,
}

/// Filters for an inventory list query.
#[derive(Debug, Clone)]
pub struct InventoryFilter {
    /// Case-insensitive substring match against name / name_dari / category.
    pub search: Option<String>,
    pub category: Option<String>,
    /// Only show items at or below minimum stock.
    pub low_stock_only: bool,
    pub limit: i64,
    pub offset: i64,
}

impl Default for InventoryFilter {
    fn default() -> Self {
        Self {
            search: None,
            category: None,
            low_stock_only: false,
            limit: 20,
            offset: 0,
        }
    }
}

/// One inventory item row returned to a caller (amounts come from the DB,
/// never invented by the AI).
#[derive(Debug, Clone)]
pub struct InventoryItem {
    pub id: RecordId,
    pub name: String,
    pub name_dari: Option<String>,
    pub category: Option<String>,
    pub unit: String,
    pub current_stock: rust_decimal::Decimal,
    pub min_stock_level: rust_decimal::Decimal,
    pub unit_cost: Option<rust_decimal::Decimal>,
    pub selling_price: Option<rust_decimal::Decimal>,
    pub currency: Currency,
    pub status: String,
}

/// Input for creating a new inventory item via Telegram.
#[derive(Debug, Clone)]
pub struct CreateInventoryItem {
    pub user_id: String,
    pub name: String,
    pub name_dari: Option<String>,
    pub category: Option<String>,
    pub unit: String,
    pub initial_stock: rust_decimal::Decimal,
    pub min_stock_level: rust_decimal::Decimal,
    pub unit_cost: Option<rust_decimal::Decimal>,
    pub selling_price: Option<rust_decimal::Decimal>,
    pub currency: Currency,
    /// Total lot cost stated by the user without a per-unit marker. Kept
    /// separate from `unit_cost` so a lot total is never divided into an
    /// invented per-unit price.
    pub total_cost: Option<rust_decimal::Decimal>,
}

/// The kind of stock transaction recorded in `inventory_movements`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StockTransactionType {
    /// Stock registered when an item is first created.
    Opening,
    /// Stock bought in (increases quantity, updates unit cost).
    Purchase,
    /// Stock issued/consumed internally (decreases quantity).
    Issue,
    /// Stock sold to a customer (decreases quantity).
    Sale,
    /// A manual correction (either direction).
    Adjustment,
    /// Returned stock (usually increases quantity).
    Return,
}

impl StockTransactionType {
    pub fn as_str(&self) -> &'static str {
        match self {
            StockTransactionType::Opening => "opening",
            StockTransactionType::Purchase => "purchase",
            StockTransactionType::Issue => "issue",
            StockTransactionType::Sale => "sale",
            StockTransactionType::Adjustment => "adjustment",
            StockTransactionType::Return => "return",
        }
    }

    /// Returns true when this transaction type adds stock.
    pub fn is_inflow(&self) -> bool {
        matches!(
            self,
            StockTransactionType::Opening
                | StockTransactionType::Purchase
                | StockTransactionType::Return
        )
    }
}

/// A signed stock transaction to record against an inventory item.
/// `quantity` is signed: positive adds stock, negative removes it.
#[derive(Debug, Clone)]
pub struct StockTransaction {
    pub user_id: String,
    pub item_id: RecordId,
    pub transaction_type: StockTransactionType,
    /// Signed quantity: positive inflow, negative outflow.
    pub quantity: rust_decimal::Decimal,
    pub unit_cost: Option<rust_decimal::Decimal>,
    pub currency: Option<Currency>,
    pub reference: Option<String>,
    pub notes: Option<String>,
    /// When the movement actually happened (business date). Kept separate from
    /// `created_at`, which records when the row was written. `None` means
    /// "now".
    pub occurred_at: Option<chrono::DateTime<Utc>>,
    /// When false (the default policy), an outflow that would take stock below
    /// zero is rejected instead of being clamped.
    pub allow_negative: bool,
}

/// One auditable stock movement row.
#[derive(Debug, Clone)]
pub struct InventoryMovementRecord {
    pub id: RecordId,
    pub inventory_item_id: RecordId,
    pub movement_type: String,
    pub transaction_type: String,
    pub quantity: rust_decimal::Decimal,
    pub unit_cost: Option<rust_decimal::Decimal>,
    pub total_cost: Option<rust_decimal::Decimal>,
    pub currency: Currency,
    pub transaction_date: chrono::DateTime<Utc>,
    pub reference: Option<String>,
    pub notes: Option<String>,
    pub created_by_user: Option<String>,
    /// When the row was actually written (audit trail), as opposed to
    /// `transaction_date`, which is the business date of the movement.
    pub created_at: chrono::DateTime<Utc>,
}

/// One line in a sales report, grouped by item and currency.
#[derive(Debug, Clone)]
pub struct SalesReportItem {
    pub name: String,
    pub unit: String,
    pub quantity: rust_decimal::Decimal,
    pub revenue: rust_decimal::Decimal,
    pub currency: Currency,
}

/// Aggregated sales totals. Revenue is grouped by currency so USD and AFN are
/// never summed together. Quantity is per item (units differ, so there is no
/// meaningful single grand total across mixed units).
#[derive(Debug, Clone, Default)]
pub struct InventorySalesReport {
    pub item_count: i64,
    pub by_item: Vec<SalesReportItem>,
    pub revenue_by_currency: Vec<ExpenseTotal>,
}

/// Aggregated movement quantity for a report (issue/sale/purchase).
#[derive(Debug, Clone)]
pub struct MovementTotal {
    pub name: String,
    pub unit: String,
    pub movement_type: String,
    pub quantity: rust_decimal::Decimal,
    pub currency: Currency,
}

/// One aggregated stock-movement line for the movement *report*: per item,
/// unit and movement type, with the transaction count kept separate from the
/// quantity moved so "how many movements" is never confused with "how much".
#[derive(Debug, Clone)]
pub struct MovementAggregate {
    pub name: String,
    pub unit: String,
    pub movement_type: String,
    pub quantity: rust_decimal::Decimal,
    pub transaction_count: i64,
    pub currency: Currency,
}

/// Aggregated inventory totals for a filter. Value is grouped by currency so
/// multi-currency stock values are never summed together.
#[derive(Debug, Clone, Default)]
pub struct InventorySummary {
    pub item_count: i64,
    pub low_stock_count: i64,
    /// Total stock value per currency.
    pub value_by_currency: Vec<ExpenseTotal>,
}

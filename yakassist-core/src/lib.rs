//! Shared core types, errors, and utilities for Yakhshi Assistant.
//! All business modules depend on this crate.

#![warn(missing_docs)]

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// A unique identifier for any record in the system.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RecordId(pub Uuid);

impl RecordId {
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn from_uuid(uuid: Uuid) -> Self {
        Self(uuid)
    }

    pub fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl Default for RecordId {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Display for RecordId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The supported response languages. Dari is primary; English is secondary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Language {
    /// Afghan Dari (Persian-Arabic script)
    Dari,
    /// English
    English,
}

impl Default for Language {
    fn default() -> Self {
        Language::Dari
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Language::Dari => write!(f, "fa-AF"),
            Language::English => write!(f, "en"),
        }
    }
}

impl Language {
    /// Canonical BCP-47 code used in the database and AI payloads.
    pub fn code(self) -> &'static str {
        match self {
            Language::Dari => "fa-AF",
            Language::English => "en",
        }
    }

    /// Parse a BCP-47-ish language code. Unlike `FromStr`, unknown codes return
    /// `None` instead of silently defaulting to Dari.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "fa-af" | "fa" | "dari" | "prs" => Some(Language::Dari),
            "en" | "en-us" | "en-gb" | "english" => Some(Language::English),
            _ => None,
        }
    }
}

impl std::str::FromStr for Language {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "fa-AF" | "dari" | "Dari" => Ok(Language::Dari),
            "en" | "english" | "English" => Ok(Language::English),
            _ => Ok(Language::Dari),
        }
    }
}

/// A monetary amount with exact decimal precision.
/// Money is always stored as Decimal to avoid floating-point errors.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "MoneyDef", into = "MoneyDef")]
pub struct Money {
    /// The exact decimal amount.
    pub amount: Decimal,
    /// The currency code (e.g. "AFN", "USD").
    pub currency: Currency,
}

impl Money {
    pub fn new(amount: Decimal, currency: Currency) -> Self {
        Self { amount, currency }
    }

    pub fn zero(currency: Currency) -> Self {
        Self {
            amount: Decimal::ZERO,
            currency,
        }
    }

    /// Check if this money is zero.
    pub fn is_zero(&self) -> bool {
        self.amount.is_zero()
    }
}

/// Supported currencies. AFN is the default.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Currency {
    AFN,
    USD,
    EUR,
    GBP,
    TRY,
    Other(String),
}

impl Default for Currency {
    fn default() -> Self {
        Currency::AFN
    }
}

impl std::str::FromStr for Currency {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "AFN" => Ok(Currency::AFN),
            "USD" => Ok(Currency::USD),
            "EUR" => Ok(Currency::EUR),
            "GBP" => Ok(Currency::GBP),
            "TRY" => Ok(Currency::TRY),
            other => Ok(Currency::Other(other.to_string())),
        }
    }
}

impl fmt::Display for Currency {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Currency::AFN => write!(f, "AFN"),
            Currency::USD => write!(f, "USD"),
            Currency::EUR => write!(f, "EUR"),
            Currency::GBP => write!(f, "GBP"),
            Currency::TRY => write!(f, "TRY"),
            Currency::Other(s) => write!(f, "{}", s),
        }
    }
}

// Helper for serde: serialize Money as { amount: string, currency: "AFN" }
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct MoneyDef {
    amount: String,
    currency: Currency,
}

impl From<MoneyDef> for Money {
    fn from(def: MoneyDef) -> Self {
        let amount = def.amount.parse::<Decimal>().unwrap_or(Decimal::ZERO);
        Self {
            amount,
            currency: def.currency,
        }
    }
}

impl From<Money> for MoneyDef {
    fn from(m: Money) -> Self {
        Self {
            amount: m.amount.to_string(),
            currency: m.currency,
        }
    }
}

/// Standard system error type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppError {
    pub code: ErrorCode,
    pub message: String,
    pub message_dari: Option<String>,
    pub source: Option<String>,
}

impl AppError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            message_dari: None,
            source: None,
        }
    }

    pub fn with_dari(mut self, dari: impl Into<String>) -> Self {
        self.message_dari = Some(dari.into());
        self
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for AppError {}

impl From<sqlx::Error> for AppError {
    fn from(err: sqlx::Error) -> Self {
        match err {
            sqlx::Error::RowNotFound => {
                AppError::new(ErrorCode::NotFound, "Database record not found")
            }
            other => AppError::new(ErrorCode::Internal, format!("Database error: {other}")),
        }
    }
}

/// Categorized error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    /// Authentication or authorization failure.
    Unauthorized,
    /// Permission denied for this role.
    PermissionDenied,
    /// The requested resource was not found.
    NotFound,
    /// Validation failed.
    ValidationError,
    /// A duplicate / idempotency conflict.
    Conflict,
    /// A financial operation requires confirmation.
    ConfirmationRequired,
    /// Cross-currency operation without an exchange rate.
    CurrencyMismatch,
    /// The AI could not confidently extract required fields.
    AiUncertain,
    /// Internal system error.
    Internal,
    /// Rate limiting.
    RateLimited,
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ErrorCode::Unauthorized => write!(f, "UNAUTHORIZED"),
            ErrorCode::PermissionDenied => write!(f, "PERMISSION_DENIED"),
            ErrorCode::NotFound => write!(f, "NOT_FOUND"),
            ErrorCode::ValidationError => write!(f, "VALIDATION_ERROR"),
            ErrorCode::Conflict => write!(f, "CONFLICT"),
            ErrorCode::ConfirmationRequired => write!(f, "CONFIRMATION_REQUIRED"),
            ErrorCode::CurrencyMismatch => write!(f, "CURRENCY_MISMATCH"),
            ErrorCode::AiUncertain => write!(f, "AI_UNCERTAIN"),
            ErrorCode::Internal => write!(f, "INTERNAL"),
            ErrorCode::RateLimited => write!(f, "RATE_LIMITED"),
        }
    }
}

/// Result type used throughout the application.
pub type AppResult<T> = Result<T, AppError>;

/// A standardized audit action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AuditAction {
    Create,
    Update,
    Delete,
    Post,
    Reverse,
    Approve,
    Reject,
}

impl fmt::Display for AuditAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AuditAction::Create => write!(f, "CREATE"),
            AuditAction::Update => write!(f, "UPDATE"),
            AuditAction::Delete => write!(f, "DELETE"),
            AuditAction::Post => write!(f, "POST"),
            AuditAction::Reverse => write!(f, "REVERSE"),
            AuditAction::Approve => write!(f, "APPROVE"),
            AuditAction::Reject => write!(f, "REJECT"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn money_zero() {
        let m = Money::zero(Currency::AFN);
        assert!(m.is_zero());
        assert_eq!(m.currency, Currency::AFN);
    }

    #[test]
    fn language_default_is_dari() {
        assert_eq!(Language::default(), Language::Dari);
    }

    #[test]
    fn record_id_display() {
        let id = RecordId::new();
        let s = format!("{}", id);
        assert_eq!(s.len(), 36); // UUID string length
    }
}

/// Communication channel for an agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// Telegram channel.
    Telegram,
    /// Web channel.
    Web,
    /// CLI channel.
    Cli,
}

impl Default for Channel {
    fn default() -> Self {
        Channel::Telegram
    }
}

impl fmt::Display for Channel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Channel::Telegram => write!(f, "telegram"),
            Channel::Web => write!(f, "web"),
            Channel::Cli => write!(f, "cli"),
        }
    }
}

impl std::str::FromStr for Channel {
    type Err = ();
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "telegram" => Ok(Channel::Telegram),
            "web" => Ok(Channel::Web),
            "cli" => Ok(Channel::Cli),
            _ => Ok(Channel::Telegram),
        }
    }
}

/// Lifecycle status of an agent session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionStatus {
    /// Active session.
    Active,
    /// Idle session.
    Idle,
    /// Closed session.
    Closed,
}

impl Default for SessionStatus {
    fn default() -> Self {
        SessionStatus::Active
    }
}

impl fmt::Display for SessionStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SessionStatus::Active => write!(f, "active"),
            SessionStatus::Idle => write!(f, "idle"),
            SessionStatus::Closed => write!(f, "closed"),
        }
    }
}

/// Command domain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Domain {
    /// Expense domain.
    Expense,
    /// General domain.
    General,
    /// Inventory domain.
    Inventory,
    /// Memory domain.
    Memory,
    /// Wallet domain.
    Wallet,
    /// Administrative domain (role assignment, exchange rates, account creation).
    Admin,
}

impl fmt::Display for Domain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Domain::Expense => write!(f, "expense"),
            Domain::General => write!(f, "general"),
            Domain::Inventory => write!(f, "inventory"),
            Domain::Memory => write!(f, "memory"),
            Domain::Wallet => write!(f, "wallet"),
            Domain::Admin => write!(f, "admin"),
        }
    }
}

/// Command action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Action {
    /// Adjust stock by a signed delta (+quantity or -quantity).
    Adjust,
    /// Set stock to an absolute quantity (target stock level, not a delta).
    SetQuantity,
    /// Archive an inventory item (soft delete; preserves history).
    ArchiveItem,
    /// Assign role.
    AssignRole,
    /// Balance.
    Balance,
    /// Chat.
    Chat,
    /// Create.
    Create,
    /// Create account.
    CreateAccount,
    /// Create item.
    CreateItem,
    /// Physically delete an inventory item when it has no history or stock.
    DeleteItem,
    /// Help.
    Help,
    /// Info.
    Info,
    /// Issue.
    Issue,
    /// List.
    List,
    /// List expenses.
    ListExpenses,
    /// List income transactions.
    ListIncome,
    /// Summarize income transactions.
    SummarizeIncome,
    /// Movements.
    Movements,
    /// Purchase.
    Purchase,
    /// Record exchange rate.
    RecordExchangeRate,
    /// Restore an archived inventory item to active.
    RestoreItem,
    /// Return.
    Return,
    /// Reverse a transaction.
    Reverse,
    /// Sale.
    Sale,
    /// Sales report (quantity/revenue/by item); read-only.
    SalesReport,
    /// Search.
    Search,
    /// Search expenses.
    SearchExpenses,
    /// Search memory.
    SearchMemory,
    /// Stock in.
    StockIn,
    /// Store.
    Store,
    /// Transfer.
    Transfer,
    /// Update an existing item's cost and/or selling price.
    UpdatePrices,
    /// Valuation.
    Valuation,
}

/// Execution mode of a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ExecutionMode {
    /// Direct Rust execution.
    DirectRust,
    /// AI interpreter.
    AiInterpreter,
    /// AI fallback to direct.
    AiFallbackDirect,
}

impl fmt::Display for ExecutionMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecutionMode::DirectRust => write!(f, "direct_rust"),
            ExecutionMode::AiInterpreter => write!(f, "ai_interpreter"),
            ExecutionMode::AiFallbackDirect => write!(f, "ai_fallback_direct"),
        }
    }
}

pub mod authz;

pub use authz::{Actor, Permission, Role, require, resolve_actor, resolve_role};

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self)
    }
}

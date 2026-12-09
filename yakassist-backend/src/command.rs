//! Structured command architecture.
//!
//! Every AI- or Direct-mode request normalizes into a `NormalizedCommand`
//! which then passes through the shared `CommandEngine`. No database logic
//! lives here beyond the engine's calls into domain services.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, Domain, ErrorCode, ExecutionMode, RecordId};

/// A normalized, validated-ish command produced by either parser.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NormalizedCommand {
    pub request_id: RecordId,
    pub session_id: RecordId,
    pub domain: Domain,
    pub action: Action,
    pub payload: Value,
    pub confidence: Option<f32>,
    pub clarification_required: bool,
    pub clarification_question: Option<String>,
    pub execution_mode: ExecutionMode,
}

/// Re-export Action from core for convenience.
pub use yakassist_core::Action;

/// Lifecycle state wrapper (string-friendly).
pub type CommandStateStr = String;

/// Result returned by the command engine.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StructuredResult {
    pub status: String, // success | failure | clarification | confirmation | rejected
    pub operation: String,
    pub message: Option<String>,
    pub data: Value,
    pub transaction_id: Option<String>,
    pub execution_mode: ExecutionMode,
    pub requires_confirmation: bool,
    pub confirmation_prompt: Option<String>,
    pub clarification_question: Option<String>,
}

impl StructuredResult {
    pub fn success(operation: impl Into<String>, data: Value) -> Self {
        Self {
            status: "success".to_string(),
            operation: operation.into(),
            message: None,
            data,
            transaction_id: None,
            execution_mode: ExecutionMode::DirectRust,
            requires_confirmation: false,
            confirmation_prompt: None,
            clarification_question: None,
        }
    }

    pub fn failure(operation: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            status: "failure".to_string(),
            operation: operation.into(),
            message: Some(message.into()),
            data: Value::Null,
            transaction_id: None,
            execution_mode: ExecutionMode::DirectRust,
            requires_confirmation: false,
            confirmation_prompt: None,
            clarification_question: None,
        }
    }

    pub fn clarification(question: impl Into<String>) -> Self {
        Self {
            status: "clarification".to_string(),
            operation: "clarification".to_string(),
            message: None,
            data: Value::Null,
            transaction_id: None,
            execution_mode: ExecutionMode::DirectRust,
            requires_confirmation: false,
            confirmation_prompt: None,
            clarification_question: Some(question.into()),
        }
    }

    pub fn confirmation(prompt: impl Into<String>) -> Self {
        Self {
            status: "confirmation".to_string(),
            operation: "confirmation".to_string(),
            message: None,
            data: Value::Null,
            transaction_id: None,
            execution_mode: ExecutionMode::DirectRust,
            requires_confirmation: true,
            confirmation_prompt: Some(prompt.into()),
            clarification_question: None,
        }
    }
}

/// A single entry in the command catalog.
#[derive(Debug, Clone)]
pub struct CommandSpec {
    pub name: &'static str,
    pub domain: Domain,
    pub action: Action,
    pub required: &'static [&'static str],
    pub optional: &'static [&'static str],
    pub read_only: bool,
    pub mutates: bool,
    pub requires_confirmation_default: bool,
    pub idempotent: bool,
}

/// The explicit command catalog. Adapted to existing implementation.
pub fn catalog() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: "INVENTORY_LIST",
            domain: Domain::Inventory,
            action: Action::List,
            required: &[],
            optional: &["search", "category", "low_stock", "limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INVENTORY_SEARCH",
            domain: Domain::Inventory,
            action: Action::Search,
            required: &["search"],
            optional: &["limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INVENTORY_CREATE_ITEM",
            domain: Domain::Inventory,
            action: Action::CreateItem,
            required: &["item_name", "quantity", "unit"],
            optional: &["unit_cost", "selling_price", "currency", "min_stock"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_STOCK_IN",
            domain: Domain::Inventory,
            action: Action::StockIn,
            required: &["item_name", "quantity"],
            optional: &["unit", "unit_cost", "currency"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_STOCK_ADJUST",
            domain: Domain::Inventory,
            action: Action::Adjust,
            required: &["item_name", "quantity"],
            optional: &["unit", "notes"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_SET_QUANTITY",
            domain: Domain::Inventory,
            action: Action::SetQuantity,
            required: &["item_name", "quantity"],
            optional: &["unit", "notes"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_PURCHASE",
            domain: Domain::Inventory,
            action: Action::Purchase,
            required: &["item_name", "quantity", "unit_cost"],
            optional: &["unit", "currency", "reference"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_SALE",
            domain: Domain::Inventory,
            action: Action::Sale,
            required: &["item_name", "quantity"],
            optional: &["unit", "unit_price", "customer", "currency"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_ISSUE",
            domain: Domain::Inventory,
            action: Action::Issue,
            required: &["item_name", "quantity"],
            optional: &["unit", "reference", "notes"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_RETURN",
            domain: Domain::Inventory,
            action: Action::Return,
            required: &["item_name", "quantity"],
            optional: &["unit", "reference", "notes"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_MOVEMENTS",
            domain: Domain::Inventory,
            action: Action::Movements,
            required: &[],
            optional: &["item_name", "transaction_type", "date_range", "limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INVENTORY_VALUATION",
            domain: Domain::Inventory,
            action: Action::Valuation,
            required: &[],
            optional: &["search", "category"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INVENTORY_SALES_REPORT",
            domain: Domain::Inventory,
            action: Action::SalesReport,
            required: &[],
            optional: &["search", "date_range", "report_metric", "limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INVENTORY_UPDATE_PRICES",
            domain: Domain::Inventory,
            action: Action::UpdatePrices,
            required: &["item_name"],
            optional: &["unit_cost", "selling_price", "currency"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_INFO",
            domain: Domain::Inventory,
            action: Action::Info,
            required: &["item_name"],
            optional: &[],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INVENTORY_ARCHIVE_ITEM",
            domain: Domain::Inventory,
            action: Action::ArchiveItem,
            // Positional references ("item number 4", "4th item") mean the
            // payload may carry `position` instead of `item_name`, so nothing
            // is required at validation time; the route resolves and refuses.
            required: &[],
            optional: &["item_name", "position"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: true,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_DELETE_ITEM",
            domain: Domain::Inventory,
            action: Action::DeleteItem,
            required: &[],
            optional: &["item_name", "position"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: true,
            idempotent: true,
        },
        CommandSpec {
            name: "INVENTORY_RESTORE_ITEM",
            domain: Domain::Inventory,
            action: Action::RestoreItem,
            required: &[],
            optional: &["item_name", "position"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: true,
            idempotent: true,
        },
        CommandSpec {
            name: "EXPENSE_CREATE",
            domain: Domain::Expense,
            action: Action::Create,
            required: &["amount"],
            optional: &[
                "currency",
                "category",
                "paid_to",
                "paid_by",
                "project",
                "date",
                "description",
            ],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "EXPENSE_LIST",
            domain: Domain::Expense,
            action: Action::ListExpenses,
            required: &[],
            optional: &[
                "date_range",
                "category",
                "paid_to",
                "paid_by",
                "project",
                "limit",
            ],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "EXPENSE_SEARCH",
            domain: Domain::Expense,
            action: Action::SearchExpenses,
            required: &["query"],
            optional: &["limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "EXPENSE_SUMMARY",
            domain: Domain::Expense,
            action: Action::ListExpenses,
            required: &[],
            optional: &["date_range", "category"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INCOME_LIST",
            domain: Domain::Expense,
            action: Action::ListIncome,
            required: &[],
            optional: &["date_range", "category", "paid_to", "paid_by", "project", "limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "INCOME_SUMMARY",
            domain: Domain::Expense,
            action: Action::SummarizeIncome,
            required: &[],
            optional: &["date_range", "category", "paid_to", "paid_by", "project"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "EXPENSE_REVERSE",
            domain: Domain::Expense,
            action: Action::Reverse,
            // "reverse last transaction" is a supported request: the reverse
            // handler resolves the most recent posted transaction when no
            // reference is supplied.
            required: &[],
            optional: &["reference"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: true,
            idempotent: true,
        },
        CommandSpec {
            name: "WALLET_BALANCE",
            domain: Domain::Wallet,
            action: Action::Balance,
            required: &[],
            optional: &["currency"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "WALLET_TRANSFER",
            domain: Domain::Wallet,
            action: Action::Transfer,
            required: &["amount", "from", "to"],
            optional: &["currency", "description"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: true,
            idempotent: true,
        },
        CommandSpec {
            name: "ADMIN_ASSIGN_ROLE",
            domain: Domain::Admin,
            action: Action::AssignRole,
            required: &["target_user_id", "new_role"],
            optional: &[],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "ADMIN_RECORD_EXCHANGE_RATE",
            domain: Domain::Admin,
            action: Action::RecordExchangeRate,
            required: &["from_currency", "to_currency", "rate"],
            optional: &["account_name", "account_type"],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "ADMIN_CREATE_ACCOUNT",
            domain: Domain::Admin,
            action: Action::CreateAccount,
            required: &["account_name", "account_type", "from_currency"],
            optional: &[],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "MEMORY_STORE",
            domain: Domain::Memory,
            action: Action::Store,
            required: &["text"],
            optional: &[],
            read_only: false,
            mutates: true,
            requires_confirmation_default: false,
            idempotent: true,
        },
        CommandSpec {
            name: "MEMORY_SEARCH",
            domain: Domain::Memory,
            action: Action::SearchMemory,
            required: &["query"],
            optional: &["limit"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "GENERAL_CHAT",
            domain: Domain::General,
            action: Action::Chat,
            required: &[],
            optional: &["text"],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
        CommandSpec {
            name: "HELP",
            domain: Domain::General,
            action: Action::Help,
            required: &[],
            optional: &[],
            read_only: true,
            mutates: false,
            requires_confirmation_default: false,
            idempotent: false,
        },
    ]
}

/// Validate a normalized command against the catalog: required fields present.
pub fn validate(cmd: &NormalizedCommand) -> AppResult<()> {
    let spec = catalog()
        .into_iter()
        .find(|s| s.domain == cmd.domain && s.action == cmd.action);
    let Some(spec) = spec else {
        return Err(AppError::new(ErrorCode::ValidationError, "unknown command"));
    };
    for field in spec.required {
        let present = cmd
            .payload
            .get(*field)
            .map(|v| !v.is_null())
            .unwrap_or(false);
        if !present {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                format!("missing required field: {}", field),
            ));
        }
    }
    Ok(())
}

/// Deterministic name cleaner: strips price/quantity phrases from item names.
pub fn clean_item_name(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    // Remove trailing "that <number>" corruption (e.g. "Gear Oil 5L that 11").
    // Also strip common price phrases.
    let lower = s.to_lowercase();
    // Strip "that <number>" suffix
    if let Some(idx) = lower.rfind(" that ") {
        // only strip if followed by a number
        let tail = &lower[idx + 6..];
        if tail
            .trim()
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ' ')
            && !tail.trim().is_empty()
        {
            s = s[..idx].trim().to_string();
        }
    }
    // Remove price phrases
    for phrase in [
        "each costs",
        "each cost",
        "costs",
        "cost",
        "selling price",
        "sale price",
        "unit price",
        "per unit",
        "each",
        "قیمت",
        "فی دانه",
    ] {
        // case-insensitive replace of phrase
        let re = regex_lite_replace(&s, phrase);
        s = re;
    }
    // Remove stray $ and currency tokens attached
    s = s.replace('$', "").trim().to_string();
    // Collapse whitespace
    let mut out = String::new();
    for part in s.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(part);
    }
    out
}

fn regex_lite_replace(input: &str, phrase: &str) -> String {
    // Simple case-insensitive substring removal of the phrase.
    let lower = input.to_lowercase();
    let phrase_l = phrase.to_lowercase();
    let mut result = String::new();
    let mut i = 0;
    let bytes = input.as_bytes();
    let lower_bytes = lower.as_bytes();
    let plen = phrase_l.len();
    while i < input.len() {
        if i + plen <= input.len() && lower_bytes[i..i + plen] == phrase_l.as_bytes()[..] {
            // skip phrase and following spaces
            i += plen;
            while i < input.len() && input.as_bytes()[i] == b' ' {
                i += 1;
            }
        } else {
            // advance by char
            let ch = input[i..].chars().next().unwrap();
            result.push(ch);
            i += ch.len_utf8();
        }
    }
    // If nothing removed, return original
    if result == input {
        input.to_string()
    } else {
        result
    }
}

/// True for commands that only read business data.
///
/// These must never be answered from the idempotency cache: their fingerprint
/// ignores the message and (for relative ranges like "today") contains no
/// changing value, so every request would otherwise collapse onto the first
/// reply. Conversation actions (`Chat`, `Help`) are not included: they are
/// handled outside the command engine, and their replay contract is unchanged.
pub fn is_data_query(action: yakassist_core::Action) -> bool {
    use yakassist_core::Action;
    matches!(
        action,
        Action::List
            | Action::ListExpenses
            | Action::ListIncome
            | Action::SummarizeIncome
            | Action::Search
            | Action::SearchExpenses
            | Action::SearchMemory
            | Action::Balance
            | Action::Info
            | Action::Movements
            | Action::SalesReport
            | Action::Valuation
    )
}

/// Decode a numeric payload value.
///
/// `NormalizedCommand.payload` stores `Decimal` fields as JSON **strings**
/// because `rust_decimal` (without `serde-float`) serializes them with
/// `serialize_str`. Hand-built commands and older payloads may carry JSON
/// numbers instead, so accept both rather than assuming `as_f64` — which
/// returns `None` for `"50"` and silently turns a quantity into zero.
pub fn payload_decimal(value: Option<&Value>) -> Option<rust_decimal::Decimal> {
    use rust_decimal::prelude::FromPrimitive;
    use std::str::FromStr;

    let value = value?;
    if let Some(number) = value.as_f64() {
        return rust_decimal::Decimal::from_f64_retain(number);
    }
    if let Some(text) = value.as_str() {
        let cleaned: String = text
            .chars()
            .filter(|c| !matches!(c, ',' | '٬' | ' ' | '\u{200f}'))
            .collect();
        if let Ok(decimal) = rust_decimal::Decimal::from_str(cleaned.trim()) {
            return Some(decimal);
        }
    }
    None
}

/// Build a fingerprint for idempotency (domain+action+sorted payload).
pub fn fingerprint(cmd: &NormalizedCommand) -> String {
    use std::collections::BTreeMap;
    let mut map = BTreeMap::new();
    if let Some(obj) = cmd.payload.as_object() {
        for (k, v) in obj {
            map.insert(k.clone(), v.to_string());
        }
    }
    let mut s = format!("{}:{}:", cmd.domain, cmd.action);
    for (k, v) in &map {
        s.push_str(k);
        s.push('=');
        s.push_str(v);
        s.push(';');
    }
    // simple hash
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:016x}", h)
}

/// Generate an idempotency key from session + message + fingerprint.
pub fn make_idempotency_key(
    user_id: &str,
    channel: &str,
    chat_id: &str,
    message_id: Option<&str>,
    fp: &str,
) -> String {
    let mid = message_id.unwrap_or("nomsg");
    format!("{}:{}:{}:{}:{}", user_id, channel, chat_id, mid, fp)
}

#[cfg(test)]
mod replay_policy_tests {
    use super::is_data_query;
    use yakassist_core::Action;

    #[test]
    fn data_queries_are_never_replayed() {
        for action in [
            Action::List,
            Action::ListExpenses,
            Action::ListIncome,
            Action::SummarizeIncome,
            Action::Search,
            Action::SearchExpenses,
            Action::SearchMemory,
            Action::Balance,
            Action::Info,
            Action::Movements,
            Action::SalesReport,
            Action::Valuation,
        ] {
            assert!(is_data_query(action), "{action:?} is a data query");
        }
    }

    #[test]
    fn side_effects_and_chat_keep_the_replay_contract() {
        for action in [Action::Create, Action::Reverse, Action::Sale, Action::Chat, Action::Help] {
            assert!(!is_data_query(action), "{action:?} is not a data query");
        }
    }
}

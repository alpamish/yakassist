//! Skill Router — domain focus and cross-domain routing policy.
//!
//! This is a *routing* layer, not an interpreter. It never parses text, never
//! touches the database, never calls the AI, and never executes a command. It
//! only decides, from an already-classified intent and the chat's selected
//! domain focus, whether to keep the request, answer it from another domain
//! with an indicator, ask before a cross-domain mutation, or refuse because the
//! focused domain is not connected.
//!
//! Two orthogonal axes (never merged):
//!   * interpreter mode (`nli` / `fallback`) — how text becomes a command.
//!   * domain focus (`general` / `expense` / … ) — what area the chat is in.
//!
//! Focus is routing only. Authorization (RBAC) remains independent and
//! authoritative: a read-only user cannot mutate regardless of focus.

use serde::{Deserialize, Serialize};

use crate::intent::{ClassifiedIntent, UserIntent};

/// The chat's selected domain focus. Backend-local on purpose: adding variants
/// to `yakassist_core::Domain` would ripple through the command catalog,
/// permissions, and finance services for no routing benefit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DomainFocus {
    General,
    Expense,
    Income,
    Inventory,
    Contractor,
    Employee,
    Machinery,
    Project,
}

impl Default for DomainFocus {
    fn default() -> Self {
        DomainFocus::General
    }
}

impl DomainFocus {
    /// Stable code stored in session context / used in logs.
    pub fn code(self) -> &'static str {
        match self {
            DomainFocus::General => "general",
            DomainFocus::Expense => "expense",
            DomainFocus::Income => "income",
            DomainFocus::Inventory => "inventory",
            DomainFocus::Contractor => "contractor",
            DomainFocus::Employee => "employee",
            DomainFocus::Machinery => "machinery",
            DomainFocus::Project => "project",
        }
    }

    /// Parse a stable code back into a focus.
    pub fn from_code(code: &str) -> Option<Self> {
        match code.trim().to_ascii_lowercase().as_str() {
            "general" => Some(DomainFocus::General),
            "expense" => Some(DomainFocus::Expense),
            "income" => Some(DomainFocus::Income),
            "inventory" => Some(DomainFocus::Inventory),
            "contractor" => Some(DomainFocus::Contractor),
            "employee" => Some(DomainFocus::Employee),
            "machinery" => Some(DomainFocus::Machinery),
            "project" => Some(DomainFocus::Project),
            _ => None,
        }
    }

    /// Recognize a domain-focus slash command (`/expense`, `/inventory`, …).
    /// `/nli` and `/fallback` are interpreter commands and are intentionally
    /// NOT recognized here.
    pub fn from_command(text: &str) -> Option<Self> {
        let t = text.trim();
        let rest = t.strip_prefix('/')?;
        if rest.contains(char::is_whitespace) {
            return None;
        }
        match rest.to_ascii_lowercase().as_str() {
            "general" => Some(DomainFocus::General),
            "expense" => Some(DomainFocus::Expense),
            "income" => Some(DomainFocus::Income),
            "inventory" => Some(DomainFocus::Inventory),
            "contractor" => Some(DomainFocus::Contractor),
            "employee" => Some(DomainFocus::Employee),
            "machinery" => Some(DomainFocus::Machinery),
            "project" => Some(DomainFocus::Project),
            _ => None,
        }
    }

    /// Human label in the user's language.
    pub fn label(self, lang: yakassist_core::Language) -> &'static str {
        let en = matches!(lang, yakassist_core::Language::English);
        match self {
            DomainFocus::General => {
                if en { "General" } else { "عمومی" }
            }
            DomainFocus::Expense => {
                if en { "Expense" } else { "مصارف" }
            }
            DomainFocus::Income => {
                if en { "Income" } else { "عواید" }
            }
            DomainFocus::Inventory => {
                if en { "Inventory" } else { "گدام" }
            }
            DomainFocus::Contractor => {
                if en { "Contractor" } else { "پیمانکار" }
            }
            DomainFocus::Employee => {
                if en { "Employee" } else { "کارمند" }
            }
            DomainFocus::Machinery => {
                if en { "Machinery" } else { "ماشین‌آلات" }
            }
            DomainFocus::Project => {
                if en { "Project" } else { "پروژه" }
            }
        }
    }

    /// Whether this focus is backed by an implemented service. Contractor,
    /// employee, machinery, and project are selectable but not connected; the
    /// router must answer honestly rather than fabricate data.
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            DomainFocus::General
                | DomainFocus::Expense
                | DomainFocus::Income
                | DomainFocus::Inventory
        )
    }
}

/// What the router recommends for a classified intent under a focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteDecision {
    /// In focus (or general/unknown) — process normally.
    Keep,
    /// Out of focus but read-only — answer and append a short indicator.
    CrossDomainRead {
        actual: DomainFocus,
        requested: DomainFocus,
    },
    /// Out of focus and mutating — do not write; ask the user to switch.
    CrossDomainMutation {
        actual: DomainFocus,
        requested: DomainFocus,
    },
    /// The focused domain is not connected — answer honestly, no data.
    Unsupported { requested: DomainFocus },
    /// General chat / unknown / help — normal clarification, regardless of focus.
    General,
}

/// The domain a specific intent genuinely belongs to, or `None` for intents
/// that are domain-agnostic (chat, help, memory, admin, reports, …).
pub fn intent_focus(intent: UserIntent) -> Option<DomainFocus> {
    use UserIntent::*;
    Some(match intent {
        ExpenseList | ExpenseSummary | ExpenseCreate | ExpenseUpdate | ExpenseDelete
        | ExpenseSearch => DomainFocus::Expense,
        IncomeList | IncomeSummary | IncomeCreate => DomainFocus::Income,
        InventoryQuery | InventoryList | InventoryHelp | InventoryAdd | InventoryReceive
        | InventoryIssue | InventoryAdjust | InventorySetQuantity | InventorySale | InventoryPurchase
        | InventorySearch | InventoryValuation | InventorySalesReport | InventoryPriceUpdate
        | InventoryMovementReport | InventoryArchive | InventoryDelete | InventoryRestore => {
            DomainFocus::Inventory
        }
        ContractorQuery => DomainFocus::Contractor,
        EmployeeQuery => DomainFocus::Employee,
        MachineryQuery => DomainFocus::Machinery,
        _ => return None,
    })
}

/// Whether an intent changes stored data. Reads never ask; mutations ask before
/// crossing domains.
pub fn intent_mutates(intent: UserIntent) -> bool {
    use UserIntent::*;
    matches!(
        intent,
        ExpenseCreate
            | ExpenseUpdate
            | ExpenseDelete
            | IncomeCreate
            | InventoryAdd
            | InventoryReceive
            | InventoryIssue
            | InventoryAdjust
            | InventorySetQuantity
            | InventoryPurchase
            | InventoryPriceUpdate
            | InventoryArchive
            | InventoryDelete
            | InventoryRestore
            | TransactionReversal
            | MemoryStore
            | AdminAssignRole
            | AdminRecordExchangeRate
            | AdminCreateAccount
    )
}

/// Whether an intent is served by the selected focus. Expense focus also owns
/// income intents (income is part of finance); income focus owns only income.
fn intent_in_scope(intent: UserIntent, focus: DomainFocus) -> bool {
    let Some(actual) = intent_focus(intent) else {
        return true; // domain-agnostic intents are always acceptable
    };
    if focus == DomainFocus::General {
        return true;
    }
    if actual == focus {
        return true;
    }
    // Expense focus includes income (both are finance).
    if focus == DomainFocus::Expense && actual == DomainFocus::Income {
        return true;
    }
    false
}

/// Pure routing function. No DB, no AI, no mutation.
pub fn route(classified: &ClassifiedIntent, focus: DomainFocus) -> RouteDecision {
    use UserIntent::*;

    // General chat / help / unknown flow normally regardless of focus; focus
    // must never turn a chat message into a transaction.
    if matches!(classified.intent, GeneralChat | Help | Unknown) {
        return RouteDecision::General;
    }

    let Some(actual) = intent_focus(classified.intent) else {
        // Domain-agnostic (memory, admin, reports, balance, …): keep.
        return RouteDecision::Keep;
    };

    // General focus accepts everything supported.
    if focus == DomainFocus::General {
        return RouteDecision::Keep;
    }

    if !focus.is_supported() {
        // The focused domain is not connected. If the request belongs to that
        // domain (or is otherwise in its nominal scope), refuse honestly. A
        // request that clearly belongs to another implemented domain is a
        // cross-domain request and is handled by the normal policy below.
        if actual == focus {
            return RouteDecision::Unsupported { requested: focus };
        }
    }

    if intent_in_scope(classified.intent, focus) {
        return RouteDecision::Keep;
    }

    if intent_mutates(classified.intent) {
        RouteDecision::CrossDomainMutation {
            actual,
            requested: focus,
        }
    } else {
        RouteDecision::CrossDomainRead {
            actual,
            requested: focus,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::intent::IntentSource;

    fn ci(intent: UserIntent) -> ClassifiedIntent {
        ClassifiedIntent {
            intent,
            parameters: Default::default(),
            confidence: 1.0,
            source: IntentSource::Rules,
        }
    }

    #[test]
    fn domain_commands_parse_but_interpreter_commands_do_not() {
        assert_eq!(DomainFocus::from_command("/expense"), Some(DomainFocus::Expense));
        assert_eq!(DomainFocus::from_command("/INVENTORY"), Some(DomainFocus::Inventory));
        assert_eq!(DomainFocus::from_command("/general"), Some(DomainFocus::General));
        assert_eq!(DomainFocus::from_command("/nli"), None);
        assert_eq!(DomainFocus::from_command("/fallback"), None);
        assert_eq!(DomainFocus::from_command("/expense now"), None);
        assert_eq!(DomainFocus::from_command("expense"), None);
    }

    #[test]
    fn code_round_trips() {
        for f in [
            DomainFocus::General,
            DomainFocus::Expense,
            DomainFocus::Income,
            DomainFocus::Inventory,
            DomainFocus::Contractor,
            DomainFocus::Employee,
            DomainFocus::Machinery,
            DomainFocus::Project,
        ] {
            assert_eq!(DomainFocus::from_code(f.code()), Some(f));
        }
    }

    #[test]
    fn general_focus_keeps_everything() {
        for intent in [
            UserIntent::ExpenseCreate,
            UserIntent::IncomeCreate,
            UserIntent::InventoryAdd,
            UserIntent::InventoryList,
            UserIntent::ContractorQuery,
        ] {
            assert_eq!(
                route(&ci(intent), DomainFocus::General),
                RouteDecision::Keep,
                "general focus should keep {intent:?}"
            );
        }
    }

    #[test]
    fn in_focus_intents_keep() {
        assert_eq!(
            route(&ci(UserIntent::InventoryAdd), DomainFocus::Inventory),
            RouteDecision::Keep
        );
        assert_eq!(
            route(&ci(UserIntent::ExpenseCreate), DomainFocus::Expense),
            RouteDecision::Keep
        );
        assert_eq!(
            route(&ci(UserIntent::IncomeList), DomainFocus::Income),
            RouteDecision::Keep
        );
        // Expense focus also owns income (both finance).
        assert_eq!(
            route(&ci(UserIntent::IncomeList), DomainFocus::Expense),
            RouteDecision::Keep
        );
    }

    #[test]
    fn cross_domain_read_is_indicated_not_blocked() {
        assert_eq!(
            route(&ci(UserIntent::ExpenseList), DomainFocus::Inventory),
            RouteDecision::CrossDomainRead {
                actual: DomainFocus::Expense,
                requested: DomainFocus::Inventory,
            }
        );
    }

    #[test]
    fn cross_domain_mutation_asks() {
        assert_eq!(
            route(&ci(UserIntent::ExpenseCreate), DomainFocus::Inventory),
            RouteDecision::CrossDomainMutation {
                actual: DomainFocus::Expense,
                requested: DomainFocus::Inventory,
            }
        );
        assert_eq!(
            route(&ci(UserIntent::InventoryAdd), DomainFocus::Expense),
            RouteDecision::CrossDomainMutation {
                actual: DomainFocus::Inventory,
                requested: DomainFocus::Expense,
            }
        );
    }

    #[test]
    fn general_chat_and_unknown_are_never_transactions() {
        assert_eq!(
            route(&ci(UserIntent::GeneralChat), DomainFocus::Expense),
            RouteDecision::General
        );
        assert_eq!(
            route(&ci(UserIntent::Unknown), DomainFocus::Inventory),
            RouteDecision::General
        );
        assert_eq!(
            route(&ci(UserIntent::Help), DomainFocus::Inventory),
            RouteDecision::General
        );
    }

    #[test]
    fn unsupported_focus_is_honest_for_that_domain() {
        assert_eq!(
            route(&ci(UserIntent::EmployeeQuery), DomainFocus::Employee),
            RouteDecision::Unsupported {
                requested: DomainFocus::Employee
            }
        );
        assert_eq!(
            route(&ci(UserIntent::ContractorQuery), DomainFocus::Contractor),
            RouteDecision::Unsupported {
                requested: DomainFocus::Contractor
            }
        );
        assert_eq!(
            route(&ci(UserIntent::MachineryQuery), DomainFocus::Machinery),
            RouteDecision::Unsupported {
                requested: DomainFocus::Machinery
            }
        );
    }

    #[test]
    fn domain_agnostic_intents_keep_under_any_focus() {
        for intent in [
            UserIntent::MemorySearch,
            UserIntent::BalanceQuery,
            UserIntent::ReportGenerate,
            UserIntent::AdminAssignRole,
        ] {
            assert_eq!(
                route(&ci(intent), DomainFocus::Inventory),
                RouteDecision::Keep,
                "{intent:?} is domain-agnostic and should keep"
            );
        }
    }
}

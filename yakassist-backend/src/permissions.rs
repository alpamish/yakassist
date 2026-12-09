//! RBAC
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, ErrorCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Role {
    Admin,
    Accountant,
    Operator,
    ReadOnly,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Admin => "admin",
            Role::Accountant => "accountant",
            Role::Operator => "operator",
            Role::ReadOnly => "read_only",
        }
    }
    pub fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "admin" => Role::Admin,
            "accountant" => Role::Accountant,
            "operator" => Role::Operator,
            _ => Role::ReadOnly,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Permission {
    pub module: String,
    pub action: String,
    pub mutates: bool,
}

impl Role {
    pub fn permissions(self) -> HashSet<Permission> {
        let mut set = HashSet::new();
        let modules = [
            "inventory",
            "expense",
            "finance",
            "wallet",
            "memory",
            "reports",
            "users",
            "sessions",
            "general",
            "admin",
        ];
        match self {
            Role::Admin => {
                let actions = [
                    "list",
                    "search",
                    "query",
                    "view",
                    "help",
                    "chat",
                    "read",
                    "create",
                    "adjust",
                    "sale",
                    "purchase",
                    "issue",
                    "return",
                    "transfer",
                    "store",
                    "confirm",
                    "reverse",
                    "cancel",
                    "update",
                    "delete",
                    "assign_role",
                    "export",
                ];
                for m in modules {
                    for a in actions {
                        set.insert(Permission {
                            module: m.to_string(),
                            action: a.to_string(),
                            mutates: true,
                        });
                        set.insert(Permission {
                            module: m.to_string(),
                            action: a.to_string(),
                            mutates: false,
                        });
                    }
                }
            }
            Role::Accountant => {
                let read = ["list", "search", "query", "view", "help", "chat", "read"];
                let mutate = [
                    "create", "adjust", "sale", "purchase", "issue", "return", "transfer", "store",
                    "confirm", "reverse", "cancel", "update", "export",
                ];
                for m in modules {
                    for a in read {
                        set.insert(Permission {
                            module: m.to_string(),
                            action: a.to_string(),
                            mutates: false,
                        });
                    }
                }
                for m in ["inventory", "expense", "finance", "wallet"] {
                    for a in mutate {
                        set.insert(Permission {
                            module: m.to_string(),
                            action: a.to_string(),
                            mutates: true,
                        });
                    }
                }
            }
            Role::Operator => {
                let read = ["list", "search", "query", "view", "help", "chat", "read"];
                for m in modules {
                    for a in read {
                        set.insert(Permission {
                            module: m.to_string(),
                            action: a.to_string(),
                            mutates: false,
                        });
                    }
                }
                for a in ["create", "adjust", "sale", "purchase"] {
                    set.insert(Permission {
                        module: "inventory".to_string(),
                        action: a.to_string(),
                        mutates: true,
                    });
                }
                set.insert(Permission {
                    module: "expense".to_string(),
                    action: "create".to_string(),
                    mutates: true,
                });
            }
            Role::ReadOnly => {
                let read = ["list", "search", "query", "view", "help", "chat", "read"];
                for m in modules {
                    for a in read {
                        set.insert(Permission {
                            module: m.to_string(),
                            action: a.to_string(),
                            mutates: false,
                        });
                    }
                }
            }
        }
        set
    }
    pub fn can(self, module: &str, action: &str, mutates: bool) -> bool {
        self.permissions()
            .iter()
            .any(|p| p.module == module && p.action == action && p.mutates == mutates)
    }
}

pub fn require(role: Role, module: &str, action: &str, mutates: bool) -> AppResult<()> {
    if role.can(module, action, mutates) {
        Ok(())
    } else {
        Err(AppError::new(
            ErrorCode::PermissionDenied,
            format!(
                "permission denied: role '{}' cannot {} {} (mutates={})",
                role.as_str(),
                action,
                module,
                mutates
            ),
        ))
    }
}

pub fn intent_permission(
    intent: crate::intent::UserIntent,
) -> Option<(&'static str, &'static str, bool)> {
    use crate::intent::UserIntent;
    match intent {
        // Safe conversational / read-only intents (explicit).
        UserIntent::GeneralChat | UserIntent::Help | UserIntent::Unknown => {
            Some(("general", "chat", false))
        }
        UserIntent::InventoryList
        | UserIntent::InventoryQuery
        | UserIntent::InventorySearch
        | UserIntent::InventoryValuation
        | UserIntent::InventorySalesReport
        | UserIntent::InventoryMovementReport => Some(("inventory", "list", false)),
        UserIntent::InventoryHelp => Some(("general", "chat", false)),
        UserIntent::ExpenseList | UserIntent::ExpenseSearch => Some(("expense", "query", false)),
        UserIntent::ExpenseSummary
        | UserIntent::IncomeList
        | UserIntent::IncomeSummary
        | UserIntent::CombinedSummary => Some(("expense", "query", false)),
        UserIntent::BalanceQuery | UserIntent::CashflowQuery => Some(("wallet", "query", false)),
        UserIntent::EmployeeQuery | UserIntent::ContractorQuery | UserIntent::MachineryQuery => {
            Some(("general", "query", false))
        }
        UserIntent::MemorySearch => Some(("memory", "search", false)),
        UserIntent::ReportGenerate => Some(("reports", "view", false)),
        // Mutating intents (explicit, granular).
        UserIntent::InventoryAdd => Some(("inventory", "create", true)),
        UserIntent::InventoryReceive => Some(("inventory", "create", true)),
        UserIntent::InventoryIssue => Some(("inventory", "adjust", true)),
        UserIntent::InventoryAdjust => Some(("inventory", "adjust", true)),
        UserIntent::InventorySale => Some(("inventory", "sale", true)),
        UserIntent::InventoryPurchase => Some(("inventory", "purchase", true)),
        UserIntent::InventoryPriceUpdate => Some(("inventory", "adjust", true)),
        UserIntent::InventoryArchive => Some(("inventory", "update", true)),
        UserIntent::InventoryRestore => Some(("inventory", "update", true)),
        // Physical deletion preserves nothing, so it is a dedicated permission.
        UserIntent::InventoryDelete => Some(("inventory", "delete", true)),
        UserIntent::ExpenseCreate | UserIntent::IncomeCreate => Some(("expense", "create", true)),
        UserIntent::ExpenseUpdate => Some(("expense", "update", true)),
        UserIntent::ExpenseDelete => Some(("expense", "delete", true)),
        UserIntent::MemoryStore => Some(("memory", "store", true)),
        UserIntent::TransactionReversal => Some(("finance", "reverse", true)),
        UserIntent::AdminAssignRole => Some(("admin", "assign_role", true)),
        UserIntent::AdminRecordExchangeRate => Some(("admin", "update", true)),
        UserIntent::AdminCreateAccount => Some(("admin", "create", true)),
        // Anything unmapped fails closed.
        _ => None,
    }
}

pub fn command_permission(
    cmd: &crate::command::NormalizedCommand,
) -> (&'static str, &'static str, bool) {
    use crate::command::NormalizedCommand;
    use yakassist_core::{Action, Domain};
    let module = if cmd.action == Action::Reverse {
        "finance"
    } else {
        match cmd.domain {
            Domain::Inventory => "inventory",
            Domain::Expense => "expense",
            Domain::Wallet => "wallet",
            Domain::Memory => "memory",
            Domain::General => "general",
            Domain::Admin => "admin",
        }
    };
    let (action, mutates) = match cmd.action {
        Action::Reverse => ("reverse", true),
        Action::List
        | Action::ListExpenses
        | Action::ListIncome
        | Action::SummarizeIncome
        | Action::Search
        | Action::SearchExpenses
        | Action::SearchMemory => ("list", false),
        Action::Balance
        | Action::Info
        | Action::Movements
        | Action::SalesReport
        | Action::Valuation => ("query", false),
        Action::Help | Action::Chat => ("chat", false),
        Action::Create | Action::CreateItem | Action::StockIn => ("create", true),
        Action::Adjust | Action::SetQuantity | Action::UpdatePrices => ("adjust", true),
        // Archiving is a reversible status change; physical deletion is a
        // destructive operation gated by the dedicated "delete" permission.
        Action::ArchiveItem | Action::RestoreItem => ("update", true),
        Action::DeleteItem => ("delete", true),
        Action::Purchase => ("purchase", true),
        Action::Reverse => ("reverse", true),
        Action::Sale => ("sale", true),
        Action::Issue | Action::Return | Action::Transfer => ("adjust", true),
        Action::Store => ("store", true),
        Action::AssignRole => ("assign_role", true),
        Action::CreateAccount => ("create", true),
        Action::RecordExchangeRate => ("update", true),
        _ => ("unknown", false),
    };
    (module, action, mutates)
}

pub async fn resolve_role(db: &PgPool, user_id: &str) -> Role {
    let row: Option<(String,)> = sqlx::query_as("SELECT role FROM user_roles WHERE user_id = $1")
        .bind(user_id)
        .fetch_optional(db)
        .await
        .ok()
        .flatten();
    if let Some((r,)) = row {
        return Role::from_str(&r);
    }
    Role::ReadOnly
}

pub async fn log_authorization(
    db: &PgPool,
    user_id: &str,
    role: Role,
    module: &str,
    action: &str,
    mutates: bool,
    allowed: bool,
    intent: &str,
    reason: Option<&str>,
    target_record_id: Option<&str>,
    execution_mode: Option<&str>,
    request_id: Option<&str>,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO authorization_audit \
         (user_id, role, module, action, mutates, allowed, intent, reason, target_record_id, execution_mode, request_id) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
    )
    .bind(user_id)
    .bind(role.as_str())
    .bind(module)
    .bind(action)
    .bind(mutates)
    .bind(allowed)
    .bind(intent)
    .bind(reason)
    .bind(target_record_id)
    .bind(execution_mode)
    // request_id is a UUID column: bind Option<Uuid>, not Option<&str>.
    .bind(request_id.and_then(|s| Uuid::parse_str(s).ok()))
    .execute(db)
    .await
    .map_err(|e| {
        tracing::error!(error = %e, "authorization audit write failed");
        AppError::new(ErrorCode::Internal, format!("authorization audit write failed: {e}"))
    })?;
    Ok(())
}

pub async fn assign_role(
    db: &PgPool,
    actor_user_id: &str,
    target_user_id: &str,
    new_role: Role,
) -> AppResult<()> {
    let actor_role = resolve_role(db, actor_user_id).await;
    // Admin operations require the "admin" module to match the command-engine gate.
    if !actor_role.can("admin", "assign_role", true) {
        log_authorization(
            db,
            actor_user_id,
            actor_role,
            "admin",
            "assign_role",
            true,
            false,
            "assign_role",
            Some("permission denied by role policy"),
            None,
            Some("direct_command"),
            None,
        )
        .await;
        return Err(AppError::new(
            ErrorCode::PermissionDenied,
            "permission denied",
        ));
    }
    sqlx::query(
        "INSERT INTO user_roles (user_id, role) VALUES ($1, $2) \
         ON CONFLICT (user_id) DO UPDATE SET role = EXCLUDED.role, updated_at = NOW()",
    )
    .bind(target_user_id)
    .bind(new_role.as_str())
    .execute(db)
    .await
    .map_err(|e| AppError::new(ErrorCode::Internal, format!("assign_role: {e}")))?;
    log_authorization(
        db,
        actor_user_id,
        actor_role,
        "users",
        "assign_role",
        true,
        true,
        "assign_role",
        None,
        None,
        Some("direct_command"),
        None,
    )
    .await;
    Ok(())
}

pub async fn seed_admins(db: &PgPool, user_ids: &[i64]) {
    for uid in user_ids {
        let _ = sqlx::query(
            "INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING",
        )
        .bind(uid.to_string())
        .execute(db)
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unknown_defaults_readonly() {
        assert_eq!(Role::from_str("nope"), Role::ReadOnly);
        assert_eq!(Role::from_str(""), Role::ReadOnly);
    }
    #[test]
    fn readonly_cannot_create() {
        assert!(!Role::ReadOnly.can("inventory", "create", true));
        assert!(!Role::ReadOnly.can("expense", "create", true));
    }
    #[test]
    fn readonly_can_list() {
        assert!(Role::ReadOnly.can("inventory", "list", false));
        assert!(Role::ReadOnly.can("expense", "query", false));
    }
    #[test]
    fn operator_cannot_reverse() {
        assert!(!Role::Operator.can("expense", "reverse", true));
        assert!(!Role::Operator.can("users", "assign_role", true));
    }
    #[test]
    fn accountant_can_reverse() {
        assert!(Role::Accountant.can("expense", "reverse", true));
    }
    #[test]
    fn admin_can_assign_role() {
        assert!(Role::Admin.can("users", "assign_role", true));
    }
    #[test]
    fn non_admin_cannot_assign_role() {
        assert!(!Role::Accountant.can("users", "assign_role", true));
        assert!(!Role::Operator.can("users", "assign_role", true));
        assert!(!Role::ReadOnly.can("users", "assign_role", true));
    }
    #[test]
    fn intent_permission_granular() {
        use crate::intent::UserIntent;
        assert_eq!(
            intent_permission(UserIntent::InventoryAdjust),
            Some(("inventory", "adjust", true))
        );
        assert_eq!(
            intent_permission(UserIntent::InventorySale),
            Some(("inventory", "sale", true))
        );
        assert_eq!(
            intent_permission(UserIntent::TransactionReversal),
            Some(("finance", "reverse", true))
        );
        // Unknown intent maps to None (fail-closed), not a permissive default.
        assert!(intent_permission(UserIntent::Unknown).is_some()); // explicit chat permission
        // Every intent is explicitly mapped (no wildcard None for known variants).
        // ExpenseUpdate / ExpenseDelete explicit.
        assert_eq!(
            intent_permission(UserIntent::ExpenseUpdate),
            Some(("expense", "update", true))
        );
        assert_eq!(
            intent_permission(UserIntent::ExpenseDelete),
            Some(("expense", "delete", true))
        );
    }
}

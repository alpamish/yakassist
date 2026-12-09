use crate::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// Application role.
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

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Permission {
    pub module: String,
    pub action: String,
    pub mutates: bool,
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

/// Trusted actor identity passed into service boundaries.
#[derive(Debug, Clone)]
pub struct Actor {
    pub user_id: String,
    pub role: Role,
}

impl Actor {
    pub fn new(user_id: impl Into<String>, role: Role) -> Self {
        Self {
            user_id: user_id.into(),
            role,
        }
    }
    pub fn system() -> Self {
        Self {
            user_id: "system".to_string(),
            role: Role::Admin,
        }
    }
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

pub async fn resolve_actor(db: &PgPool, user_id: &str) -> Actor {
    Actor::new(user_id, resolve_role(db, user_id).await)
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
    // `request_id` is a UUID column: a bare `Option<&str>` binds as TEXT and
    // Postgres rejects it (even for NULL), which silently dropped every audit
    // row. Parse to UUID and store NULL when the caller's id is not a UUID.
    .bind(
        request_id
            .and_then(|s| Uuid::parse_str(s).ok()),
    )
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
    if !actor_role.can("users", "assign_role", true) {
        let _ = log_authorization(
            db,
            actor_user_id,
            actor_role,
            "users",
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
    let _ = log_authorization(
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

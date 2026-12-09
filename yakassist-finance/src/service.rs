//! Service for financial operations.
//! All money math is deterministic; AI only proposes.

use crate::models::{
    CategoryExpense, CreateInventoryItem, CreateTransaction, ExchangeRate, ExpenseFilter,
    ExpenseRecord, ExpenseSummary, ExpenseTotal, FinancialAccount, InventoryFilter, InventoryItem,
    InventoryMovementRecord, InventorySalesReport, InventoryStock, InventorySummary,
    LedgerEntry, MovementAggregate, MovementTotal, SalesReportItem, StockTransaction,
    StockTransactionType,
    Transaction, TransactionLine, TransactionStatus,
};
use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use sqlx::{PgPool, Row, postgres::PgRow};
use std::str::FromStr;
use tracing::info;
use uuid::Uuid;
use yakassist_core::{AppError, AppResult, Currency, ErrorCode, RecordId};

/// Service for managing financial transactions and the ledger.
#[derive(Clone)]
pub struct FinanceService {
    pub db: PgPool,
}

impl FinanceService {
    pub fn new(db: PgPool) -> Self {
        Self { db }
    }

    /// Claim an idempotency key. Returns:
    /// - Ok(None) if newly claimed (caller should proceed)
    /// - Ok(Some(result_ref)) if already completed (caller should return existing result)
    /// - Err if in progress or on DB error
    pub async fn claim_idempotency_key(
        &self,
        key: &str,
        user_id: &str,
        fingerprint: &str,
    ) -> AppResult<Option<Uuid>> {
        let inserted = sqlx::query(
            "INSERT INTO idempotency_keys (key, user_id, command_fingerprint, status, expires_at) \
             VALUES ($1, $2, $3, 'claimed', NOW() + INTERVAL '1 hour') \
             ON CONFLICT (key) DO NOTHING",
        )
        .bind(key)
        .bind(user_id)
        .bind(fingerprint)
        .execute(&self.db)
        .await?;

        if inserted.rows_affected() > 0 {
            return Ok(None);
        }

        // Key already exists — verify ownership and fingerprint.
        let row: Option<(String, String, Option<Uuid>, String)> = sqlx::query_as(
            "SELECT user_id, command_fingerprint, result_ref, status FROM idempotency_keys WHERE key = $1",
        )
        .bind(key)
        .fetch_optional(&self.db)
        .await?;

        match row {
            None => Err(AppError::new(
                ErrorCode::Internal,
                "idempotency key disappeared",
            )),
            Some((existing_user, existing_fp, Some(ref_uuid), _status)) => {
                if existing_user != user_id {
                    return Err(AppError::new(
                        ErrorCode::PermissionDenied,
                        "idempotency key belongs to another user",
                    ));
                }
                if existing_fp != fingerprint {
                    return Err(AppError::new(
                        ErrorCode::Conflict,
                        "idempotency key reused with different payload",
                    ));
                }
                Ok(Some(ref_uuid))
            }
            Some((existing_user, existing_fp, None, status)) => {
                if existing_user != user_id {
                    return Err(AppError::new(
                        ErrorCode::PermissionDenied,
                        "idempotency key belongs to another user",
                    ));
                }
                if existing_fp != fingerprint {
                    return Err(AppError::new(
                        ErrorCode::Conflict,
                        "idempotency key reused with different payload",
                    ));
                }
                // Stale claim recovery: if expired.
                if status == "claimed" {
                    let expired: bool = sqlx::query_scalar(
                        "SELECT (expires_at < NOW()) FROM idempotency_keys WHERE key = $1",
                    )
                    .bind(key)
                    .fetch_one(&self.db)
                    .await
                    .unwrap_or(false);
                    if expired {
                        sqlx::query(
                            "DELETE FROM idempotency_keys WHERE key = $1 AND status = 'claimed' AND expires_at < NOW()",
                        )
                        .bind(key)
                        .execute(&self.db)
                        .await?;
                        let reinserted = sqlx::query(
                            "INSERT INTO idempotency_keys (key, user_id, command_fingerprint, status, expires_at) \
                             VALUES ($1, $2, $3, 'claimed', NOW() + INTERVAL '1 hour') \
                             ON CONFLICT (key) DO NOTHING",
                        )
                        .bind(key)
                        .bind(user_id)
                        .bind(fingerprint)
                        .execute(&self.db)
                        .await?;
                        if reinserted.rows_affected() > 0 {
                            return Ok(None);
                        }
                    }
                    return Err(AppError::new(ErrorCode::Conflict, "operation in progress"));
                }
                Err(AppError::new(ErrorCode::Conflict, "operation in progress"))
            }
        }
    }

    /// Mark an idempotency key as completed with the result reference.
    pub async fn complete_idempotency_key(&self, key: &str, result_ref: Uuid) -> AppResult<()> {
        sqlx::query(
            "UPDATE idempotency_keys SET status = 'completed', result_ref = $2 WHERE key = $1",
        )
        .bind(key)
        .bind(result_ref)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    /// Release (delete) an idempotency key so the caller can retry.
    pub async fn release_idempotency_key(&self, key: &str) -> AppResult<()> {
        sqlx::query("DELETE FROM idempotency_keys WHERE key = $1")
            .bind(key)
            .execute(&self.db)
            .await?;
        Ok(())
    }

    /// Create a new financial transaction in draft status.
    pub async fn create_transaction(
        &self,
        actor_user_id: &str,
        input: CreateTransaction,
        operation_key: Option<&str>,
    ) -> AppResult<Transaction> {
        // Service-level authorization (defense-in-depth).
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        let module = if matches!(input.transaction_type.as_str(), "expense" | "income") {
            "expense"
        } else {
            "finance"
        };
        yakassist_core::authz::require(role, module, "create", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot create transaction",
            )
        })?;

        let trusted_user_id = actor_user_id.to_string();

        // Idempotency: if operation_key provided, claim or return existing.
        if let Some(key) = operation_key {
            let fingerprint = format!(
                "{}:{}:{}:{}:{}",
                trusted_user_id,
                input.transaction_type,
                input.amount,
                input.currency,
                input.transaction_date
            );
            if let Some(existing_ref) = self
                .claim_idempotency_key(key, &trusted_user_id, &fingerprint)
                .await?
            {
                let row = sqlx::query(
                    "SELECT id, reference, user_id, financial_account_id, contact_id, project_id, \
                     transaction_type, amount, currency, description, description_dari, \
                     original_message_id, original_text, status, transaction_date, \
                     shamsi_date_text, confirmation_required, confirmed_at, posted_at, \
                     reversal_of_id FROM transactions WHERE id = $1",
                )
                .bind(existing_ref)
                .fetch_one(&self.db)
                .await?;
                return Ok(self.row_to_transaction(&row)?);
            }
        }

        info!(
            "Creating {} transaction of {} {} for user {}",
            input.transaction_type, input.amount, input.currency, trusted_user_id
        );

        let reference = format!(
            "TXN-{:06}",
            Uuid::new_v4()
                .to_string()
                .chars()
                .filter(|c| c.is_ascii_digit())
                .take(6)
                .collect::<String>()
        );

        let row = sqlx::query(
            r#"
            INSERT INTO transactions (reference, user_id, financial_account_id, contact_id,
                                      project_id, transaction_type, amount, currency,
                                      description, description_dari, original_message_id,
                                      original_text, transaction_date, shamsi_date_text,
                                      status, confirmation_required)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, 'draft', TRUE)
            RETURNING id, reference, user_id, financial_account_id, contact_id, project_id,
                      transaction_type, amount, currency, description, description_dari,
                      original_message_id, original_text, status, transaction_date,
                      shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                      reversal_of_id
            "#,
        )
        .bind(&reference)
        .bind(&trusted_user_id)
        .bind(input.financial_account_id.map(|r| r.as_uuid()))
        .bind(input.contact_id.map(|r| r.as_uuid()))
        .bind(input.project_id.map(|r| r.as_uuid()))
        .bind(&input.transaction_type)
        .bind(&input.amount)
        .bind(input.currency.to_string())
        .bind(&input.description)
        .bind(&input.description_dari)
        .bind(input.original_message_id.map(|r| r.as_uuid()))
        .bind(&input.original_text)
        .bind(input.transaction_date)
        .bind(&input.shamsi_date_text)
        .fetch_one(&self.db)
        .await;

        // If the insert failed, release the claimed key so a retry is possible
        // instead of leaving it stuck in 'claimed' until expiry.
        let row = match row {
            Ok(r) => r,
            Err(e) => {
                if let Some(key) = operation_key {
                    let _ = self.release_idempotency_key(key).await;
                }
                return Err(e.into());
            }
        };

        let txn = self.row_to_transaction(&row)?;

        if let Some(key) = operation_key {
            let _ = self.complete_idempotency_key(key, txn.id.as_uuid()).await;
        }

        Ok(txn)
    }

    /// Confirm a pending transaction. Moves it to confirmed/posted and writes ledger entries.
    pub async fn confirm_transaction(
        &self,
        actor_user_id: &str,
        transaction_id: RecordId,
        operation_key: Option<&str>,
    ) -> AppResult<Transaction> {
        // Service-level authorization (defense-in-depth) — BEFORE idempotency.
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "finance", "confirm", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot confirm transaction",
            )
        })?;

        // Idempotency: if operation_key provided, check existing.
        if let Some(key) = operation_key {
            let fingerprint = format!("confirm:{}:{}", actor_user_id, transaction_id);
            if let Some(existing_ref) = self
                .claim_idempotency_key(key, actor_user_id, &fingerprint)
                .await?
            {
                let row = sqlx::query(
                    "SELECT id, reference, user_id, financial_account_id, contact_id, project_id, \\
                     transaction_type, amount, currency, description, description_dari, \\
                     original_message_id, original_text, status, transaction_date, \\
                     shamsi_date_text, confirmation_required, confirmed_at, posted_at, \\
                     reversal_of_id FROM transactions WHERE id = $1",
                )
                .bind(existing_ref)
                .fetch_one(&self.db)
                .await?;
                return Ok(self.row_to_transaction(&row)?);
            }
        }

        let mut tx = self.db.begin().await?;

        // Lock and fetch the transaction
        let txn = self
            .fetch_transaction_for_update(&mut tx, transaction_id, actor_user_id, false)
            .await?;

        if txn.status != "draft" && txn.status != "pending_confirmation" {
            return Err(AppError::new(
                ErrorCode::Conflict,
                format!(
                    "Transaction {} is already in {} status",
                    txn.reference, txn.status
                ),
            ));
        }

        // Write ledger entries (double-entry foundation)
        let account_id = txn.financial_account_id.ok_or_else(|| {
            AppError::new(
                ErrorCode::ValidationError,
                "Transaction has no financial account",
            )
        })?;

        let now: DateTime<Utc> = Utc::now();

        // Debit the account
        sqlx::query(
            r#"
            INSERT INTO ledger_entries (transaction_id, account_id, debit, credit, balance_after, occurred_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
        )
        .bind(transaction_id.as_uuid())
        .bind(account_id.as_uuid())
        .bind(&txn.amount)
        .bind(&Decimal::ZERO)
        .bind(&txn.amount)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        // Update transaction status to posted
        let updated = self
            .update_status_in_tx(&mut tx, transaction_id, "posted", Some(now))
            .await?;

        tx.commit().await?;

        // Mark the idempotency key completed so duplicate requests can replay
        // the already-posted transaction instead of re-running the mutation.
        if let Some(key) = operation_key {
            let _ = self
                .complete_idempotency_key(key, updated.id.as_uuid())
                .await;
        }

        info!("Transaction {} confirmed and posted", updated.reference);
        Ok(updated)
    }

    /// Reverse a posted transaction.
    ///
    /// Creates a compensating reversal transaction whose amounts negate the
    /// original, marks both rows (`reversed_at` on the original, `reversal_of_id`
    /// on the new one), and writes offsetting ledger entries so balances stay
    /// correct without deleting history.
    pub async fn reverse_transaction(
        &self,
        actor_user_id: &str,
        original_id: RecordId,
        reason: Option<&str>,
        admin_override: bool,
        operation_key: Option<&str>,
    ) -> AppResult<Transaction> {
        // Service-level authorization (defense-in-depth) — BEFORE idempotency.
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "finance", "reverse", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot reverse transaction",
            )
        })?;

        // Idempotency: if operation_key provided, check existing.
        if let Some(key) = operation_key {
            let fingerprint = format!("reverse:{}:{}", actor_user_id, original_id);
            if let Some(existing_ref) = self
                .claim_idempotency_key(key, actor_user_id, &fingerprint)
                .await?
            {
                let row = sqlx::query(
                    "SELECT id, reference, user_id, financial_account_id, contact_id, project_id, \\
                     transaction_type, amount, currency, description, description_dari, \\
                     original_message_id, original_text, status, transaction_date, \\
                     shamsi_date_text, confirmation_required, confirmed_at, posted_at, \\
                     reversal_of_id FROM transactions WHERE id = $1",
                )
                .bind(existing_ref)
                .fetch_one(&self.db)
                .await?;
                return Ok(self.row_to_transaction(&row)?);
            }
        }

        let mut tx = self.db.begin().await?;

        let original = self
            .fetch_transaction_for_update(&mut tx, original_id, actor_user_id, admin_override)
            .await?;

        if original.status != "posted" && original.status != "confirmed" {
            return Err(AppError::new(
                ErrorCode::Conflict,
                format!(
                    "Only posted transactions can be reversed; {} is {}",
                    original.reference, original.status
                ),
            ));
        }

        // Guard against double reversal.
        let already: Option<(Uuid,)> =
            sqlx::query_as("SELECT id FROM transactions WHERE reversal_of_id = $1 LIMIT 1")
                .bind(original_id.as_uuid())
                .fetch_optional(&mut *tx)
                .await?;

        if already.is_some() {
            return Err(AppError::new(
                ErrorCode::Conflict,
                format!(
                    "Transaction {} has already been reversed",
                    original.reference
                ),
            ));
        }

        let account_id = original.financial_account_id.ok_or_else(|| {
            AppError::new(
                ErrorCode::ValidationError,
                "Transaction has no financial account",
            )
        })?;

        let now: DateTime<Utc> = Utc::now();
        let reversal_reference = format!(
            "REV-{}",
            Uuid::new_v4()
                .to_string()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric())
                .take(8)
                .collect::<String>()
                .to_uppercase()
        );

        // Insert the compensating reversal entry.
        // transaction_type is 'reversal' (not the original's type) so the row does
        // not count as a second expense/payment in BI totals.
        let row = sqlx::query(
            r#"
            INSERT INTO transactions (reference, user_id, financial_account_id, contact_id,
                                      project_id, transaction_type, amount, currency,
                                      description, description_dari, original_message_id,
                                      original_text, transaction_date, shamsi_date_text,
                                      status, confirmation_required, posted_at, reversal_of_id)
            VALUES ($1, $2, $3, $4, $5, 'reversal', $6, $7, $8, NULL, NULL,
                    $9, $10, NULL, 'posted', FALSE, $11, $12)
            RETURNING id, reference, user_id, financial_account_id, contact_id, project_id,
                      transaction_type, amount, currency, description, description_dari,
                      original_message_id, original_text, status, transaction_date,
                      shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                      reversal_of_id
            "#,
        )
        .bind(&reversal_reference)
        .bind(&original.user_id)
        .bind(account_id.as_uuid())
        .bind(original.contact_id.map(|c| c.as_uuid()))
        .bind(original.project_id.map(|p| p.as_uuid()))
        .bind(&original.amount)
        .bind(original.currency.to_string())
        .bind(
            reason
                .or(Some("Reversal"))
                .map(|r| format!("Reversal of {}: {}", original.reference, r)),
        )
        .bind(original.original_text.as_deref())
        .bind(original.transaction_date)
        .bind(now)
        .bind(original_id.as_uuid())
        .fetch_one(&mut *tx)
        .await?;

        let reversal = self.row_to_transaction(&row)?;

        // Credit-based offsetting ledger entry (mirrors confirm's debit).
        sqlx::query(
            r#"
            INSERT INTO ledger_entries (transaction_id, account_id, debit, credit, balance_after, occurred_at)
            VALUES ($1, $2, $3, $4, $5, $6)
            "#,
        )
        .bind(reversal.id.as_uuid())
        .bind(account_id.as_uuid())
        .bind(&Decimal::ZERO)
        .bind(&original.amount)
        .bind(&-original.amount)
        .bind(&now)
        .execute(&mut *tx)
        .await?;

        // Mark the original as reversed.
        sqlx::query(
            r#"
            UPDATE transactions
            SET status = 'reversed', reversed_at = $2, updated_at = NOW()
            WHERE id = $1
            "#,
        )
        .bind(original_id.as_uuid())
        .bind(now)
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        // Mark the idempotency key completed so duplicate requests can replay
        // the already-posted reversal instead of re-running the mutation.
        if let Some(key) = operation_key {
            let _ = self
                .complete_idempotency_key(key, reversal.id.as_uuid())
                .await;
        }

        info!(
            "Transaction {} reversed by {}",
            original.reference, reversal.reference
        );
        Ok(reversal)
    }

    /// Record an exchange rate.
    pub async fn record_exchange_rate(
        &self,
        actor_user_id: &str,
        from_currency: Currency,
        to_currency: Currency,
        rate: Decimal,
        source: Option<&str>,
        rate_date: NaiveDate,
        direction: &str,
    ) -> AppResult<ExchangeRate> {
        // Service-level authorization (defense-in-depth).
        // Admin operations require the "admin" module to match the command-engine gate.
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "admin", "update", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot record exchange rate",
            )
        })?;

        info!(
            "Recording exchange rate: {} -> {} = {} ({})",
            from_currency, to_currency, rate, direction
        );

        let row = sqlx::query(
            r#"
            INSERT INTO exchange_rates (from_currency, to_currency, rate, source, rate_date, direction)
            VALUES ($1, $2, $3, $4, $5, $6)
            RETURNING id, from_currency, to_currency, rate, source, rate_date, direction
            "#,
        )
        .bind(from_currency.to_string())
        .bind(to_currency.to_string())
        .bind(&rate)
        .bind(source)
        .bind(&rate_date)
        .bind(direction)
        .fetch_one(&self.db)
        .await?;

        Ok(self.row_to_exchange_rate(&row)?)
    }

    /// Create a financial account.
    pub async fn create_account(
        &self,
        actor_user_id: &str,
        name: &str,
        name_dari: Option<&str>,
        account_type: &str,
        currency: Currency,
    ) -> AppResult<FinancialAccount> {
        // Service-level authorization (defense-in-depth).
        // Admin operations require the "admin" module to match the command-engine gate.
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "admin", "create", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot create account",
            )
        })?;

        let row = sqlx::query(
            r#"
            INSERT INTO financial_accounts (name, name_dari, account_type, currency, is_active)
            VALUES ($1, $2, $3, $4, TRUE)
            RETURNING id, name, name_dari, account_type, currency, is_active
            "#,
        )
        .bind(name)
        .bind(name_dari)
        .bind(account_type)
        .bind(currency.to_string())
        .fetch_one(&self.db)
        .await?;

        Ok(self.row_to_financial_account(&row)?)
    }

    /// Find the first active financial account in the given currency.
    pub async fn find_account_by_currency(
        &self,
        currency: Currency,
    ) -> AppResult<Option<FinancialAccount>> {
        let row = sqlx::query(
            r#"
            SELECT id, name, name_dari, account_type, currency, is_active
            FROM financial_accounts
            WHERE is_active = TRUE AND currency = $1
            ORDER BY created_at
            LIMIT 1
            "#,
        )
        .bind(currency.to_string())
        .fetch_optional(&self.db)
        .await?;

        Ok(row.map(|r| self.row_to_financial_account(&r)).transpose()?)
    }

    /// Fetch the most recent draft transaction for a user (used to resume a
    /// pending confirmation after a restart). Returns None when there is no draft.
    pub async fn find_latest_draft(&self, user_id: &str) -> AppResult<Option<Transaction>> {
        let row = sqlx::query(
            r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id
            FROM transactions
            WHERE user_id = $1 AND status = 'draft'
            ORDER BY created_at DESC
            LIMIT 1
            "#,
        )
        .bind(user_id)
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(r) => Ok(Some(self.row_to_transaction(&r)?)),
            None => Ok(None),
        }
    }

    /// Fetch recent draft transactions for one user, newest first.
    /// The query is explicitly user-scoped and bounded for ambiguity checks.
    pub async fn find_recent_drafts(
        &self,
        user_id: &str,
        limit: i64,
    ) -> AppResult<Vec<(Transaction, DateTime<Utc>)>> {
        let rows = sqlx::query(
            r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id, created_at
            FROM transactions
            WHERE user_id = $1 AND status = 'draft'
            ORDER BY created_at DESC
            LIMIT $2
            "#,
        )
        .bind(user_id)
        .bind(limit.clamp(1, 100))
        .fetch_all(&self.db)
        .await?;
        let mut drafts = Vec::with_capacity(rows.len());
        for row in &rows {
            let transaction = self.row_to_transaction(row)?;
            let created_at = row.try_get("created_at")?;
            drafts.push((transaction, created_at));
        }
        Ok(drafts)
    }

    /// Fetch a specific draft transaction by id, scoped to the owning user.
    /// Returns None if it is missing or no longer in draft status.
    pub async fn find_draft_by_id(
        &self,
        user_id: &str,
        transaction_id: RecordId,
    ) -> AppResult<Option<Transaction>> {
        let row = sqlx::query(
            r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id
            FROM transactions
            WHERE user_id = $1 AND id = $2 AND status = 'draft'
            "#,
        )
        .bind(user_id)
        .bind(transaction_id.as_uuid())
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(r) => Ok(Some(self.row_to_transaction(&r)?)),
            None => Ok(None),
        }
    }

    /// Fetch any transaction by its reference string (e.g. "TXN-12345"), scoped to a user.
    pub async fn find_by_reference(
        &self,
        user_id: &str,
        reference: &str,
    ) -> AppResult<Option<Transaction>> {
        let row = sqlx::query(
            r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id
            FROM transactions
            WHERE user_id = $1 AND UPPER(reference) = UPPER($2)
            "#,
        )
        .bind(user_id)
        .bind(reference)
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(r) => Ok(Some(self.row_to_transaction(&r)?)),
            None => Ok(None),
        }
    }

    /// Fetch the most recent posted transaction for a user (used when a reversal
    /// request names no reference, e.g. "reverse the last payment").
    pub async fn find_latest_posted(&self, user_id: &str) -> AppResult<Option<Transaction>> {
        let row = sqlx::query(
            r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id
            FROM transactions
            WHERE user_id = $1 AND status = 'posted' AND reversal_of_id IS NULL
            ORDER BY posted_at DESC NULLS LAST, created_at DESC
            LIMIT 1
            "#,
        )
        .bind(user_id)
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(r) => Ok(Some(self.row_to_transaction(&r)?)),
            None => Ok(None),
        }
    }

    /// Mark a draft transaction as cancelled so it disappears from the pending set
    /// without writing ledger entries.
    pub async fn cancel_draft(
        &self,
        user_id: &str,
        transaction_id: RecordId,
    ) -> AppResult<Transaction> {
        // Service-level authorization (defense-in-depth).
        let role = yakassist_core::authz::resolve_role(&self.db, user_id).await;
        yakassist_core::authz::require(role, "finance", "cancel", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot cancel draft",
            )
        })?;

        let row = sqlx::query(
            r#"
            UPDATE transactions
            SET status = 'cancelled', updated_at = NOW()
            WHERE user_id = $1 AND id = $2 AND status = 'draft'
            RETURNING id, reference, user_id, financial_account_id, contact_id, project_id,
                      transaction_type, amount, currency, description, description_dari,
                      original_message_id, original_text, status, transaction_date,
                      shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                      reversal_of_id
            "#,
        )
        .bind(user_id)
        .bind(transaction_id.as_uuid())
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(r) => self.row_to_transaction(&r),
            None => Err(AppError::new(
                ErrorCode::NotFound,
                "No matching draft transaction to cancel",
            )),
        }
    }

    // ---- business intelligence read-only queries ----

    /// Total expenses for a given date, grouped by currency. Only confirmed/posted
    /// transactions are counted; drafts, cancelled and reversed are excluded.
    pub async fn daily_expenses(
        &self,
        user_id: &str,
        date: chrono::NaiveDate,
    ) -> AppResult<Vec<ExpenseTotal>> {
        let rows = sqlx::query(
            r#"
            SELECT currency, SUM(amount) AS total, COUNT(*) AS count
            FROM transactions
            WHERE user_id = $1
              AND transaction_type = 'expense'
              AND status IN ('confirmed', 'posted')
              AND transaction_date = $2
            GROUP BY currency
            ORDER BY currency
            "#,
        )
        .bind(user_id)
        .bind(date)
        .fetch_all(&self.db)
        .await?;

        Ok(rows
            .iter()
            .map(|r| ExpenseTotal {
                currency: Currency::from_str(
                    &r.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
                total: r
                    .try_get::<Option<rust_decimal::Decimal>, _>("total")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                count: r
                    .try_get::<Option<i64>, _>("count")
                    .unwrap_or(None)
                    .unwrap_or(0) as i32,
            })
            .collect())
    }

    /// Total expenses for a given month (year, month), grouped by currency.
    pub async fn monthly_expenses(
        &self,
        user_id: &str,
        year: i32,
        month: u32,
    ) -> AppResult<Vec<ExpenseTotal>> {
        let rows = sqlx::query(
            r#"
            SELECT currency, SUM(amount) AS total, COUNT(*) AS count
            FROM transactions
            WHERE user_id = $1
              AND transaction_type = 'expense'
              AND status IN ('confirmed', 'posted')
              AND EXTRACT(YEAR FROM transaction_date) = $2
              AND EXTRACT(MONTH FROM transaction_date) = $3
            GROUP BY currency
            ORDER BY currency
            "#,
        )
        .bind(user_id)
        .bind(year)
        .bind(month as i32)
        .fetch_all(&self.db)
        .await?;

        Ok(rows
            .iter()
            .map(|r| ExpenseTotal {
                currency: Currency::from_str(
                    &r.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
                total: r
                    .try_get::<Option<rust_decimal::Decimal>, _>("total")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                count: r
                    .try_get::<Option<i64>, _>("count")
                    .unwrap_or(None)
                    .unwrap_or(0) as i32,
            })
            .collect())
    }

    /// Expenses grouped by description (category proxy) for a date range.
    pub async fn expenses_by_category(
        &self,
        user_id: &str,
        from_date: chrono::NaiveDate,
        to_date: chrono::NaiveDate,
    ) -> AppResult<Vec<CategoryExpense>> {
        let rows = sqlx::query(
            r#"
            SELECT description AS category, currency, SUM(amount) AS total, COUNT(*) AS count
            FROM transactions
            WHERE user_id = $1
              AND transaction_type = 'expense'
              AND status IN ('confirmed', 'posted')
              AND transaction_date BETWEEN $2 AND $3
            GROUP BY description, currency
            ORDER BY total DESC
            "#,
        )
        .bind(user_id)
        .bind(from_date)
        .bind(to_date)
        .fetch_all(&self.db)
        .await?;

        Ok(rows
            .iter()
            .map(|r| CategoryExpense {
                category: r
                    .try_get::<Option<String>, _>("category")
                    .unwrap_or_default()
                    .unwrap_or_default(),
                currency: Currency::from_str(
                    &r.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
                total: r
                    .try_get::<Option<rust_decimal::Decimal>, _>("total")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                count: r
                    .try_get::<Option<i64>, _>("count")
                    .unwrap_or(None)
                    .unwrap_or(0) as i32,
            })
            .collect())
    }

    /// Total salary paid to a given employee (contact) across all time.
    pub async fn employee_salary_paid(
        &self,
        user_id: &str,
        contact_id: Uuid,
    ) -> AppResult<Decimal> {
        let row = sqlx::query(
            r#"
            SELECT COALESCE(SUM(amount), 0) AS total, MAX(currency) AS currency
            FROM transactions
            WHERE user_id = $1
              AND transaction_type = 'salary'
              AND contact_id = $2
              AND status IN ('confirmed', 'posted')
            "#,
        )
        .bind(user_id)
        .bind(contact_id)
        .fetch_one(&self.db)
        .await?;

        Ok(row
            .try_get::<Option<rust_decimal::Decimal>, _>("total")
            .unwrap_or(None)
            .unwrap_or_default())
    }

    /// Total amount owed to a contractor (expense transactions not yet posted).
    pub async fn contractor_outstanding(
        &self,
        user_id: &str,
        contact_id: Uuid,
    ) -> AppResult<Decimal> {
        let row = sqlx::query(
            r#"
            SELECT COALESCE(SUM(amount), 0) AS total
            FROM transactions
            WHERE user_id = $1
              AND contact_id = $2
              AND status IN ('draft', 'pending_confirmation')
            "#,
        )
        .bind(user_id)
        .bind(contact_id)
        .fetch_one(&self.db)
        .await?;

        Ok(row
            .try_get::<Option<rust_decimal::Decimal>, _>("total")
            .unwrap_or(None)
            .unwrap_or_default())
    }

    /// Current stock level for an inventory item.
    pub async fn inventory_stock(&self, item_id: Uuid) -> AppResult<InventoryStock> {
        let row = sqlx::query(
            r#"
            SELECT name, current_stock, unit, unit_cost, currency, min_stock_level
            FROM inventory_items
            WHERE id = $1
            "#,
        )
        .bind(item_id)
        .fetch_one(&self.db)
        .await?;

        Ok(InventoryStock {
            name: row.try_get("name")?,
            current_stock: row.try_get("current_stock")?,
            unit: row.try_get("unit")?,
            unit_cost: row.try_get("unit_cost")?,
            currency: Currency::from_str(&row.try_get::<String, _>("currency").unwrap_or_default())
                .unwrap_or(Currency::AFN),
            min_stock_level: row.try_get("min_stock_level")?,
        })
    }

    /// Inventory items running at or below minimum stock level.
    pub async fn low_inventory(&self) -> AppResult<Vec<InventoryStock>> {
        let rows = sqlx::query(
            r#"
            SELECT name, current_stock, unit, unit_cost, currency, min_stock_level
            FROM inventory_items
            WHERE current_stock <= min_stock_level
            ORDER BY name
            "#,
        )
        .fetch_all(&self.db)
        .await?;

        rows.iter()
            .map(|r| -> AppResult<InventoryStock> {
                Ok(InventoryStock {
                    name: r.try_get("name")?,
                    current_stock: r.try_get("current_stock")?,
                    unit: r.try_get("unit")?,
                    unit_cost: r.try_get("unit_cost")?,
                    currency: Currency::from_str(
                        &r.try_get::<String, _>("currency").unwrap_or_default(),
                    )
                    .unwrap_or(Currency::AFN),
                    min_stock_level: r.try_get("min_stock_level")?,
                })
            })
            .collect::<AppResult<Vec<_>>>()
    }

    /// List inventory items with optional search/category/low-stock filters.
    /// Items are scoped to the user but global rows (`user_id IS NULL`) remain
    /// visible.
    pub async fn list_inventory(
        &self,
        user_id: &str,
        filter: &InventoryFilter,
    ) -> AppResult<Vec<InventoryItem>> {
        let search = filter.search.as_deref().filter(|s| !s.trim().is_empty());
        let category = filter.category.as_deref().filter(|s| !s.trim().is_empty());
        let limit = filter.limit.clamp(1, 100);
        let offset = filter.offset.max(0);

        let rows = sqlx::query(
            r#"
            SELECT id, name, name_dari, category, unit, current_stock,
                   min_stock_level, unit_cost, selling_price, currency, status
            FROM inventory_items
            WHERE status = 'active'
              AND (user_id = $1 OR user_id IS NULL)
              AND ($2::text IS NULL OR name ILIKE '%' || $2 || '%'
                    OR name_dari ILIKE '%' || $2 || '%'
                    OR category ILIKE '%' || $2 || '%')
              AND ($3::text IS NULL OR category ILIKE '%' || $3 || '%')
              AND ($4::bool IS NOT TRUE OR current_stock <= min_stock_level)
            ORDER BY name ASC
            LIMIT $5 OFFSET $6
            "#,
        )
        .bind(user_id)
        .bind(search)
        .bind(category)
        .bind(filter.low_stock_only)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.db)
        .await?;

        rows.iter()
            .map(|row| self.row_to_inventory_item(row))
            .collect()
    }

    /// Aggregate inventory counts and stock value for a filter.
    pub async fn inventory_summary(
        &self,
        user_id: &str,
        filter: &InventoryFilter,
    ) -> AppResult<InventorySummary> {
        let search = filter.search.as_deref().filter(|s| !s.trim().is_empty());
        let category = filter.category.as_deref().filter(|s| !s.trim().is_empty());

        let row = sqlx::query(
            r#"
            SELECT COUNT(*) AS item_count,
                   COUNT(*) FILTER (WHERE current_stock <= min_stock_level) AS low_stock_count
            FROM inventory_items
            WHERE status = 'active'
              AND (user_id = $1 OR user_id IS NULL)
              AND ($2::text IS NULL OR name ILIKE '%' || $2 || '%'
                    OR name_dari ILIKE '%' || $2 || '%'
                    OR category ILIKE '%' || $2 || '%')
              AND ($3::text IS NULL OR category ILIKE '%' || $3 || '%')
            "#,
        )
        .bind(user_id)
        .bind(search)
        .bind(category)
        .fetch_one(&self.db)
        .await?;

        let value_rows = sqlx::query(
            r#"
            SELECT currency,
                   COALESCE(SUM(current_stock * COALESCE(unit_cost, 0)), 0) AS total,
                   COUNT(*) AS count
            FROM inventory_items
            WHERE status = 'active'
              AND (user_id = $1 OR user_id IS NULL)
              AND ($2::text IS NULL OR name ILIKE '%' || $2 || '%'
                    OR name_dari ILIKE '%' || $2 || '%'
                    OR category ILIKE '%' || $2 || '%')
              AND ($3::text IS NULL OR category ILIKE '%' || $3 || '%')
            GROUP BY currency
            ORDER BY currency
            "#,
        )
        .bind(user_id)
        .bind(search)
        .bind(category)
        .fetch_all(&self.db)
        .await?;

        let mut value_by_currency = Vec::with_capacity(value_rows.len());
        for value_row in value_rows {
            value_by_currency.push(ExpenseTotal {
                currency: Currency::from_str(
                    &value_row
                        .try_get::<String, _>("currency")
                        .unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
                total: value_row
                    .try_get::<Option<Decimal>, _>("total")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                count: value_row
                    .try_get::<Option<i64>, _>("count")
                    .unwrap_or(None)
                    .unwrap_or(0) as i32,
            });
        }

        Ok(InventorySummary {
            item_count: row
                .try_get::<Option<i64>, _>("item_count")
                .unwrap_or(None)
                .unwrap_or(0),
            low_stock_count: row
                .try_get::<Option<i64>, _>("low_stock_count")
                .unwrap_or(None)
                .unwrap_or(0),
            value_by_currency,
        })
    }

    /// Create a new inventory item. Duplicate names must be resolved by the
    /// caller (merge/add-to-existing) before calling this.
    ///
    /// When `initial_stock` is greater than zero an `opening` movement is
    /// recorded in the same transaction so the balance is always auditable.
    pub async fn create_inventory_item(
        &self,
        actor_user_id: &str,
        input: CreateInventoryItem,
    ) -> AppResult<InventoryItem> {
        // Service-level authorization (defense-in-depth).
        // Use the TRUSTED actor identity, not input.user_id (which may be
        // AI-supplied).
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "inventory", "create", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot create inventory item",
            )
        })?;

        let trusted_user_id = actor_user_id.to_string();

        let mut tx = self.db.begin().await?;
        let row = sqlx::query(
            r#"
            INSERT INTO inventory_items
                (name, name_dari, category, unit, current_stock, min_stock_level,
                 unit_cost, selling_price, currency, status, user_id, created_via)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 'active', $10, 'telegram')
            RETURNING id, name, name_dari, category, unit, current_stock,
                      min_stock_level, unit_cost, selling_price, currency, status
            "#,
        )
        .bind(&input.name)
        .bind(&input.name_dari)
        .bind(&input.category)
        .bind(&input.unit)
        .bind(input.initial_stock)
        .bind(input.min_stock_level)
        .bind(input.unit_cost)
        .bind(input.selling_price)
        .bind(input.currency.to_string())
        .bind(&trusted_user_id)
        .fetch_one(&mut *tx)
        .await?;

        let item = self.row_to_inventory_item(&row)?;

        if item.current_stock > Decimal::ZERO {
            // A labeled lot total is stored directly. Otherwise derive the
            // total from a per-unit cost. Never divide a lot total to invent
            // a per-unit cost.
            let total_cost = input
                .total_cost
                .or_else(|| input.unit_cost.map(|c| c * item.current_stock));
            sqlx::query(
                r#"
                INSERT INTO inventory_movements
                    (inventory_item_id, movement_type, transaction_type, quantity,
                     unit_cost, total_cost, currency, reference, notes,
                     created_by_user, transaction_date, created_at)
                VALUES ($1, 'opening', 'opening', $2, $3, $4, $5, NULL,
                        'opening stock', $6, NOW(), NOW())
                "#,
            )
            .bind(item.id.as_uuid())
            .bind(item.current_stock)
            .bind(input.unit_cost)
            .bind(total_cost)
            .bind(item.currency.to_string())
            .bind(&trusted_user_id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(item)
    }

    /// Find an active inventory item by exact (case-insensitive) or prefix name.
    pub async fn find_inventory_by_name(
        &self,
        user_id: &str,
        name: &str,
    ) -> AppResult<Option<InventoryItem>> {
        let needle = name.trim();
        if needle.is_empty() {
            return Ok(None);
        }
        let row = sqlx::query(
            r#"
            SELECT id, name, name_dari, category, unit, current_stock,
                   min_stock_level, unit_cost, selling_price, currency, status
            FROM inventory_items
            WHERE status = 'active'
              AND (user_id = $1 OR user_id IS NULL)
              AND (LOWER(name) = LOWER($2) OR LOWER(name_dari) = LOWER($2))
            ORDER BY name ASC
            LIMIT 1
            "#,
        )
        .bind(user_id)
        .bind(needle)
        .fetch_optional(&self.db)
        .await?;

        match row {
            Some(row) => Ok(Some(self.row_to_inventory_item(&row)?)),
            None => {
                let row = sqlx::query(
                    r#"
                    SELECT id, name, name_dari, category, unit, current_stock,
                           min_stock_level, unit_cost, selling_price, currency, status
                    FROM inventory_items
                    WHERE status = 'active'
                      AND (user_id = $1 OR user_id IS NULL)
                      AND (name ILIKE $2 || '%' OR name_dari ILIKE $2 || '%')
                    ORDER BY name ASC
                    LIMIT 1
                    "#,
                )
                .bind(user_id)
                .bind(needle)
                .fetch_optional(&self.db)
                .await?;
                row.as_ref()
                    .map(|row| self.row_to_inventory_item(row))
                    .transpose()
            }
        }
    }

    /// Find an active inventory item by id.
    pub async fn find_inventory_by_id(
        &self,
        user_id: &str,
        item_id: RecordId,
    ) -> AppResult<Option<InventoryItem>> {
        let row = sqlx::query(
            r#"
            SELECT id, name, name_dari, category, unit, current_stock,
                   min_stock_level, unit_cost, selling_price, currency, status
            FROM inventory_items
            WHERE id = $1 AND (user_id = $2 OR user_id IS NULL)
            "#,
        )
        .bind(item_id.as_uuid())
        .bind(user_id)
        .fetch_optional(&self.db)
        .await?;

        row.as_ref()
            .map(|row| self.row_to_inventory_item(row))
            .transpose()
    }

    /// Update an item's optional cost / selling price without moving stock.
    ///
    /// Prices are metadata, not a stock movement, so no `inventory_movements`
    /// row is written. `None` leaves the existing column untouched; this lets
    /// a caller set only the value the user supplied. The update is scoped to
    /// the trusted owner (`user_id`); legacy shared rows (`user_id IS NULL`)
    /// are deliberately not writable here.
    pub async fn update_inventory_prices(
        &self,
        actor_user_id: &str,
        item_id: RecordId,
        unit_cost: Option<Decimal>,
        selling_price: Option<Decimal>,
    ) -> AppResult<InventoryItem> {
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "inventory", "adjust", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot update inventory prices",
            )
        })?;

        if unit_cost.is_some_and(|v| v < Decimal::ZERO)
            || selling_price.is_some_and(|v| v < Decimal::ZERO)
        {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                "inventory prices cannot be negative",
            ));
        }

        let row = sqlx::query(
            r#"
            UPDATE inventory_items
            SET unit_cost = COALESCE($3, unit_cost),
                selling_price = COALESCE($4, selling_price),
                updated_at = NOW()
            WHERE id = $1 AND user_id = $2 AND status = 'active'
            RETURNING id, name, name_dari, category, unit, current_stock,
                      min_stock_level, unit_cost, selling_price, currency, status
            "#,
        )
        .bind(item_id.as_uuid())
        .bind(actor_user_id)
        .bind(unit_cost)
        .bind(selling_price)
        .fetch_optional(&self.db)
        .await?
        .ok_or_else(|| {
            AppError::new(
                ErrorCode::NotFound,
                "inventory item not found for this user",
            )
        })?;

        self.row_to_inventory_item(&row)
    }

    /// List archived inventory items (newest name order). Used to resolve
    /// positional references for restore commands against the archived list.
    pub async fn list_archived_inventory(
        &self,
        user_id: &str,
        limit: i64,
    ) -> AppResult<Vec<InventoryItem>> {
        let limit = limit.clamp(1, 100);
        let rows = sqlx::query(
            r#"
            SELECT id, name, name_dari, category, unit, current_stock,
                   min_stock_level, unit_cost, selling_price, currency, status
            FROM inventory_items
            WHERE status = 'archived'
              AND (user_id = $1 OR user_id IS NULL)
            ORDER BY name ASC
            LIMIT $2
            "#,
        )
        .bind(user_id)
        .bind(limit)
        .fetch_all(&self.db)
        .await?;

        rows.iter()
            .map(|row| self.row_to_inventory_item(row))
            .collect()
    }

    /// Count the movement rows attached to an item. Used to decide whether a
    /// physical delete is safe: any history means the item must be archived.
    pub async fn inventory_movement_count(&self, item_id: RecordId) -> AppResult<i64> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inventory_movements WHERE inventory_item_id = $1",
        )
        .bind(item_id.as_uuid())
        .fetch_one(&self.db)
        .await?;
        Ok(count)
    }

    /// Archive an item (soft delete). History is preserved because no row is
    /// removed and no movement is touched. An item that still holds stock is
    /// refused: quantity must be issued, sold or adjusted to zero first.
    pub async fn archive_inventory_item(
        &self,
        actor_user_id: &str,
        item_id: RecordId,
    ) -> AppResult<InventoryItem> {
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "inventory", "update", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot archive inventory",
            )
        })?;

        let item = self
            .find_inventory_by_id(actor_user_id, item_id)
            .await?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "inventory item not found"))?;

        if item.status == "archived" {
            return Ok(item);
        }
        if item.current_stock > Decimal::ZERO {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                format!(
                    "cannot archive '{}': it still has {} {} in stock",
                    item.name, item.current_stock, item.unit
                ),
            ));
        }

        let row = sqlx::query(
            r#"
            UPDATE inventory_items
            SET status = 'archived', updated_at = NOW()
            WHERE id = $1 AND user_id = $2 AND status = 'active'
            RETURNING id, name, name_dari, category, unit, current_stock,
                      min_stock_level, unit_cost, selling_price, currency, status
            "#,
        )
        .bind(item_id.as_uuid())
        .bind(actor_user_id)
        .fetch_optional(&self.db)
        .await?
        .ok_or_else(|| AppError::new(ErrorCode::NotFound, "inventory item not found"))?;

        self.row_to_inventory_item(&row)
    }

    /// Restore an archived item to the active list. History is untouched.
    pub async fn restore_inventory_item(
        &self,
        actor_user_id: &str,
        item_id: RecordId,
    ) -> AppResult<InventoryItem> {
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "inventory", "update", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot restore inventory",
            )
        })?;

        let item = self
            .find_inventory_by_id(actor_user_id, item_id)
            .await?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "inventory item not found"))?;

        if item.status == "active" {
            return Ok(item);
        }

        let row = sqlx::query(
            r#"
            UPDATE inventory_items
            SET status = 'active', updated_at = NOW()
            WHERE id = $1 AND user_id = $2 AND status = 'archived'
            RETURNING id, name, name_dari, category, unit, current_stock,
                      min_stock_level, unit_cost, selling_price, currency, status
            "#,
        )
        .bind(item_id.as_uuid())
        .bind(actor_user_id)
        .fetch_optional(&self.db)
        .await?
        .ok_or_else(|| AppError::new(ErrorCode::NotFound, "archived item not found"))?;

        self.row_to_inventory_item(&row)
    }

    /// Physically delete an item only when it is safe: it must hold no stock
    /// and have no movement history. When history exists the caller must
    /// archive instead, so a transaction is never cascade-deleted.
    pub async fn delete_inventory_item(
        &self,
        actor_user_id: &str,
        item_id: RecordId,
    ) -> AppResult<InventoryItem> {
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        yakassist_core::authz::require(role, "inventory", "delete", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot delete inventory",
            )
        })?;

        let item = self
            .find_inventory_by_id(actor_user_id, item_id)
            .await?
            .ok_or_else(|| AppError::new(ErrorCode::NotFound, "inventory item not found"))?;

        if item.current_stock > Decimal::ZERO {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                format!(
                    "cannot delete '{}': it still has {} {} in stock",
                    item.name, item.current_stock, item.unit
                ),
            ));
        }

        let history: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM inventory_movements WHERE inventory_item_id = $1",
        )
        .bind(item_id.as_uuid())
        .fetch_one(&self.db)
        .await?;
        if history > 0 {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                format!(
                    "cannot delete '{}': it has {} movement record(s); archive it instead",
                    item.name, history
                ),
            ));
        }

        let result = sqlx::query("DELETE FROM inventory_items WHERE id = $1 AND user_id = $2")
            .bind(item_id.as_uuid())
            .bind(actor_user_id)
            .execute(&self.db)
            .await?;
        if result.rows_affected() == 0 {
            return Err(AppError::new(ErrorCode::NotFound, "inventory item not found"));
        }
        Ok(item)
    }

    /// Apply a signed stock delta to an item and record an auditable movement.
    ///
    /// An outflow that would take stock below zero is rejected (never silently
    /// clamped). The legacy wrapper records both directions as `adjustment`;
    /// callers that know the business meaning should call
    /// [`Self::record_inventory_transaction`] with a specific
    /// [`StockTransactionType`].
    pub async fn adjust_inventory_stock(
        &self,
        user_id: &str,
        item_id: RecordId,
        delta: Decimal,
        notes: &str,
    ) -> AppResult<InventoryItem> {
        // Service-level authorization (defense-in-depth).
        let role = yakassist_core::authz::resolve_role(&self.db, user_id).await;
        yakassist_core::authz::require(role, "inventory", "adjust", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot adjust inventory",
            )
        })?;

        self.record_inventory_transaction(
            user_id,
            StockTransaction {
                user_id: user_id.to_string(),
                item_id,
                transaction_type: StockTransactionType::Adjustment,
                quantity: delta,
                unit_cost: None,
                currency: None,
                reference: None,
                notes: Some(notes.to_string()),
                occurred_at: None,
                allow_negative: false,
            },
        )
        .await
    }

    /// Record a typed, auditable stock transaction (opening/purchase/issue/
    /// sale/adjustment/return).
    ///
    /// Runs in a single database transaction: the item row is locked, the new
    /// balance is validated, the item is updated, and the movement is written.
    /// If any step fails nothing is changed. For inflows that carry a unit
    /// cost the item's unit cost is updated using a weighted average.
    pub async fn record_inventory_transaction(
        &self,
        actor_user_id: &str,
        t: StockTransaction,
    ) -> AppResult<InventoryItem> {
        // Service-level authorization (defense-in-depth).
        // Use the TRUSTED actor identity, not t.user_id (which may be
        // AI-supplied).
        let role = yakassist_core::authz::resolve_role(&self.db, actor_user_id).await;
        let action = match t.transaction_type {
            crate::models::StockTransactionType::Sale => "sale",
            crate::models::StockTransactionType::Purchase => "purchase",
            crate::models::StockTransactionType::Adjustment => "adjust",
            // Issuing stock is a controlled stock-out, exactly like a manual
            // downward adjustment. Mapping it to `adjust` preserves the
            // effective RBAC (Operator/Accountant/Admin may adjust; ReadOnly
            // may not). The `_ => "create"` arm would silently change it.
            crate::models::StockTransactionType::Issue => "adjust",
            _ => "create",
        };
        yakassist_core::authz::require(role, "inventory", action, true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot record stock transaction",
            )
        })?;

        let trusted_user_id = actor_user_id.to_string();

        // Override user_id in the transaction payload with trusted identity.
        let mut t = t;
        t.user_id = trusted_user_id;

        let mut tx = self.db.begin().await?;

        let current: Option<(Decimal, Option<Decimal>, String)> = sqlx::query_as(
            "SELECT current_stock, unit_cost, currency FROM inventory_items \
             WHERE id = $1 AND (user_id = $2 OR user_id IS NULL) FOR UPDATE",
        )
        .bind(t.item_id.as_uuid())
        .bind(&t.user_id)
        .fetch_optional(&mut *tx)
        .await?;

        let Some((current_stock, current_cost, current_currency)) = current else {
            return Err(AppError::new(
                ErrorCode::NotFound,
                "inventory item not found",
            ));
        };

        let new_stock = current_stock + t.quantity;
        if new_stock < Decimal::ZERO && !t.allow_negative {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                format!(
                    "insufficient stock: {} on hand, {} requested",
                    current_stock,
                    t.quantity.abs()
                ),
            ));
        }

        // Weighted-average unit cost on inflows that carry a cost.
        let mut new_unit_cost = current_cost;
        if t.quantity > Decimal::ZERO {
            if let Some(cost) = t.unit_cost {
                new_unit_cost = Some(match (current_stock > Decimal::ZERO, current_cost) {
                    (true, Some(old)) => {
                        let total_qty = current_stock + t.quantity;
                        if total_qty > Decimal::ZERO {
                            ((old * current_stock) + (cost * t.quantity))
                                .checked_div(total_qty)
                                .map(|v| v.round_dp(4))
                                .unwrap_or(cost)
                        } else {
                            cost
                        }
                    }
                    _ => cost,
                });
            }
        }

        sqlx::query(
            "UPDATE inventory_items SET current_stock = $2, unit_cost = $3, updated_at = NOW() \
             WHERE id = $1",
        )
        .bind(t.item_id.as_uuid())
        .bind(new_stock)
        .bind(new_unit_cost)
        .execute(&mut *tx)
        .await?;

        if !t.quantity.is_zero() {
            let movement_type = t.transaction_type.as_str();
            let total_cost = t.unit_cost.map(|c| c * t.quantity.abs());
            let currency = t
                .currency
                .or_else(|| Currency::from_str(&current_currency).ok())
                .unwrap_or(Currency::AFN);
            sqlx::query(
                r#"
                INSERT INTO inventory_movements
                    (inventory_item_id, movement_type, transaction_type, quantity,
                     unit_cost, total_cost, currency, reference, notes,
                     created_by_user, transaction_date, created_at)
                VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, COALESCE($11, NOW()), NOW())
                "#,
            )
            .bind(t.item_id.as_uuid())
            .bind(movement_type)
            .bind(movement_type)
            .bind(t.quantity.abs())
            .bind(t.unit_cost)
            .bind(total_cost)
            .bind(currency.to_string())
            .bind(&t.reference)
            .bind(&t.notes)
            .bind(&t.user_id)
            .bind(t.occurred_at)
            .execute(&mut *tx)
            .await?;
        }

        let row = sqlx::query(
            r#"
            SELECT id, name, name_dari, category, unit, current_stock,
                   min_stock_level, unit_cost, selling_price, currency, status
            FROM inventory_items
            WHERE id = $1
            "#,
        )
        .bind(t.item_id.as_uuid())
        .fetch_one(&mut *tx)
        .await?;

        let item = self.row_to_inventory_item(&row)?;
        tx.commit().await?;
        Ok(item)
    }

    /// Record a purchase: adds stock and updates the weighted-average unit
    /// cost. Rejects a non-positive quantity.
    pub async fn record_inventory_purchase(
        &self,
        user_id: &str,
        item_id: RecordId,
        quantity: Decimal,
        unit_cost: Decimal,
        currency: Option<Currency>,
        reference: Option<String>,
        notes: Option<String>,
    ) -> AppResult<InventoryItem> {
        // Service-level authorization (defense-in-depth).
        let role = yakassist_core::authz::resolve_role(&self.db, user_id).await;
        yakassist_core::authz::require(role, "inventory", "purchase", true).map_err(|_| {
            AppError::new(
                ErrorCode::PermissionDenied,
                "permission denied: cannot record purchase",
            )
        })?;

        if quantity <= Decimal::ZERO {
            return Err(AppError::new(
                ErrorCode::ValidationError,
                "purchase quantity must be positive",
            ));
        }
        self.record_inventory_transaction(
            user_id,
            StockTransaction {
                user_id: user_id.to_string(),
                item_id,
                transaction_type: StockTransactionType::Purchase,
                quantity,
                unit_cost: Some(unit_cost),
                currency,
                reference,
                notes,
                occurred_at: None,
                allow_negative: false,
            },
        )
        .await
    }

    /// Read the auditable movement history for one item (most recent first).
    pub async fn list_inventory_movements(
        &self,
        user_id: &str,
        item_id: RecordId,
    ) -> AppResult<Vec<InventoryMovementRecord>> {
        let rows = sqlx::query(
            r#"
            SELECT m.id, m.inventory_item_id, m.movement_type,
                   COALESCE(m.transaction_type, m.movement_type) AS transaction_type,
                   m.quantity, m.unit_cost, m.total_cost,
                   COALESCE(m.currency, 'AFN') AS currency,
                   COALESCE(m.transaction_date, m.created_at) AS transaction_date,
                   m.reference, m.notes, m.created_by_user, m.created_at
            FROM inventory_movements m
            JOIN inventory_items i ON i.id = m.inventory_item_id
            WHERE m.inventory_item_id = $1
              AND (i.user_id = $2 OR i.user_id IS NULL)
            ORDER BY COALESCE(m.transaction_date, m.created_at) DESC, m.id DESC
            "#,
        )
        .bind(item_id.as_uuid())
        .bind(user_id)
        .fetch_all(&self.db)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(InventoryMovementRecord {
                id: RecordId::from_uuid(row.try_get("id")?),
                inventory_item_id: RecordId::from_uuid(row.try_get("inventory_item_id")?),
                movement_type: row.try_get("movement_type")?,
                transaction_type: row.try_get("transaction_type")?,
                quantity: row.try_get("quantity")?,
                unit_cost: row.try_get("unit_cost").ok(),
                total_cost: row.try_get("total_cost").ok(),
                currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                    .unwrap_or(Currency::AFN),
                transaction_date: row.try_get("transaction_date")?,
                reference: row.try_get("reference").ok(),
                notes: row.try_get("notes").ok(),
                created_by_user: row.try_get("created_by_user").ok(),
                created_at: row.try_get("created_at")?,
            });
        }
        Ok(out)
    }

    /// Sales report for a user: quantity sold and revenue, grouped by item and
    /// currency, optionally filtered by item name and an end-exclusive date
    /// range. Only `sale` movements count; issues and adjustments never do.
    pub async fn inventory_sales_report(
        &self,
        user_id: &str,
        item_name: Option<&str>,
        from: Option<NaiveDate>,
        to: Option<NaiveDate>,
    ) -> AppResult<InventorySalesReport> {
        let search = item_name.filter(|s| !s.trim().is_empty());
        let rows = sqlx::query(
            r#"
            SELECT i.name,
                   i.unit,
                   COALESCE(SUM(m.quantity), 0) AS quantity,
                   COALESCE(SUM(m.total_cost), 0) AS revenue,
                   COALESCE(m.currency, 'AFN') AS currency
            FROM inventory_movements m
            JOIN inventory_items i ON i.id = m.inventory_item_id
            WHERE i.user_id = $1
              AND COALESCE(m.transaction_type, m.movement_type) = 'sale'
              AND ($2::text IS NULL OR i.name ILIKE '%' || $2 || '%'
                    OR COALESCE(i.name_dari, '') ILIKE '%' || $2 || '%')
              AND ($3::date IS NULL OR COALESCE(m.transaction_date, m.created_at) >= $3)
              AND ($4::date IS NULL OR COALESCE(m.transaction_date, m.created_at) < $4)
            GROUP BY i.name, i.unit, COALESCE(m.currency, 'AFN')
            ORDER BY quantity DESC, i.name
            "#,
        )
        .bind(user_id)
        .bind(search)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db)
        .await?;

        let mut by_item = Vec::with_capacity(rows.len());
        let mut revenue: std::collections::BTreeMap<String, (Currency, Decimal, i32)> =
            std::collections::BTreeMap::new();
        for row in rows {
            let currency = Currency::from_str(
                &row.try_get::<String, _>("currency").unwrap_or_default(),
            )
            .unwrap_or(Currency::AFN);
            let quantity: Decimal = row.try_get::<Option<Decimal>, _>("quantity")
                .unwrap_or(None)
                .unwrap_or_default();
            let rev: Decimal = row.try_get::<Option<Decimal>, _>("revenue")
                .unwrap_or(None)
                .unwrap_or_default();
            let entry = revenue
                .entry(currency.to_string())
                .or_insert((currency.clone(), Decimal::ZERO, 0));
            entry.1 += rev;
            entry.2 += 1;
            by_item.push(SalesReportItem {
                name: row.try_get("name").unwrap_or_default(),
                unit: row.try_get("unit").unwrap_or_else(|_| "unit".to_string()),
                quantity,
                revenue: rev,
                currency,
            });
        }
        let revenue_by_currency = revenue
            .into_values()
            .map(|(currency, total, count)| ExpenseTotal {
                currency,
                total,
                count,
            })
            .collect();

        Ok(InventorySalesReport {
            item_count: by_item.len() as i64,
            by_item,
            revenue_by_currency,
        })
    }

    /// Movement totals for a specific movement type (issue/sale/purchase),
    /// grouped by item and currency. Used by the movement report so issues are
    /// never counted as sales.
    pub async fn inventory_movement_totals(
        &self,
        user_id: &str,
        item_name: Option<&str>,
        movement_type: &str,
        from: Option<NaiveDate>,
        to: Option<NaiveDate>,
    ) -> AppResult<Vec<MovementTotal>> {
        let search = item_name.filter(|s| !s.trim().is_empty());
        let rows = sqlx::query(
            r#"
            SELECT i.name,
                   i.unit,
                   COALESCE(m.transaction_type, m.movement_type) AS movement_type,
                   COALESCE(SUM(m.quantity), 0) AS quantity,
                   COALESCE(m.currency, 'AFN') AS currency
            FROM inventory_movements m
            JOIN inventory_items i ON i.id = m.inventory_item_id
            WHERE i.user_id = $1
              AND COALESCE(m.transaction_type, m.movement_type) = $2
              AND ($3::text IS NULL OR i.name ILIKE '%' || $3 || '%'
                    OR COALESCE(i.name_dari, '') ILIKE '%' || $3 || '%')
              AND ($4::date IS NULL OR COALESCE(m.transaction_date, m.created_at) >= $4)
              AND ($5::date IS NULL OR COALESCE(m.transaction_date, m.created_at) < $5)
            GROUP BY i.name, i.unit,
                     COALESCE(m.transaction_type, m.movement_type),
                     COALESCE(m.currency, 'AFN')
            ORDER BY quantity DESC, i.name
            "#,
        )
        .bind(user_id)
        .bind(movement_type)
        .bind(search)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(MovementTotal {
                name: row.try_get("name").unwrap_or_default(),
                unit: row.try_get("unit").unwrap_or_else(|_| "unit".to_string()),
                movement_type: row.try_get("movement_type").unwrap_or_default(),
                quantity: row
                    .try_get::<Option<Decimal>, _>("quantity")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                currency: Currency::from_str(
                    &row.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
            });
        }
        Ok(out)
    }

    /// Aggregated movement report across every movement type (or a single
    /// type when `movement_type` is supplied). Each row keeps the transaction
    /// count separate from the quantity moved, groups quantities by item and
    /// unit (so different units are never summed together) and never counts a
    /// receipt or an issue as a sale.
    pub async fn inventory_movement_report(
        &self,
        user_id: &str,
        item_name: Option<&str>,
        movement_type: Option<&str>,
        from: Option<NaiveDate>,
        to: Option<NaiveDate>,
    ) -> AppResult<Vec<MovementAggregate>> {
        let search = item_name.filter(|s| !s.trim().is_empty());
        let mtype = movement_type.filter(|t| !t.trim().is_empty() && !t.starts_with("__"));
        let rows = sqlx::query(
            r#"
            SELECT i.name,
                   i.unit,
                   COALESCE(m.transaction_type, m.movement_type) AS movement_type,
                   COALESCE(SUM(m.quantity), 0) AS quantity,
                   COUNT(*) AS transaction_count,
                   COALESCE(m.currency, 'AFN') AS currency
            FROM inventory_movements m
            JOIN inventory_items i ON i.id = m.inventory_item_id
            WHERE i.user_id = $1
              AND ($2::text IS NULL
                   OR COALESCE(m.transaction_type, m.movement_type) = $2)
              AND ($3::text IS NULL OR i.name ILIKE '%' || $3 || '%'
                    OR COALESCE(i.name_dari, '') ILIKE '%' || $3 || '%')
              AND ($4::date IS NULL OR COALESCE(m.transaction_date, m.created_at) >= $4)
              AND ($5::date IS NULL OR COALESCE(m.transaction_date, m.created_at) < $5)
            GROUP BY i.name, i.unit,
                     COALESCE(m.transaction_type, m.movement_type),
                     COALESCE(m.currency, 'AFN')
            ORDER BY movement_type, i.name
            "#,
        )
        .bind(user_id)
        .bind(mtype)
        .bind(search)
        .bind(from)
        .bind(to)
        .fetch_all(&self.db)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push(MovementAggregate {
                name: row.try_get("name").unwrap_or_default(),
                unit: row.try_get("unit").unwrap_or_else(|_| "unit".to_string()),
                movement_type: row.try_get("movement_type").unwrap_or_default(),
                quantity: row
                    .try_get::<Option<Decimal>, _>("quantity")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                transaction_count: row.try_get::<i64, _>("transaction_count").unwrap_or(0),
                currency: Currency::from_str(
                    &row.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
            });
        }
        Ok(out)
    }

    fn row_to_inventory_item(&self, row: &PgRow) -> AppResult<InventoryItem> {
        Ok(InventoryItem {
            id: RecordId::from_uuid(row.try_get("id")?),
            name: row.try_get("name")?,
            name_dari: row.try_get("name_dari").ok(),
            category: row.try_get("category").ok(),
            unit: row.try_get("unit").unwrap_or_else(|_| "unit".to_string()),
            current_stock: row.try_get("current_stock")?,
            min_stock_level: row.try_get("min_stock_level").unwrap_or_default(),
            unit_cost: row.try_get("unit_cost").ok(),
            selling_price: row.try_get("selling_price").ok(),
            currency: Currency::from_str(&row.try_get::<String, _>("currency").unwrap_or_default())
                .unwrap_or(Currency::AFN),
            status: row.try_get("status")?,
        })
    }

    /// List expense records for a user with optional date/category/payee
    /// filters. `from` is inclusive and `to` is exclusive.
    pub async fn list_expenses(
        &self,
        user_id: &str,
        filter: &ExpenseFilter,
    ) -> AppResult<Vec<ExpenseRecord>> {
        let categories = filter.category.as_deref().map(category_synonyms);
        let paid_to = filter.paid_to.as_deref().filter(|s| !is_me(s));
        let paid_by = filter.paid_by.as_deref().filter(|s| !is_me(s));
        let project = filter.project.as_deref();
        let limit = filter.limit.clamp(1, 100);
        let offset = filter.offset.max(0);

        let rows = sqlx::query(
            r#"
            SELECT t.id, t.reference, t.transaction_date, t.amount, t.currency,
                   t.description, t.status,
                   c.name AS contact_name, p.name AS project_name
            FROM transactions t
            LEFT JOIN contacts c ON c.id = t.contact_id
            LEFT JOIN projects p ON p.id = t.project_id
            WHERE t.user_id = $1
              AND t.transaction_type = 'expense'
              AND t.status IN ('confirmed', 'posted')
              AND ($2::date IS NULL OR t.transaction_date >= $2)
              AND ($3::date IS NULL OR t.transaction_date < $3)
              AND ($4::text[] IS NULL OR EXISTS (
                    SELECT 1 FROM unnest($4::text[]) AS s
                    WHERE t.description ILIKE '%' || s || '%'
                       OR c.name ILIKE '%' || s || '%'
                       OR c.name_dari ILIKE '%' || s || '%'))
              AND ($5::text IS NULL OR t.description ILIKE '%' || $5 || '%'
                    OR c.name ILIKE '%' || $5 || '%'
                    OR c.name_dari ILIKE '%' || $5 || '%')
              AND ($6::text IS NULL OR t.original_text ILIKE '%' || $6 || '%'
                    OR c.name ILIKE '%' || $6 || '%'
                    OR c.name_dari ILIKE '%' || $6 || '%')
              AND ($7::text IS NULL OR p.name ILIKE '%' || $7 || '%'
                    OR p.name_dari ILIKE '%' || $7 || '%')
            ORDER BY t.transaction_date DESC, t.created_at DESC
            LIMIT $8 OFFSET $9
            "#,
        )
        .bind(user_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(categories.clone())
        .bind(paid_to)
        .bind(paid_by)
        .bind(project)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.db)
        .await?;

        rows.iter()
            .map(|row| {
                Ok(ExpenseRecord {
                    id: RecordId::from_uuid(row.try_get("id")?),
                    reference: row.try_get("reference")?,
                    transaction_date: row.try_get("transaction_date")?,
                    amount: row.try_get("amount")?,
                    currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                        .unwrap_or(Currency::AFN),
                    description: row.try_get("description").ok(),
                    contact_name: row.try_get("contact_name").ok(),
                    project_name: row.try_get("project_name").ok(),
                    status: row.try_get("status")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(AppError::from)
    }

    /// Aggregate expenses for a user with the same filters as `list_expenses`.
    /// Totals are grouped by currency so different currencies are never summed
    /// together, and by description as a category proxy.
    pub async fn summarize_expenses(
        &self,
        user_id: &str,
        filter: &ExpenseFilter,
    ) -> AppResult<ExpenseSummary> {
        let categories = filter.category.as_deref().map(category_synonyms);
        let paid_to = filter.paid_to.as_deref().filter(|s| !is_me(s));
        let paid_by = filter.paid_by.as_deref().filter(|s| !is_me(s));
        let project = filter.project.as_deref();

        let totals = sqlx::query(
            r#"
            SELECT t.currency, COALESCE(SUM(t.amount), 0) AS total, COUNT(*) AS count
            FROM transactions t
            LEFT JOIN contacts c ON c.id = t.contact_id
            LEFT JOIN projects p ON p.id = t.project_id
            WHERE t.user_id = $1
              AND t.transaction_type = 'expense'
              AND t.status IN ('confirmed', 'posted')
              AND ($2::date IS NULL OR t.transaction_date >= $2)
              AND ($3::date IS NULL OR t.transaction_date < $3)
              AND ($4::text[] IS NULL OR EXISTS (
                    SELECT 1 FROM unnest($4::text[]) AS s
                    WHERE t.description ILIKE '%' || s || '%'
                       OR c.name ILIKE '%' || s || '%'
                       OR c.name_dari ILIKE '%' || s || '%'))
              AND ($5::text IS NULL OR t.description ILIKE '%' || $5 || '%'
                    OR c.name ILIKE '%' || $5 || '%'
                    OR c.name_dari ILIKE '%' || $5 || '%')
              AND ($6::text IS NULL OR t.original_text ILIKE '%' || $6 || '%'
                    OR c.name ILIKE '%' || $6 || '%'
                    OR c.name_dari ILIKE '%' || $6 || '%')
              AND ($7::text IS NULL OR p.name ILIKE '%' || $7 || '%'
                    OR p.name_dari ILIKE '%' || $7 || '%')
            GROUP BY t.currency
            ORDER BY t.currency
            "#,
        )
        .bind(user_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(categories.clone())
        .bind(paid_to)
        .bind(paid_by)
        .bind(project)
        .fetch_all(&self.db)
        .await?;

        let mut by_currency = Vec::with_capacity(totals.len());
        let mut count = 0i64;
        for row in totals {
            let n: i64 = row.try_get("count")?;
            count += n;
            by_currency.push(ExpenseTotal {
                currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                    .unwrap_or(Currency::AFN),
                total: row.try_get("total")?,
                count: n as i32,
            });
        }

        let categories_rows = sqlx::query(
            r#"
            SELECT COALESCE(NULLIF(t.description, ''), 'Other') AS category,
                   t.currency, COALESCE(SUM(t.amount), 0) AS total, COUNT(*) AS count
            FROM transactions t
            LEFT JOIN contacts c ON c.id = t.contact_id
            LEFT JOIN projects p ON p.id = t.project_id
            WHERE t.user_id = $1
              AND t.transaction_type = 'expense'
              AND t.status IN ('confirmed', 'posted')
              AND ($2::date IS NULL OR t.transaction_date >= $2)
              AND ($3::date IS NULL OR t.transaction_date < $3)
              AND ($4::text[] IS NULL OR EXISTS (
                    SELECT 1 FROM unnest($4::text[]) AS s
                    WHERE t.description ILIKE '%' || s || '%'
                       OR c.name ILIKE '%' || s || '%'
                       OR c.name_dari ILIKE '%' || s || '%'))
              AND ($5::text IS NULL OR t.description ILIKE '%' || $5 || '%'
                    OR c.name ILIKE '%' || $5 || '%'
                    OR c.name_dari ILIKE '%' || $5 || '%')
              AND ($6::text IS NULL OR t.original_text ILIKE '%' || $6 || '%'
                    OR c.name ILIKE '%' || $6 || '%'
                    OR c.name_dari ILIKE '%' || $6 || '%')
              AND ($7::text IS NULL OR p.name ILIKE '%' || $7 || '%'
                    OR p.name_dari ILIKE '%' || $7 || '%')
            GROUP BY COALESCE(NULLIF(t.description, ''), 'Other'), t.currency
            ORDER BY total DESC
            LIMIT 12
            "#,
        )
        .bind(user_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(categories)
        .bind(paid_to)
        .bind(paid_by)
        .bind(project)
        .fetch_all(&self.db)
        .await?;

        let by_category = categories_rows
            .iter()
            .map(|row| {
                Ok(CategoryExpense {
                    category: row.try_get("category")?,
                    currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                        .unwrap_or(Currency::AFN),
                    total: row.try_get("total")?,
                    count: row.try_get::<i64, _>("count")? as i32,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(AppError::from)?;

        Ok(ExpenseSummary {
            by_currency,
            by_category,
            count,
        })
    }

    /// List income records for a user with optional date/category/payee
    /// filters. `from` is inclusive and `to` is exclusive.
    pub async fn list_income(
        &self,
        user_id: &str,
        filter: &ExpenseFilter,
    ) -> AppResult<Vec<ExpenseRecord>> {
        let categories = filter.category.as_deref().map(category_synonyms);
        let paid_to = filter.paid_to.as_deref().filter(|s| !is_me(s));
        let paid_by = filter.paid_by.as_deref().filter(|s| !is_me(s));
        let project = filter.project.as_deref();
        let limit = filter.limit.clamp(1, 100);
        let offset = filter.offset.max(0);

        let rows = sqlx::query(
            r#"
            SELECT t.id, t.reference, t.transaction_date, t.amount, t.currency,
                   t.description, t.status,
                   c.name AS contact_name, p.name AS project_name
            FROM transactions t
            LEFT JOIN contacts c ON c.id = t.contact_id
            LEFT JOIN projects p ON p.id = t.project_id
            WHERE t.user_id = $1
              AND t.transaction_type = 'income'
              AND t.status IN ('confirmed', 'posted')
              AND ($2::date IS NULL OR t.transaction_date >= $2)
              AND ($3::date IS NULL OR t.transaction_date < $3)
              AND ($4::text[] IS NULL OR EXISTS (
                    SELECT 1 FROM unnest($4::text[]) AS s
                    WHERE t.description ILIKE '%' || s || '%'
                       OR c.name ILIKE '%' || s || '%'
                       OR c.name_dari ILIKE '%' || s || '%'))
              AND ($5::text IS NULL OR t.description ILIKE '%' || $5 || '%'
                    OR c.name ILIKE '%' || $5 || '%'
                    OR c.name_dari ILIKE '%' || $5 || '%')
              AND ($6::text IS NULL OR t.original_text ILIKE '%' || $6 || '%'
                    OR c.name ILIKE '%' || $6 || '%'
                    OR c.name_dari ILIKE '%' || $6 || '%')
              AND ($7::text IS NULL OR p.name ILIKE '%' || $7 || '%'
                    OR p.name_dari ILIKE '%' || $7 || '%')
            ORDER BY t.transaction_date DESC, t.created_at DESC
            LIMIT $8 OFFSET $9
            "#,
        )
        .bind(user_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(categories.clone())
        .bind(paid_to)
        .bind(paid_by)
        .bind(project)
        .bind(limit)
        .bind(offset)
        .fetch_all(&self.db)
        .await?;

        rows.iter()
            .map(|row| {
                Ok(ExpenseRecord {
                    id: RecordId::from_uuid(row.try_get("id")?),
                    reference: row.try_get("reference")?,
                    transaction_date: row.try_get("transaction_date")?,
                    amount: row.try_get("amount")?,
                    currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                        .unwrap_or(Currency::AFN),
                    description: row.try_get("description").ok(),
                    contact_name: row.try_get("contact_name").ok(),
                    project_name: row.try_get("project_name").ok(),
                    status: row.try_get("status")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(AppError::from)
    }

    /// Aggregate income for a user with the same filters as `list_income`.
    /// Totals are grouped by currency so different currencies are never summed
    /// together, and by description as a category proxy.
    pub async fn summarize_income(
        &self,
        user_id: &str,
        filter: &ExpenseFilter,
    ) -> AppResult<ExpenseSummary> {
        let categories = filter.category.as_deref().map(category_synonyms);
        let paid_to = filter.paid_to.as_deref().filter(|s| !is_me(s));
        let paid_by = filter.paid_by.as_deref().filter(|s| !is_me(s));
        let project = filter.project.as_deref();

        let totals = sqlx::query(
            r#"
            SELECT t.currency, COALESCE(SUM(t.amount), 0) AS total, COUNT(*) AS count
            FROM transactions t
            LEFT JOIN contacts c ON c.id = t.contact_id
            LEFT JOIN projects p ON p.id = t.project_id
            WHERE t.user_id = $1
              AND t.transaction_type = 'income'
              AND t.status IN ('confirmed', 'posted')
              AND ($2::date IS NULL OR t.transaction_date >= $2)
              AND ($3::date IS NULL OR t.transaction_date < $3)
              AND ($4::text[] IS NULL OR EXISTS (
                    SELECT 1 FROM unnest($4::text[]) AS s
                    WHERE t.description ILIKE '%' || s || '%'
                       OR c.name ILIKE '%' || s || '%'
                       OR c.name_dari ILIKE '%' || s || '%'))
              AND ($5::text IS NULL OR t.description ILIKE '%' || $5 || '%'
                    OR c.name ILIKE '%' || $5 || '%'
                    OR c.name_dari ILIKE '%' || $5 || '%')
              AND ($6::text IS NULL OR t.original_text ILIKE '%' || $6 || '%'
                    OR c.name ILIKE '%' || $6 || '%'
                    OR c.name_dari ILIKE '%' || $6 || '%')
              AND ($7::text IS NULL OR p.name ILIKE '%' || $7 || '%'
                    OR p.name_dari ILIKE '%' || $7 || '%')
            GROUP BY t.currency
            ORDER BY t.currency
            "#,
        )
        .bind(user_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(categories.clone())
        .bind(paid_to)
        .bind(paid_by)
        .bind(project)
        .fetch_all(&self.db)
        .await?;

        let mut by_currency = Vec::with_capacity(totals.len());
        let mut count = 0i64;
        for row in totals {
            let n: i64 = row.try_get("count")?;
            count += n;
            by_currency.push(ExpenseTotal {
                currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                    .unwrap_or(Currency::AFN),
                total: row.try_get("total")?,
                count: n as i32,
            });
        }

        let categories_rows = sqlx::query(
            r#"
            SELECT COALESCE(NULLIF(t.description, ''), 'Other') AS category,
                   t.currency, COALESCE(SUM(t.amount), 0) AS total, COUNT(*) AS count
            FROM transactions t
            LEFT JOIN contacts c ON c.id = t.contact_id
            LEFT JOIN projects p ON p.id = t.project_id
            WHERE t.user_id = $1
              AND t.transaction_type = 'income'
              AND t.status IN ('confirmed', 'posted')
              AND ($2::date IS NULL OR t.transaction_date >= $2)
              AND ($3::date IS NULL OR t.transaction_date < $3)
              AND ($4::text[] IS NULL OR EXISTS (
                    SELECT 1 FROM unnest($4::text[]) AS s
                    WHERE t.description ILIKE '%' || s || '%'
                       OR c.name ILIKE '%' || s || '%'
                       OR c.name_dari ILIKE '%' || s || '%'))
              AND ($5::text IS NULL OR t.description ILIKE '%' || $5 || '%'
                    OR c.name ILIKE '%' || $5 || '%'
                    OR c.name_dari ILIKE '%' || $5 || '%')
              AND ($6::text IS NULL OR t.original_text ILIKE '%' || $6 || '%'
                    OR c.name ILIKE '%' || $6 || '%'
                    OR c.name_dari ILIKE '%' || $6 || '%')
              AND ($7::text IS NULL OR p.name ILIKE '%' || $7 || '%'
                    OR p.name_dari ILIKE '%' || $7 || '%')
            GROUP BY COALESCE(NULLIF(t.description, ''), 'Other'), t.currency
            ORDER BY total DESC
            LIMIT 12
            "#,
        )
        .bind(user_id)
        .bind(filter.from)
        .bind(filter.to)
        .bind(categories)
        .bind(paid_to)
        .bind(paid_by)
        .bind(project)
        .fetch_all(&self.db)
        .await?;

        let by_category = categories_rows
            .iter()
            .map(|row| {
                Ok(CategoryExpense {
                    category: row.try_get("category")?,
                    currency: Currency::from_str(&row.try_get::<String, _>("currency")?)
                        .unwrap_or(Currency::AFN),
                    total: row.try_get("total")?,
                    count: row.try_get::<i64, _>("count")? as i32,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(AppError::from)?;

        Ok(ExpenseSummary {
            by_currency,
            by_category,
            count,
        })
    }

    /// Total income for a given date, grouped by currency. Only confirmed/posted
    /// transactions are counted; drafts, cancelled and reversed are excluded.
    pub async fn daily_income(
        &self,
        user_id: &str,
        date: chrono::NaiveDate,
    ) -> AppResult<Vec<ExpenseTotal>> {
        let rows = sqlx::query(
            r#"
            SELECT currency, SUM(amount) AS total, COUNT(*) AS count
            FROM transactions
            WHERE user_id = $1
              AND transaction_type = 'income'
              AND status IN ('confirmed', 'posted')
              AND transaction_date = $2
            GROUP BY currency
            ORDER BY currency
            "#,
        )
        .bind(user_id)
        .bind(date)
        .fetch_all(&self.db)
        .await?;

        Ok(rows
            .iter()
            .map(|r| ExpenseTotal {
                currency: Currency::from_str(
                    &r.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
                total: r
                    .try_get::<Option<rust_decimal::Decimal>, _>("total")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                count: r
                    .try_get::<Option<i64>, _>("count")
                    .unwrap_or(None)
                    .unwrap_or(0) as i32,
            })
            .collect())
    }

    /// Total income for a given month (year, month), grouped by currency.
    pub async fn monthly_income(
        &self,
        user_id: &str,
        year: i32,
        month: u32,
    ) -> AppResult<Vec<ExpenseTotal>> {
        let rows = sqlx::query(
            r#"
            SELECT currency, SUM(amount) AS total, COUNT(*) AS count
            FROM transactions
            WHERE user_id = $1
              AND transaction_type = 'income'
              AND status IN ('confirmed', 'posted')
              AND EXTRACT(YEAR FROM transaction_date) = $2
              AND EXTRACT(MONTH FROM transaction_date) = $3
            GROUP BY currency
            ORDER BY currency
            "#,
        )
        .bind(user_id)
        .bind(year)
        .bind(month as i32)
        .fetch_all(&self.db)
        .await?;

        Ok(rows
            .iter()
            .map(|r| ExpenseTotal {
                currency: Currency::from_str(
                    &r.try_get::<String, _>("currency").unwrap_or_default(),
                )
                .unwrap_or(Currency::AFN),
                total: r
                    .try_get::<Option<rust_decimal::Decimal>, _>("total")
                    .unwrap_or(None)
                    .unwrap_or_default(),
                count: r
                    .try_get::<Option<i64>, _>("count")
                    .unwrap_or(None)
                    .unwrap_or(0) as i32,
            })
            .collect())
    }

    // ---- private helpers ----

    async fn fetch_transaction_for_update(
        &self,
        exec: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        transaction_id: RecordId,
        actor_user_id: &str,
        admin_override: bool,
    ) -> AppResult<Transaction> {
        let row = if admin_override {
            sqlx::query(
                r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id
            FROM transactions
            WHERE id = $1
            FOR UPDATE
            "#,
            )
            .bind(transaction_id.as_uuid())
            .fetch_one(&mut **exec)
            .await?
        } else {
            sqlx::query(
                r#"
            SELECT id, reference, user_id, financial_account_id, contact_id, project_id,
                   transaction_type, amount, currency, description, description_dari,
                   original_message_id, original_text, status, transaction_date,
                   shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                   reversal_of_id
            FROM transactions
            WHERE id = $1 AND user_id = $2
            FOR UPDATE
            "#,
            )
            .bind(transaction_id.as_uuid())
            .bind(actor_user_id)
            .fetch_one(&mut **exec)
            .await?
        };

        Ok(self.row_to_transaction(&row)?)
    }

    async fn update_status_in_tx(
        &self,
        exec: &mut sqlx::Transaction<'_, sqlx::Postgres>,
        transaction_id: RecordId,
        status: &str,
        posted_at: Option<DateTime<Utc>>,
    ) -> AppResult<Transaction> {
        let row = sqlx::query(
            r#"
            UPDATE transactions
            SET status = $2, posted_at = $3
            WHERE id = $1
            RETURNING id, reference, user_id, financial_account_id, contact_id, project_id,
                      transaction_type, amount, currency, description, description_dari,
                      original_message_id, original_text, status, transaction_date,
                      shamsi_date_text, confirmation_required, confirmed_at, posted_at,
                      reversal_of_id
            "#,
        )
        .bind(transaction_id.as_uuid())
        .bind(status)
        .bind(posted_at)
        .fetch_one(&mut **exec)
        .await?;

        Ok(self.row_to_transaction(&row)?)
    }

    fn row_to_transaction(&self, row: &PgRow) -> AppResult<Transaction> {
        let currency_str: String = row
            .try_get("currency")
            .unwrap_or_else(|_| "AFN".to_string());
        Ok(Transaction {
            id: RecordId::from_uuid(row.try_get("id").unwrap_or_else(|_| Uuid::nil())),
            reference: row.try_get("reference").unwrap_or_default(),
            user_id: row.try_get("user_id").unwrap_or_default(),
            financial_account_id: row
                .try_get::<Option<Uuid>, _>("financial_account_id")
                .ok()
                .flatten()
                .map(RecordId::from_uuid),
            contact_id: row
                .try_get::<Option<Uuid>, _>("contact_id")
                .ok()
                .flatten()
                .map(RecordId::from_uuid),
            project_id: row
                .try_get::<Option<Uuid>, _>("project_id")
                .ok()
                .flatten()
                .map(RecordId::from_uuid),
            transaction_type: row.try_get("transaction_type").unwrap_or_default(),
            amount: row.try_get("amount").unwrap_or(Decimal::ZERO),
            currency: Currency::from_str(&currency_str).unwrap_or(Currency::AFN),
            description: row.try_get("description").ok(),
            description_dari: row.try_get("description_dari").ok(),
            original_message_id: row
                .try_get::<Option<Uuid>, _>("original_message_id")
                .ok()
                .flatten()
                .map(RecordId::from_uuid),
            original_text: row.try_get("original_text").ok(),
            status: row.try_get("status").unwrap_or_default(),
            transaction_date: row
                .try_get("transaction_date")
                .unwrap_or_else(|_| Utc::now().naive_utc().date()),
            shamsi_date_text: row.try_get("shamsi_date_text").ok(),
            confirmation_required: row.try_get("confirmation_required").unwrap_or(true),
            confirmed_at: row.try_get("confirmed_at").ok(),
            posted_at: row.try_get("posted_at").ok(),
            reversal_of_id: row
                .try_get::<Option<Uuid>, _>("reversal_of_id")
                .ok()
                .flatten()
                .map(RecordId::from_uuid),
        })
    }

    fn row_to_exchange_rate(&self, row: &PgRow) -> AppResult<ExchangeRate> {
        let from_str: String = row
            .try_get("from_currency")
            .unwrap_or_else(|_| "AFN".to_string());
        let to_str: String = row
            .try_get("to_currency")
            .unwrap_or_else(|_| "AFN".to_string());
        Ok(ExchangeRate {
            id: RecordId::from_uuid(row.try_get("id").unwrap_or_else(|_| Uuid::nil())),
            from_currency: Currency::from_str(&from_str).unwrap_or(Currency::AFN),
            to_currency: Currency::from_str(&to_str).unwrap_or(Currency::AFN),
            rate: row.try_get("rate").unwrap_or(Decimal::ZERO),
            source: row.try_get("source").ok(),
            rate_date: row
                .try_get("rate_date")
                .unwrap_or_else(|_| Utc::now().naive_utc().date()),
            direction: row.try_get("direction").unwrap_or_default(),
        })
    }

    fn row_to_financial_account(&self, row: &PgRow) -> AppResult<FinancialAccount> {
        let currency_str: String = row
            .try_get("currency")
            .unwrap_or_else(|_| "AFN".to_string());
        Ok(FinancialAccount {
            id: RecordId::from_uuid(row.try_get("id").unwrap_or_else(|_| Uuid::nil())),
            name: row.try_get("name").unwrap_or_default(),
            name_dari: row.try_get("name_dari").ok(),
            account_type: row.try_get("account_type").unwrap_or_default(),
            currency: Currency::from_str(&currency_str).unwrap_or(Currency::AFN),
            is_active: row.try_get("is_active").unwrap_or(true),
        })
    }
}

/// Synonyms used for description/contact matching. The canonical value comes
/// from the intent layer (`fuel`, `salary`, ...); stored descriptions may be in
/// English or Dari, so match both.
fn category_synonyms(category: &str) -> Vec<String> {
    let canonical = category.trim().to_lowercase();
    let values: &[&str] = match canonical.as_str() {
        "fuel" => &[
            "fuel",
            "petrol",
            "diesel",
            "gas",
            "تیل",
            "پترول",
            "دیزل",
            "بنزین",
        ],
        "salary" => &[
            "salary",
            "wage",
            "wages",
            "payroll",
            "معاش",
            "معاشات",
            "حقوق",
        ],
        "food" => &["food", "meal", "lunch", "dinner", "غذا", "ناهار", "شام"],
        "transport" => &[
            "transport",
            "transportation",
            "taxi",
            "fare",
            "ترانسپورت",
            "کرایه",
            "موتر",
        ],
        "rent" => &["rent", "lease", "اجاره", "کرایه خانه"],
        "utilities" => &["electricity", "water", "utility", "برق", "آب"],
        "materials" => &[
            "material",
            "materials",
            "cement",
            "steel",
            "مواد",
            "سمنت",
            "آهن",
        ],
        "maintenance" => &["repair", "maintenance", "تعمیر", "ترمیم"],
        "office" => &["office", "stationery", "اداری", "قرطاسیه"],
        _ => &[],
    };
    if values.is_empty() {
        vec![category.to_string()]
    } else {
        values.iter().map(|s| (*s).to_string()).collect()
    }
}

fn is_me(value: &str) -> bool {
    matches!(
        value.trim().to_lowercase().as_str(),
        "me" | "myself" | "من" | "خودم" | "خود"
    )
}

#[cfg(test)]
mod db_tests {
    use super::*;
    use chrono::NaiveDate;

    fn test_url() -> Option<String> {
        std::env::var("TEST_DATABASE_URL").ok()
    }

    async fn insert_tx(
        pool: &PgPool,
        user: &str,
        reference: &str,
        amount: &str,
        currency: &str,
        date: &str,
        description: &str,
        status: &str,
    ) {
        sqlx::query(
            r#"INSERT INTO transactions
               (reference, user_id, transaction_type, amount, currency, description, status, transaction_date)
               VALUES ($1, $2, 'expense', $3::numeric, $4, $5, $6, $7::date)"#,
        )
        .bind(reference)
        .bind(user)
        .bind(amount)
        .bind(currency)
        .bind(description)
        .bind(status)
        .bind(date)
        .execute(pool)
        .await
        .expect("insert fixture transaction");
    }

    #[tokio::test]
    async fn expense_list_and_summary_use_real_rows_and_half_open_dates() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("itest-{}", Uuid::new_v4());
        let prefix = format!("ITEST-{}", Uuid::new_v4().simple());

        insert_tx(
            &pool,
            &user,
            &format!("{prefix}-A"),
            "1000",
            "AFN",
            "2026-11-24",
            "Fuel topup",
            "posted",
        )
        .await;
        insert_tx(
            &pool,
            &user,
            &format!("{prefix}-B"),
            "500",
            "AFN",
            "2026-11-24",
            "Office rent",
            "posted",
        )
        .await;
        insert_tx(
            &pool,
            &user,
            &format!("{prefix}-C"),
            "50",
            "USD",
            "2026-11-23",
            "Fuel import",
            "posted",
        )
        .await;
        insert_tx(
            &pool,
            &user,
            &format!("{prefix}-D"),
            "999",
            "AFN",
            "2026-11-24",
            "Draft fuel",
            "draft",
        )
        .await;
        insert_tx(
            &pool,
            &user,
            &format!("{prefix}-E"),
            "200",
            "AFN",
            "2026-12-01",
            "Next month",
            "posted",
        )
        .await;

        let d = |y, m, day| NaiveDate::from_ymd_opt(y, m, day).unwrap();

        // All posted expenses only (draft excluded).
        let all = service
            .list_expenses(
                &user,
                &ExpenseFilter {
                    limit: 100,
                    ..Default::default()
                },
            )
            .await
            .expect("list all");
        assert_eq!(all.len(), 4, "draft rows must be excluded");
        assert!(!all.iter().any(|r| r.reference.ends_with("-D")));

        // Half-open date range: 2026-11-24 only.
        let day_filter = ExpenseFilter {
            from: Some(d(2026, 11, 24)),
            to: Some(d(2026, 11, 25)),
            limit: 100,
            ..Default::default()
        };
        let day = service
            .list_expenses(&user, &day_filter)
            .await
            .expect("list day");
        assert_eq!(day.len(), 2);

        // Category synonym filter (English + Dari stored descriptions).
        let fuel_filter = ExpenseFilter {
            category: Some("fuel".into()),
            limit: 100,
            ..Default::default()
        };
        let fuel = service
            .list_expenses(&user, &fuel_filter)
            .await
            .expect("list fuel");
        assert_eq!(fuel.len(), 2, "fuel rows: topup + import");

        // Summary totals are grouped by currency, never summed across them.
        let summary = service
            .summarize_expenses(
                &user,
                &ExpenseFilter {
                    limit: 100,
                    ..Default::default()
                },
            )
            .await
            .expect("summary");
        assert_eq!(summary.count, 4);
        let afn = summary
            .by_currency
            .iter()
            .find(|t| t.currency == Currency::AFN)
            .unwrap();
        assert_eq!(afn.total, Decimal::from(1700));
        let usd = summary
            .by_currency
            .iter()
            .find(|t| t.currency == Currency::USD)
            .unwrap();
        assert_eq!(usd.total, Decimal::from(50));

        // Empty range returns no rows and a zero count.
        let empty_filter = ExpenseFilter {
            from: Some(d(2020, 1, 1)),
            to: Some(d(2020, 1, 2)),
            ..Default::default()
        };
        let empty = service
            .list_expenses(&user, &empty_filter)
            .await
            .expect("empty list");
        assert!(empty.is_empty());
        let empty_summary = service
            .summarize_expenses(&user, &empty_filter)
            .await
            .expect("empty summary");
        assert_eq!(empty_summary.count, 0);
        assert!(empty_summary.by_currency.is_empty());

        sqlx::query("DELETE FROM transactions WHERE user_id = $1")
            .bind(&user)
            .execute(&pool)
            .await
            .expect("cleanup");
    }

    #[tokio::test]
    async fn inventory_create_list_adjust_and_scoping() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("inv-{}", Uuid::new_v4());
        let other = format!("inv-{}", Uuid::new_v4());

        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user).execute(&pool).await.ok();
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&other).execute(&pool).await.ok();
        let name = format!("Cement {}", Uuid::new_v4().simple());

        // Create a new item with quantity + optional min stock.
        let created = service
            .create_inventory_item(
                &user,
                CreateInventoryItem {
                    user_id: user.clone(),
                    name: name.clone(),
                    name_dari: Some("سمنت".into()),
                    category: Some("materials".into()),
                    unit: "bag".into(),
                    initial_stock: Decimal::from(40),
                    min_stock_level: Decimal::from(10),
                    unit_cost: Some(Decimal::from(320)),
                    selling_price: None,
                    currency: Currency::AFN,
                    total_cost: None,
                },
            )
            .await
            .expect("create item");
        assert_eq!(created.current_stock, Decimal::from(40));

        // Lookup by exact and prefix name resolves to the same row.
        let found = service
            .find_inventory_by_name(&user, &name)
            .await
            .expect("find exact")
            .expect("exact hit");
        assert_eq!(found.id, created.id);
        let prefix_hit = service
            .find_inventory_by_name(&user, name.split(' ').next().unwrap())
            .await
            .expect("find prefix")
            .expect("prefix hit");
        assert_eq!(prefix_hit.id, created.id);

        // Ownership scoping: another user cannot see it.
        let invisible = service
            .find_inventory_by_name(&other, &name)
            .await
            .expect("cross-user find");
        assert!(invisible.is_none(), "items must be scoped per user");

        // Adjust down (consumption) records a movement and reduces stock.
        let reduced = service
            .adjust_inventory_stock(&user, created.id, Decimal::from(-15), "used on site")
            .await
            .expect("reduce stock");
        assert_eq!(reduced.current_stock, Decimal::from(25));

        // Over-draw is rejected, never silently clamped, and leaves stock intact.
        let overdrawn = service
            .adjust_inventory_stock(&user, created.id, Decimal::from(-1000), "over-draw")
            .await;
        assert!(
            overdrawn.is_err(),
            "negative stock must be rejected by default"
        );
        let after = service
            .find_inventory_by_id(&user, created.id)
            .await
            .expect("re-read")
            .expect("still present");
        assert_eq!(
            after.current_stock,
            Decimal::from(25),
            "failed tx must not change stock"
        );

        // Movement history: one opening (40) + one adjustment (-15). The failed
        // over-draw wrote nothing because the transaction rolled back.
        let movements: i64 =
            sqlx::query("SELECT COUNT(*) FROM inventory_movements WHERE inventory_item_id = $1")
                .bind(created.id.as_uuid())
                .fetch_one(&pool)
                .await
                .map(|r| r.try_get::<i64, _>("count").unwrap_or(0))
                .expect("count movements");
        assert_eq!(movements, 2);

        let history = service
            .list_inventory_movements(&user, created.id)
            .await
            .expect("movement history");
        assert!(history.iter().any(|m| m.transaction_type == "opening"));
        assert!(history.iter().any(|m| m.transaction_type == "adjustment"));

        // Summary aggregates count and low-stock flag.
        let summary = service
            .inventory_summary(
                &user,
                &InventoryFilter {
                    search: Some(name.clone()),
                    ..Default::default()
                },
            )
            .await
            .expect("summary");
        assert_eq!(summary.item_count, 1);
        assert_eq!(summary.low_stock_count, 0, "25 on hand is above min 10");

        // Cleanup (movements cascade with the item).
        sqlx::query("DELETE FROM inventory_items WHERE id = $1")
            .bind(created.id.as_uuid())
            .execute(&pool)
            .await
            .expect("cleanup item");
    }

    #[tokio::test]
    async fn inventory_purchase_sale_and_weighted_cost() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("inv-{}", Uuid::new_v4());
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user).execute(&pool).await.ok();

        let name = format!("Oil {}", Uuid::new_v4().simple());

        let created = service
            .create_inventory_item(
                &user,
                CreateInventoryItem {
                    user_id: user.clone(),
                    name: name.clone(),
                    name_dari: None,
                    category: Some("engine_oil".into()),
                    unit: "container".into(),
                    initial_stock: Decimal::from(10),
                    min_stock_level: Decimal::ZERO,
                    unit_cost: Some(Decimal::from(80)),
                    selling_price: Some(Decimal::from(98)),
                    currency: Currency::USD,
                    total_cost: None,
                },
            )
            .await
            .expect("create item");
        assert_eq!(created.current_stock, Decimal::from(10));
        assert_eq!(created.unit_cost, Some(Decimal::from(80)));
        assert_eq!(created.selling_price, Some(Decimal::from(98)));
        assert_eq!(created.currency, Currency::USD);

        // Purchase 10 more at $100 -> weighted average (80*10 + 100*10)/20 = 90.
        let purchased = service
            .record_inventory_purchase(
                &user,
                created.id,
                Decimal::from(10),
                Decimal::from(100),
                Some(Currency::USD),
                Some("PO-1".into()),
                Some("restock".into()),
            )
            .await
            .expect("purchase");
        assert_eq!(purchased.current_stock, Decimal::from(20));
        assert_eq!(purchased.unit_cost, Some(Decimal::from(90)));

        // Sale of 5 reduces stock and records a `sale` movement.
        let sold = service
            .record_inventory_transaction(
                &user,
                StockTransaction {
                    user_id: user.clone(),
                    item_id: created.id,
                    transaction_type: StockTransactionType::Sale,
                    quantity: Decimal::from(-5),
                    unit_cost: Some(Decimal::from(90)),
                    currency: None,
                    reference: Some("INV-1".into()),
                    notes: Some("sold".into()),
                    occurred_at: None,
                    allow_negative: false,
                },
            )
            .await
            .expect("sale");
        assert_eq!(sold.current_stock, Decimal::from(15));

        let history = service
            .list_inventory_movements(&user, created.id)
            .await
            .expect("history");
        let types: Vec<&str> = history
            .iter()
            .map(|m| m.transaction_type.as_str())
            .collect();
        assert!(types.contains(&"opening"));
        assert!(types.contains(&"purchase"));
        assert!(types.contains(&"sale"));
        let purchase = history
            .iter()
            .find(|m| m.transaction_type == "purchase")
            .expect("purchase movement");
        assert_eq!(purchase.total_cost, Some(Decimal::from(1000)), "10 * 100");
        assert_eq!(purchase.currency, Currency::USD);
        assert_eq!(purchase.reference.as_deref(), Some("PO-1"));

        // Other users cannot read or move this item.
        let other = format!("inv-{}", Uuid::new_v4());
        assert!(
            service
                .find_inventory_by_id(&other, created.id)
                .await
                .expect("cross-user find")
                .is_none(),
            "item must be scoped to its owner"
        );
        assert!(
            service
                .adjust_inventory_stock(&other, created.id, Decimal::from(1), "hijack")
                .await
                .is_err(),
            "cross-user mutation must fail"
        );

        sqlx::query("DELETE FROM inventory_items WHERE id = $1")
            .bind(created.id.as_uuid())
            .execute(&pool)
            .await
            .expect("cleanup item");
    }

    #[tokio::test]
    async fn inventory_allow_negative_policy() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("inv-{}", Uuid::new_v4());
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user).execute(&pool).await.ok();

        let name = format!("Widget {}", Uuid::new_v4().simple());

        let created = service
            .create_inventory_item(
                &user,
                CreateInventoryItem {
                    user_id: user.clone(),
                    name,
                    name_dari: None,
                    category: None,
                    unit: "piece".into(),
                    initial_stock: Decimal::from(2),
                    min_stock_level: Decimal::ZERO,
                    unit_cost: None,
                    selling_price: None,
                    currency: Currency::AFN,
                    total_cost: None,
                },
            )
            .await
            .expect("create item");

        // Explicitly allowed negative stock is recorded, not clamped.
        let negative = service
            .record_inventory_transaction(
                &user,
                StockTransaction {
                    user_id: user.clone(),
                    item_id: created.id,
                    transaction_type: StockTransactionType::Adjustment,
                    quantity: Decimal::from(-5),
                    unit_cost: None,
                    currency: None,
                    reference: None,
                    notes: Some("policy allows negative".into()),
                    occurred_at: None,
                    allow_negative: true,
                },
            )
            .await
            .expect("allowed negative");
        assert_eq!(negative.current_stock, Decimal::from(-3));

        sqlx::query("DELETE FROM inventory_items WHERE id = $1")
            .bind(created.id.as_uuid())
            .execute(&pool)
            .await
            .expect("cleanup item");
    }

    #[tokio::test]
    async fn inventory_persistence_survives_reconnect() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let user = format!("inv-{}", Uuid::new_v4());

        let name = format!(
            "Persist {}-{}",
            Uuid::new_v4().simple(),
            Uuid::new_v4().simple()
        );
        let id;
        {
            let pool = PgPool::connect(&url).await.expect("connect test db");
            sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
                .bind(&user).execute(&pool).await.ok();
            let service = FinanceService::new(pool.clone());
            let created = service
                .create_inventory_item(
                    &user,
                    CreateInventoryItem {
                        user_id: user.clone(),
                        name: name.clone(),
                        name_dari: None,
                        category: None,
                        unit: "container".into(),
                        initial_stock: Decimal::from(50),
                        min_stock_level: Decimal::ZERO,
                        unit_cost: Some(Decimal::from(80)),
                        selling_price: Some(Decimal::from(98)),
                        currency: Currency::USD,
                        total_cost: None,
                    },
                )
                .await
                .expect("create item");
            id = created.id;
        }
        // New pool simulates a restart: data must still be there.
        let pool = PgPool::connect(&url).await.expect("reconnect test db");
        let service = FinanceService::new(pool.clone());
        let reloaded = service
            .find_inventory_by_name(&user, &name)
            .await
            .expect("reload")
            .expect("persisted item");
        assert_eq!(reloaded.current_stock, Decimal::from(50));
        assert_eq!(reloaded.unit_cost, Some(Decimal::from(80)));
        assert_eq!(reloaded.selling_price, Some(Decimal::from(98)));
        assert_eq!(reloaded.currency, Currency::USD);

        sqlx::query("DELETE FROM inventory_items WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&pool)
            .await
            .expect("cleanup item");
    }

    #[tokio::test]
    async fn inventory_null_price_and_partial_price_update() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("inv-{}", Uuid::new_v4());
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user).execute(&pool).await.ok();

        let name = format!("NullPrice {}", Uuid::new_v4().simple());

        // Create with a null unit cost but an explicit selling price. This must
        // succeed (null prices are allowed) and must not invent a unit cost.
        let created = service
            .create_inventory_item(
                &user,
                CreateInventoryItem {
                    user_id: user.clone(),
                    name: name.clone(),
                    name_dari: None,
                    category: None,
                    unit: "liter".into(),
                    initial_stock: Decimal::from(120),
                    min_stock_level: Decimal::ZERO,
                    unit_cost: None,
                    selling_price: Some(Decimal::from(100)),
                    currency: Currency::AFN,
                    total_cost: Some(Decimal::from(5000)),
                },
            )
            .await
            .expect("create with null unit cost");

        assert_eq!(created.unit_cost, None, "unit cost must stay null");
        assert_eq!(created.selling_price, Some(Decimal::from(100)));

        // Partial update: set the unit cost only. The selling price must be
        // preserved by COALESCE, not wiped.
        let updated = service
            .update_inventory_prices(&user, created.id, Some(Decimal::from(50)), None)
            .await
            .expect("partial price update");
        assert_eq!(updated.unit_cost, Some(Decimal::from(50)));
        assert_eq!(
            updated.selling_price,
            Some(Decimal::from(100)),
            "partial update must preserve the untouched selling price"
        );

        sqlx::query("DELETE FROM inventory_items WHERE id = $1")
            .bind(created.id.as_uuid())
            .execute(&pool)
            .await
            .expect("cleanup item");
    }

    #[tokio::test]
    async fn user_a_cannot_reverse_user_b_transaction() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user_b = format!("revb-{}", Uuid::new_v4());
        let user_a = format!("reva-{}", Uuid::new_v4());

        // Seed roles for test users (service-level authorization).
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user_b).execute(&pool).await.ok();
        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user_a).execute(&pool).await.ok();

        let acct = service
            .find_account_by_currency(Currency::AFN)
            .await
            .expect("account lookup")
            .expect("account exists");

        let input = CreateTransaction {
            user_id: user_b.clone(),
            financial_account_id: Some(acct.id),
            contact_id: None,
            project_id: None,
            transaction_type: "expense".to_string(),
            amount: Decimal::from(100),
            currency: Currency::AFN,
            description: Some("cross-user reversal test".to_string()),
            description_dari: None,
            original_message_id: None,
            original_text: None,
            transaction_date: chrono::Utc::now().naive_utc().date(),
            shamsi_date_text: None,
        };
        let txn = service
            .create_transaction(&user_b, input, None)
            .await
            .expect("create txn");
        let posted = service
            .confirm_transaction(&user_b, txn.id, None)
            .await
            .expect("confirm txn");
        assert_eq!(posted.status, "posted");

        let res = service
            .reverse_transaction(&user_a, posted.id, None, false, None)
            .await;
        assert!(res.is_err(), "cross-user reversal must be rejected");

        let found = service
            .find_by_reference(&user_b, &posted.reference)
            .await
            .expect("find")
            .expect("found");
        assert_eq!(found.status, "posted");

        sqlx::query("DELETE FROM transactions WHERE user_id IN ($1, $2)")
            .bind(&user_b)
            .bind(&user_a)
            .execute(&pool)
            .await
            .ok();
    }

    #[tokio::test]
    async fn concurrent_confirm_single_post() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("cconf-{}", Uuid::new_v4());

        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user).execute(&pool).await.ok();

        let acct = service
            .find_account_by_currency(Currency::AFN)
            .await
            .expect("account lookup")
            .expect("account exists");

        let input = CreateTransaction {
            user_id: user.clone(),
            financial_account_id: Some(acct.id),
            contact_id: None,
            project_id: None,
            transaction_type: "expense".to_string(),
            amount: Decimal::from(50),
            currency: Currency::AFN,
            description: Some("concurrent confirm test".to_string()),
            description_dari: None,
            original_message_id: None,
            original_text: None,
            transaction_date: chrono::Utc::now().naive_utc().date(),
            shamsi_date_text: None,
        };
        let txn = service
            .create_transaction(&user, input, None)
            .await
            .expect("create txn");
        let id = txn.id;

        let s1 = service.clone();
        let s2 = service.clone();
        let u1 = user.clone();
        let u2 = user.clone();
        let (r1, r2) = tokio::join!(
            s1.confirm_transaction(&u1, id, None),
            s2.confirm_transaction(&u2, id, None),
        );
        let oks = [r1.is_ok(), r2.is_ok()];
        assert_eq!(
            oks.iter().filter(|x| **x).count(),
            1,
            "exactly one concurrent confirm must succeed"
        );

        let count: i64 =
            sqlx::query("SELECT COUNT(*) AS c FROM ledger_entries WHERE transaction_id = $1")
                .bind(id.as_uuid())
                .fetch_one(&pool)
                .await
                .expect("count ledger")
                .try_get("c")
                .unwrap_or(0);
        assert_eq!(count, 1, "ledger must have exactly one entry");

        sqlx::query("DELETE FROM ledger_entries WHERE transaction_id = $1")
            .bind(id.as_uuid())
            .execute(&pool)
            .await
            .ok();
        sqlx::query("DELETE FROM transactions WHERE id = $1")
            .bind(id.as_uuid())
            .execute(&pool)
            .await
            .ok();
    }

    #[tokio::test]
    async fn concurrent_reverse_single() {
        let Some(url) = test_url() else {
            eprintln!("skipping DB test: set TEST_DATABASE_URL or DATABASE_URL");
            return;
        };
        let pool = PgPool::connect(&url).await.expect("connect test db");
        let service = FinanceService::new(pool.clone());
        let user = format!("crev-{}", Uuid::new_v4());

        sqlx::query("INSERT INTO user_roles (user_id, role) VALUES ($1, 'admin') ON CONFLICT (user_id) DO NOTHING")
            .bind(&user).execute(&pool).await.ok();

        let acct = service
            .find_account_by_currency(Currency::AFN)
            .await
            .expect("account lookup")
            .expect("account exists");

        let input = CreateTransaction {
            user_id: user.clone(),
            financial_account_id: Some(acct.id),
            contact_id: None,
            project_id: None,
            transaction_type: "expense".to_string(),
            amount: Decimal::from(75),
            currency: Currency::AFN,
            description: Some("concurrent reverse test".to_string()),
            description_dari: None,
            original_message_id: None,
            original_text: None,
            transaction_date: chrono::Utc::now().naive_utc().date(),
            shamsi_date_text: None,
        };
        let txn = service
            .create_transaction(&user, input, None)
            .await
            .expect("create txn");
        let posted = service
            .confirm_transaction(&user, txn.id, None)
            .await
            .expect("confirm txn");
        let id = posted.id;

        let s1 = service.clone();
        let s2 = service.clone();
        let u1 = user.clone();
        let u2 = user.clone();
        let (r1, r2) = tokio::join!(
            s1.reverse_transaction(&u1, id, None, false, None),
            s2.reverse_transaction(&u2, id, None, false, None),
        );
        let oks = [r1.is_ok(), r2.is_ok()];
        assert_eq!(
            oks.iter().filter(|x| **x).count(),
            1,
            "exactly one concurrent reverse must succeed"
        );

        let count: i64 =
            sqlx::query("SELECT COUNT(*) AS c FROM transactions WHERE reversal_of_id = $1")
                .bind(id.as_uuid())
                .fetch_one(&pool)
                .await
                .expect("count reversals")
                .try_get("c")
                .unwrap_or(0);
        assert_eq!(count, 1, "exactly one reversal row must exist");

        sqlx::query("DELETE FROM transactions WHERE user_id = $1")
            .bind(&user)
            .execute(&pool)
            .await
            .ok();
    }
}

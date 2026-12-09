//! Optional AI-assisted skills module.
//!
//! The `ai_skills` feature (off by default) gates this entire module, so a
//! default build does not compile it at all and the default NLI path in
//! `message_processor.rs` is completely unchanged. When the feature is off,
//! `inventory_stub.rs` documents the intended no-op contract.
//!
//! Each skill is pure interpretation: it turns an AI `UnderstandResponse` plus
//! the original user text into a structured payload that maps onto the existing
//! `NormalizedCommand` / `CommandEngine` / `FinanceService` contracts. Skills
//! never touch the database, never generate SQL, and never bypass RBAC,
//! idempotency, confirmation, or audit controls.

#[cfg(feature = "ai_skills")]
pub mod inventory;

#[cfg(not(feature = "ai_skills"))]
pub mod inventory_stub;

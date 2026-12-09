//! Universal memory module for Yakhshi Assistant.
//! Save-anything records with categories, tags, relationships, and retrieval.

pub mod models;
pub mod service;

// Re-export
pub use models::*;
pub use service::MemoryService;

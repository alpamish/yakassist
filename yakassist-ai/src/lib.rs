//! AI provider abstraction for Yakhshi Assistant.
//! Defines the AiProvider trait and cloud provider implementations.

pub mod provider;

// Re-export
pub use provider::AiProvider;
pub use provider::{
    CloudProvider, CorrectRequest, CorrectResponse, HealthResponse, RespondRequest,
    RespondResponse, TranscribeRequest, TranscribeResponse, UnderstandRequest, UnderstandResponse,
};

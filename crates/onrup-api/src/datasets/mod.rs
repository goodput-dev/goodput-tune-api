//! Datasets pipeline. Upload → validate → format-adapt.
//!
//! M5 ships:
//! - Multipart upload to s3://onrup-<tenant>/datasets/<id>/raw/<filename>
//! - Inline LLM-judge stub (always passes; emits a structured _report.json)
//! - Inline format adapter (`jsonl-sharegpt → sft-chatml`) running in-process
//!
//! M6 swaps the inline path for the q_validate_dataset / q_format_adapt
//! queue + worker pattern.

pub mod adapters;
pub mod judge;
pub mod routes;
pub mod uploads;

/// Dataset state machine string labels. Mirrors `onrup_core::fsm::dataset`.
pub const STATE_UPLOADING: &str = "Uploading";
pub const STATE_VALIDATING: &str = "Validating";
pub const STATE_VALIDATION_FAILED: &str = "ValidationFailed";
pub const STATE_READY: &str = "Ready";
pub const STATE_FORMATTED: &str = "Formatted";

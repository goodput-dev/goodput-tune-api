//! Top-level error type for the workspace.

use thiserror::Error;

/// Crate-level result alias.
pub type Result<T, E = OnrupError> = core::result::Result<T, E>;

#[derive(Debug, Error)]
pub enum OnrupError {
    #[error("invalid state transition: {0}")]
    InvalidTransition(String),

    #[error("template error: {0}")]
    Template(String),

    #[error("invariant violated: {0}")]
    Invariant(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("io error: {0}")]
    Io(String),

    #[error("other: {0}")]
    Other(String),
}

impl OnrupError {
    pub fn invariant(msg: impl Into<String>) -> Self {
        Self::Invariant(msg.into())
    }
}

impl From<std::io::Error> for OnrupError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

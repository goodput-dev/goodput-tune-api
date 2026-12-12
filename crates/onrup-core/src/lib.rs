//! `onrup-core` — types, IDs, errors, state machines.
//!
//! This crate is the foundation. It has zero internal dependencies and is
//! `no_std`-friendly where possible. Every other crate depends on it.

#![forbid(unsafe_code)]

pub mod contracts;
pub mod data;
pub mod error;
pub mod fsm;
pub mod ids;
pub mod operations;
pub mod time;

pub use error::{OnrupError, Result};

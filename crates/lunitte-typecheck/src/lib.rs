//! Static type, capability, and error-propagation checker for Lunitte v0.1.

pub mod checker;

pub use checker::{TypeError, check_program};

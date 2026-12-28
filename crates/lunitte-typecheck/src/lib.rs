//! Static semantic and type checker for Lunitte.

mod body;
pub mod checker;
mod exhaustive;
mod facts;
mod formats;
mod reflect;
mod types;

pub use checker::{Diagnostic, PRELUDE, TypeError, analyze, check_located, check_program};
pub use facts::Facts;
pub use reflect::Reflect;
pub use types::Type;

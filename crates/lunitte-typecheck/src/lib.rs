//! Static semantic and type checker for Lunitte.

mod advice;
mod body;
pub mod checker;
mod exhaustive;
mod facts;
mod flow;
mod formats;
mod reflect;
mod types;

pub use checker::{
    Diagnostic, PRELUDE, PROBE, TypeError, analyze, check_located, check_program, members,
};
pub use facts::{Facts, Warning};
pub use reflect::Reflect;
pub use types::{Member, Type};

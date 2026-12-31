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
    partial_facts,
};
pub use facts::{Binding, Facts, MemberUse, Warning};
pub use reflect::Reflect;
pub use types::{Member, Type};

//! Platform-agnostic Format Registry and declarative `format`/`inspect` evaluator.

pub mod eval;
pub mod registry;

pub use eval::{IdentityReport, InspectReport, StructureReport, Value, inspect_format};
pub use registry::FormatRegistry;

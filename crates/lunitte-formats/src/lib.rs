//! Platform-agnostic Format Registry and declarative `format`/`inspect` evaluator.

pub mod eval;
pub mod registry;

pub use eval::{
    Codecs, IdentityReport, InspectReport, NoCodecs, StructureReport, Value, decode_at,
    inspect_format, inspect_with, quad_to_f64,
};
pub use registry::FormatRegistry;

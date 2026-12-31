//! Platform-agnostic Format Registry and declarative `format`/`inspect` evaluator.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). The engine behind `inspect` and `format`. Entry points: [`FormatRegistry`] and [`inspect_format`].

pub mod eval;
pub mod registry;
pub mod zip;

pub use eval::{
    Codecs, IdentityReport, InspectReport, NoCodecs, Saved, StructureReport, Value, decode_at,
    inspect_format, inspect_with, quad_from_f64, quad_from_int, quad_to_f64,
};
pub use registry::FormatRegistry;

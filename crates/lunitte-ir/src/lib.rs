//! The typed form of a checked program: every value is a run of 64-bit words
//! whose kinds are known before it runs. `lower` builds it, `vm` runs it, and
//! `lunitte build` turns it into machine code.
//!
//! **Stability: Internal** (see `docs/reference/api-stability.md`). The IR it defines is private: it has no stable form.

// Registers, offsets and layouts are `u32` and heap words hold narrower values:
// the casts cut what is known to be zero. The large matches over the syntax and
// the instructions read better whole.
#![allow(
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    clippy::similar_names,
    // Float arithmetic is the language's: IEEE equality, rounding, checked casts.
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss
)]

pub mod blob;
pub mod codecs;
pub mod decode;
pub mod files;
pub mod heap;
pub mod ir;
pub mod limits;
mod lower;
mod tidy;
pub mod vm;
pub mod wide;

pub use lower::{LowerError, Test, lower, lower_all, lower_codecs, lower_tests};

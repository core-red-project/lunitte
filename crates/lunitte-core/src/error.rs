//! Typed error taxonomy for Lunitte I/O, bounds, parsing, integrity, and capabilities.

use crate::types::{ByteCount, Length, Offset};
use std::fmt;

/// Errors raised by host I/O operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IoError {
    NotFound(String),
    PermissionDenied(String),
    UnexpectedEof,
    ConcurrentModification,
    ClosedResource,
    Other(String),
}

/// Errors raised when accessing out-of-bounds binary ranges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BoundsError {
    pub offset: Offset,
    pub requested: Length,
    pub available: ByteCount,
}

/// Errors raised while decoding or validating binary layouts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    UnexpectedTag {
        expected: Vec<u8>,
        actual: Vec<u8>,
    },
    InvalidLength(Length),
    TruncatedStructure,
    /// A `== value` constraint did not hold.
    ConstraintFailed,
    /// A repeated element consumed no bytes, so parsing would never end.
    NoProgress,
    /// The file declares more values than the evaluator will materialize.
    LimitExceeded,
    /// An integer is negative or overflows where it is used.
    InvalidValue,
}

/// Errors raised by checksum or structural integrity verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrityError {
    pub algorithm: &'static str,
    pub expected: u64,
    pub actual: u64,
}

/// Errors raised when a function lacks required read or write capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityError {
    MissingRead(String),
    MissingWrite(String),
}

/// Unified error envelope for runtime operations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LunitteError {
    Io(IoError),
    Bounds(BoundsError),
    Parse(ParseError),
    Integrity(IntegrityError),
    Capability(CapabilityError),
    /// The format declaration itself is wrong; says nothing about the file.
    Spec(String),
}

impl From<IoError> for LunitteError {
    fn from(value: IoError) -> Self {
        Self::Io(value)
    }
}

impl From<BoundsError> for LunitteError {
    fn from(value: BoundsError) -> Self {
        Self::Bounds(value)
    }
}

impl From<ParseError> for LunitteError {
    fn from(value: ParseError) -> Self {
        Self::Parse(value)
    }
}

impl From<IntegrityError> for LunitteError {
    fn from(value: IntegrityError) -> Self {
        Self::Integrity(value)
    }
}

impl From<CapabilityError> for LunitteError {
    fn from(value: CapabilityError) -> Self {
        Self::Capability(value)
    }
}

impl fmt::Display for IoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(path) => write!(f, "resource not found: {path}"),
            Self::PermissionDenied(path) => write!(f, "permission denied: {path}"),
            Self::UnexpectedEof => write!(f, "unexpected end of resource"),
            Self::ConcurrentModification => write!(f, "resource modified during inspection"),
            Self::ClosedResource => write!(f, "operation on closed resource"),
            Self::Other(msg) => write!(f, "i/o error: {msg}"),
        }
    }
}

//! Runs a user's `Codec<T>` for the format engine. Each decode gets a machine
//! of its own that sees only the bytes to decode: no capabilities, no files.

use crate::bytecode::Module;
use crate::natives::Slice;
use crate::value::{Fields, FileObj, Obj, Source, Value};
use crate::vm::{RunError, Vm};
use lunitte_core::{CapSet, Length, LunitteError, ParseError, ResourceId};
use lunitte_formats::Codecs;
use std::cell::RefCell;
use std::sync::Arc;

/// A codec may decode through codecs again, each on a machine of its own.
const MAX_NESTING: u32 = 16;

/// The codecs a compiled program declares.
pub struct UserCodecs<'m> {
    module: &'m Module,
    stress: bool,
    /// How many codecs are running below this one.
    depth: u32,
    /// What the codecs `emit`, in order.
    output: RefCell<Vec<u8>>,
    /// A codec that stopped with a defect.
    trap: RefCell<Option<String>>,
}

impl<'m> UserCodecs<'m> {
    #[must_use]
    pub fn new(module: &'m Module) -> Self {
        Self {
            module,
            stress: false,
            depth: 0,
            output: RefCell::default(),
            trap: RefCell::default(),
        }
    }

    pub(crate) fn nested(module: &'m Module, stress: bool, depth: u32) -> Self {
        Self {
            stress,
            depth,
            ..Self::new(module)
        }
    }

    /// Everything the codecs emitted.
    #[must_use]
    pub fn take_output(&self) -> Vec<u8> {
        self.output.take()
    }

    /// The defect that stopped a codec, if one did.
    #[must_use]
    pub fn take_trap(&self) -> Option<String> {
        self.trap.take()
    }

    fn run(&self, name: &str, input: &[u8]) -> Option<Result<(Value_, u64), RunError>> {
        let ty = *self.module.type_ids.get(name)?;
        let info = &self.module.types[ty as usize];
        let decode = *info.methods.get("decode")?;
        let mut host = Slice(input);
        let mut out = self.output.borrow_mut();
        let mut vm = Vm::new(self.module, &mut host, CapSet::new(), &mut *out);
        vm.codec_depth = self.depth + 1;
        if self.stress {
            vm.heap.stress();
        }
        let codec = vm.alloc(Obj::Instance(ty, Fields::Many(Vec::new())));
        let Value::Obj(file) = vm.alloc(Obj::File(Box::new(FileObj {
            path: "codec input".into(),
            source: Source::Open(ResourceId(0)),
            closed: false,
        }))) else {
            return None;
        };
        let cursor = vm.alloc(Obj::Cursor { file, position: 0 });
        let Value::Obj(handle) = cursor else {
            return None;
        };
        // The cursor stays reachable, to see how far the codec read.
        let result = vm.call(decode, vec![codec, cursor.clone()], cursor);
        Some(result.and_then(|value| {
            let read = match vm.object(handle) {
                Ok(&Obj::Cursor { position, .. }) => position,
                _ => 0,
            };
            let value = vm.export(&value, 0).map_err(|message| RunError::Trap {
                message,
                module: String::new(),
                span: None,
            })?;
            Ok((value, read))
        }))
    }
}

type Value_ = lunitte_formats::Value;

impl Codecs for UserCodecs<'_> {
    fn has(&self, name: &str) -> bool {
        self.module.type_ids.get(name).is_some_and(|t| {
            self.module.types[*t as usize]
                .methods
                .contains_key("decode")
        })
    }

    fn decode(&self, name: &str, input: &[u8]) -> Result<Value_, LunitteError> {
        if self.depth >= MAX_NESTING {
            *self.trap.borrow_mut() = Some("codecs nested too deeply".to_owned());
            return Err(ParseError::InvalidValue.into());
        }
        match self.run(name, input) {
            Some(Ok((value, read))) if read == input.len() as u64 => Ok(value),
            Some(Ok(_)) => Err(ParseError::InvalidLength(Length(input.len() as u64)).into()),
            Some(Err(RunError::Trap { message, .. })) => {
                *self.trap.borrow_mut() = Some(format!("in codec `{name}`: {message}"));
                Err(ParseError::InvalidValue.into())
            }
            _ => Err(ParseError::InvalidValue.into()),
        }
    }
}

impl Vm<'_> {
    /// A value a codec returned, as the format engine holds it.
    fn export(&self, value: &Value, depth: usize) -> Result<Value_, String> {
        let value = self.deref(value.clone()).map_err(|_| "dangling value")?;
        Ok(match &value {
            Value::Bool(b) => Value_::Bool(*b),
            Value::Int(..) | Value::Wide(..) => match value.as_int() {
                Some((v, t)) if t.bits >= 128 && !t.signed => Value_::Wide(v.cast_unsigned()),
                Some((v, _)) => Value_::Int(v),
                None => return Err("not a number".to_owned()),
            },
            Value::Float(f, _) => Value_::Float(f.to_bits()),
            Value::Quad(q) => Value_::Quad(**q),
            Value::Str(s) => Value_::Str(Arc::new(String::clone(s))),
            Value::Bytes(b) => Value_::Bytes(Arc::new(b.to_vec())),
            Value::Obj(h) if depth < 32 => match self.object(*h) {
                Ok(Obj::Array(items)) => Value_::List(
                    items
                        .iter()
                        .map(|v| self.export(v, depth + 1))
                        .collect::<Result<_, _>>()?,
                ),
                _ => return Err("a codec returns numbers, text, bytes, or arrays".to_owned()),
            },
            _ => return Err("a codec returns numbers, text, bytes, or arrays".to_owned()),
        })
    }
}

//! A program's `Codec`s as the format engine calls them, for reading a file
//! with no program running. Each decode gets a VM of its own, which sees only
//! the bytes to decode: no capabilities, no files.

use crate::files::Files;
use crate::ir::Program;
use crate::vm::Vm;
use lunitte_core::{
    ByteCount, CapSet, DirEntry, HostAdapter, IoError, LunitteError, Offset, OpenMode, ParseError,
    ResourceId, ResourceStat,
};
use lunitte_formats::{Codecs, Value};
use std::cell::RefCell;

struct NoFiles;

fn denied<T>() -> Result<T, IoError> {
    Err(IoError::PermissionDenied("a codec has no files".to_owned()))
}

impl HostAdapter for NoFiles {
    fn open(&mut self, _: &str, _: OpenMode, _: &CapSet) -> Result<ResourceId, IoError> {
        denied()
    }
    fn read_at(&mut self, _: ResourceId, _: Offset, _: &mut [u8]) -> Result<ByteCount, IoError> {
        denied()
    }
    fn write_all_at(&mut self, _: ResourceId, _: Offset, _: &[u8]) -> Result<(), IoError> {
        denied()
    }
    fn flush(&mut self, _: ResourceId) -> Result<(), IoError> {
        denied()
    }
    fn close(&mut self, _: ResourceId) -> Result<(), IoError> {
        denied()
    }
    fn stat(&self, _: ResourceId) -> Result<ResourceStat, IoError> {
        denied()
    }
    fn list_dir(&self, _: &str, _: &CapSet) -> Result<Vec<DirEntry>, IoError> {
        denied()
    }
}

/// The codecs of a program that `lower_codecs` gave.
pub struct UserCodecs<'p> {
    program: &'p Program,
    /// What the codecs `emit`, in order.
    output: RefCell<Vec<u8>>,
    /// A codec that stopped with a defect.
    trap: RefCell<Option<String>>,
}

impl<'p> UserCodecs<'p> {
    #[must_use]
    /// Ready to run the codecs of `program`.
    pub fn new(program: &'p Program) -> Self {
        Self {
            program,
            output: RefCell::default(),
            trap: RefCell::default(),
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
}

impl Codecs for UserCodecs<'_> {
    fn has(&self, name: &str) -> bool {
        self.program.codecs.iter().any(|c| c == name)
    }

    fn decode(&self, name: &str, input: &[u8]) -> Result<Value, LunitteError> {
        let failed = || Err(ParseError::InvalidValue.into());
        let Some(codec) = self.program.codecs.iter().position(|c| c == name) else {
            return failed();
        };
        let files = Files::new(
            Box::new(NoFiles),
            Vec::new(),
            self.program.tables(),
            self.program.formats.clone(),
        );
        let mut files = match files {
            Ok(files) => files,
            Err(message) => {
                *self.trap.borrow_mut() = Some(message);
                return failed();
            }
        };
        files.want(codec, input.to_vec());
        let mut out = Vec::new();
        let mut vm = Vm::new(self.program, &mut out);
        vm.files(files);
        let done = vm.call(self.program.codec_entries[codec]);
        let answer = vm.into_files().and_then(|mut files| files.answer());
        self.output.borrow_mut().extend(out);
        match (done, answer) {
            (Err(trap), _) => {
                *self.trap.borrow_mut() = Some(trap.message);
                failed()
            }
            (Ok(()), Some(answer)) => answer.map_err(Into::into),
            (Ok(()), None) => failed(),
        }
    }
}

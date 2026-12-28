//! The machine under a compiled program: it interprets until a call to a
//! function that exists as native code. Frames, the collector, `defer` and
//! traps are the interpreter's own.

use crate::bytecode::{Module, Scalar};
use crate::value::Value;
use crate::vm::{Fault, MAX_FRAMES, RunError, Vm};
use lunitte_core::HostAdapter;
use std::io::Write;

/// The depth at which compiled calls stop, as interpreted ones do.
#[must_use]
pub fn native_depth() -> usize {
    MAX_FRAMES
}

pub struct Machine<'a> {
    vm: Vm<'a>,
    module: &'a Module,
    failed: Option<RunError>,
    /// `main`, when it is compiled and has not been asked for yet.
    main: Option<u32>,
    /// What the next compiled `emit` writes.
    items: Vec<Value>,
    /// A trap found by compiled code, not yet unwound.
    pending: Option<RunError>,
}

impl<'a> Machine<'a> {
    /// A machine about to run `main`. `compiled` marks the functions that the
    /// caller has as native code.
    ///
    /// # Errors
    ///
    /// The arguments do not fit `main`.
    pub fn new(
        module: &'a Module,
        compiled: Vec<bool>,
        host: &'a mut dyn HostAdapter,
        args: &[String],
        out: &'a mut dyn Write,
    ) -> Result<Self, RunError> {
        let (mut vm, main, values) = crate::prepare(module, host, args, out, false)?;
        let native = compiled.get(main as usize) == Some(&true);
        vm.compiled = compiled;
        if !native {
            vm.start(main, values)?;
        }
        Ok(Self {
            vm,
            module,
            failed: None,
            main: native.then_some(main),
            items: Vec::new(),
            pending: None,
        })
    }

    /// Runs until the program ends or wants a compiled function, whose
    /// arguments [`Self::scalar`] then reads.
    pub fn resume(&mut self) -> Option<u32> {
        if self.failed.is_some() {
            return None;
        }
        if self.main.is_some() {
            return self.main.take();
        }
        self.vm.resume().unwrap_or_else(|error| {
            self.failed = Some(error);
            None
        })
    }

    /// The scalar `from_top` places below the top of the stack.
    pub fn scalar(&mut self, from_top: usize) -> i64 {
        self.vm.scalar(from_top)
    }

    /// The address and length of the bytes `from_top` places below the top.
    #[must_use]
    pub fn bytes(&self, from_top: usize) -> (usize, usize) {
        self.vm.bytes_at(from_top)
    }

    /// Adds a value to what [`Self::emit`] writes next.
    pub fn item(&mut self, code: u32, bits: i64) {
        self.items.push(Scalar::value(code, bits));
    }

    /// Writes the values given to [`Self::item`], as a tuple or alone. `false`
    /// if they could not be written.
    pub fn emit(&mut self, tuple: bool) -> bool {
        let items = std::mem::take(&mut self.items);
        self.vm.emit_items(items, tuple).is_ok()
    }

    /// Replaces the `args` of a compiled call by its result.
    pub fn returned(&mut self, args: usize, code: u32, bits: i64) {
        self.vm.returned(args, Scalar::value(code, bits));
    }

    /// Frames in use, as compiled code counts its own calls against the limit.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.vm.depth()
    }

    /// Compiled code found that the instruction at `pc` of `function` cannot
    /// run on `a` and `b`. Running it here says why.
    pub fn fault(&mut self, function: u32, pc: usize, a: (u32, i64), b: (u32, i64)) {
        let f = &self.module.functions[function as usize];
        // `a.0 == u32::MAX` says the call depth ran out: nothing to repeat.
        let found = f
            .code
            .get(pc)
            .copied()
            .filter(|_| a.0 != u32::MAX)
            .and_then(|op| {
                let (a, b) = (Scalar::value(a.0, a.1), Scalar::value(b.0, b.1));
                self.vm.replay(op, a, b).err()
            });
        let message = match found {
            Some(Fault::Trap(message)) => message,
            _ => "stack overflow: calls nest too deeply".to_owned(),
        };
        self.pending = Some(RunError::Trap {
            message,
            module: f.module.clone(),
            span: f
                .spans
                .iter()
                .rfind(|(at, _)| *at as usize <= pc)
                .map(|s| s.1),
        });
    }

    /// Runs the pending `defer`s for a trap of compiled code.
    pub fn unwind(&mut self) {
        if let Some(found) = self.pending.take()
            && let Err(error) = self.vm.unwind_native(found)
        {
            self.failed = Some(error);
        }
    }

    /// How the run ended, and whether its output could be written.
    ///
    /// # Errors
    ///
    /// The error or trap that stopped the program.
    pub fn finish(mut self) -> (Result<(), RunError>, std::io::Result<()>) {
        let flushed = self.vm.flush();
        let trapped = self.vm.outcome();
        (self.failed.take().map_or(trapped, Err), flushed)
    }
}

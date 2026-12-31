//! What a program built by `lunitte build` calls: its heap, `emit` and
//! traps. There is no interpreter behind these.

// Every value crosses as `i64`, whatever it holds.
#![allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]

use lunitte_host_native::NativeHost;
use lunitte_ir::blob::Data;
use lunitte_ir::files::{Files, Outcome};
use lunitte_ir::heap::Heap;
use lunitte_ir::ir::{CmpOp, Native, Scan};
use lunitte_ir::limits::{Limits, MEMORY_EXCEEDED, MEMORY_VARIABLE, TIME_EXCEEDED, TIME_VARIABLE};
use lunitte_ir::vm::traceback;
use lunitte_ir::wide::WideOp;
use lunitte_syntax::Item;
use std::cell::RefCell;
use std::io::Write as _;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicI64, Ordering};

/// Set to collect before every allocation, to find missing roots.
const STRESS: &str = "LUNITTE_GC_STRESS";

/// The traps of compiled code, in the order it numbers them.
pub const TRAPS: [&str; 9] = [
    "arithmetic overflow",
    "division by zero",
    "shift by the width of the number or more",
    "the value does not fit the target type",
    "assertion failed",
    "stack overflow: calls nest too deeply",
    "no `match` arm applies",
    // Where `OUT_OF_BOUNDS` is, which is written apart.
    "",
    // Where `MISSING` is, written apart like `OUT_OF_BOUNDS`.
    "",
];
/// The trap whose message names a field: a constant byte string.
pub const MISSING: i64 = 8;
/// The trap whose message names the index.
pub const OUT_OF_BOUNDS: i64 = 7;

/// The words compiled code reads and writes itself, so that the frequent
/// questions cost no call. It must number them as `lunitte-native` does.
const BASE: usize = 0;
/// A function was left by a trap and its caller has not seen it.
const RAISED: usize = 1;
/// Where the roots are, how many there are and how many fit.
const ROOTS: usize = 2;
const TOP: usize = 3;
const FIT: usize = 4;
const CELLS: usize = 5;

struct State {
    heap: Heap,
    data: Data,
    cells: Box<[u64; CELLS]>,
    /// The references compiled code holds across a call that may move them:
    /// the first `cells[TOP]`.
    roots: Vec<u64>,
    words: Vec<u64>,
    /// Whether the last `lir_scan` had a sum that did not fit.
    overflowed: bool,
    out: std::io::BufWriter<std::io::Stdout>,
    /// The first trap, while the `defer`s run.
    trap: Option<String>,
    files: Files,
    /// The file operation whose result is not written yet.
    pending: Option<Outcome>,
    /// The words of the last one, or why it stopped.
    results: Vec<u64>,
    stopped: String,
    /// The sites of the calls above a trap, the innermost first.
    calls: Vec<usize>,
    /// How deep the next call of a trap that unwinds is made from.
    next: i64,
}

/// What unwinds the frames of a `--release` program after a trap.
struct Trapped;

thread_local! {
    static PAYLOAD: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

impl State {
    /// Says where the heap and the roots are now: both can move.
    fn moved(&mut self) {
        self.cells[BASE] = self.heap.words.as_mut_ptr().addr() as u64;
        self.cells[ROOTS] = self.roots.as_mut_ptr().addr() as u64;
        self.cells[FIT] = self.roots.len() as u64;
    }
}

fn with<T: Default>(run: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(|state| {
        state.as_mut().map_or_else(T::default, |state| {
            let found = run(state);
            state.moved();
            found
        })
    })
}

fn at(n: i64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

fn id(n: i64) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// Exits as `lunitte run` does: 2 after a trap, 1 after an error.
fn stop(message: &str, status: i32) -> ! {
    // What the program emitted comes before how it ended.
    with(|s| s.out.flush().is_ok());
    eprintln!("{message}");
    std::process::exit(status)
}

fn exceeded(message: &str) -> ! {
    stop(&format!("error: {message}"), 2)
}

/// The lines of the calls compiled code said a trap happened under.
fn calls() -> String {
    with(|s| {
        let calls: Vec<&str> = std::mem::take(&mut s.calls)
            .into_iter()
            .filter_map(|site| s.data.callers.get(site).map(String::as_str))
            .collect();
        traceback(&calls)
    })
}

fn describe(site: i64, trap: i64, index: i64) -> String {
    let place = with(|s| s.data.places.get(at(site)).cloned().unwrap_or_default());
    let message = if trap == OUT_OF_BOUNDS {
        format!("index {} is out of bounds", index.cast_unsigned())
    } else if trap == MISSING {
        let name = with(|s| s.data.bytes.get(at(index)).cloned().unwrap_or_default());
        format!("there is no `{}` here", String::from_utf8_lossy(&name))
    } else {
        TRAPS[at(trap).min(TRAPS.len() - 1)].to_owned()
    };
    let codec = with(|s| s.files.blame());
    let calls = calls();
    format!("{place} runtime error: {codec}{message}{calls}")
}

export! {
    fn lir_data(word: i64, len: i64) {
        PAYLOAD.with_borrow_mut(|p| p.extend(&word.to_le_bytes()[..at(len).min(8)]));
    }

    fn lir_test() -> i64 {
        i64::try_from(test_index()).unwrap_or(-1)
    }

    /// Returns the address of the cells.
    fn lir_start() -> i64 {
        let Some(data) = PAYLOAD.with_borrow(|p| Data::decode(p)) else {
            stop("error: this program was built wrong", 2);
        };
        let arguments = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let variable = |name| std::env::var(name).ok();
        let limits = Limits::parse(
            variable(MEMORY_VARIABLE).as_deref(),
            variable(TIME_VARIABLE).as_deref(),
        );
        let limits = match limits {
            Ok(limits) => limits,
            Err(message) => stop(&format!("error: {message}"), 2),
        };
        limits.apply();
        if let Some(time) = limits.time {
            // Built code does not look at the clock: another thread does.
            std::thread::spawn(move || {
                std::thread::sleep(time);
                eprintln!("error: {TIME_EXCEEDED}");
                std::process::exit(2);
            });
        }
        // Nothing may be left to write when a limit ends the program from
        // another thread.
        let buffer = if limits.time.is_some() { 0 } else { 8 << 10 };
        let host = Box::new(NativeHost::new());
        let formats = lunitte_syntax::lex(&data.formats)
            .ok()
            .and_then(|t| lunitte_syntax::parse(&t).ok());
        let Some(formats) = formats else {
            stop("error: this program was built wrong", 2);
        };
        let formats = formats
            .items
            .into_iter()
            .filter_map(|item| match item {
                Item::Format(format) => Some(format),
                _ => None,
            })
            .collect();
        let mut tables = data.tables.clone();
        if !data.tests.is_empty() {
            let Some(grants) = data.tests.get(test_index()) else {
                stop("error: no such test", 2);
            };
            tables.grants.clone_from(grants);
        }
        let files = match Files::new(host, arguments, tables, formats) {
            Ok(files) => files,
            Err(message) => stop(&format!("error: {message}"), 2),
        };
        let mut heap = Heap::new(data.layouts.clone());
        heap.stress = std::env::var_os(STRESS).is_some();
        let mut state = State {
            heap,
            data,
            cells: Box::new([0; CELLS]),
            roots: vec![0; 1 << 12],
            words: Vec::new(),
            overflowed: false,
            out: std::io::BufWriter::with_capacity(buffer, std::io::stdout()),
            trap: None,
            files,
            pending: None,
            results: Vec::new(),
            stopped: String::new(),
            calls: Vec::new(),
            next: -1,
        };
        state.moved();
        let cells = state.cells.as_mut_ptr().addr() as i64;
        STATE.set(Some(state));
        cells
    }

    /// Makes room for `more` roots above those there are.
    fn lir_more_roots(more: i64) {
        with(|s| {
            let need = at(s.cells[TOP] as i64) + at(more);
            s.roots.resize(need * 2, 0);
        });
    }

    /// Whether `lir_collect` is needed before taking `need` words.
    fn lir_need(need: i64) -> i64 {
        with(|s| i64::from(!s.heap.fits(at(need))))
    }

    fn lir_collect(need: i64) {
        let fits = with(|s| {
            let top = at(s.cells[TOP] as i64);
            s.heap.collect(at(need), s.roots[..top].iter_mut())
        });
        if !fits {
            exceeded(MEMORY_EXCEEDED);
        }
    }

    /// A new object of `words` words, or 0 when it takes a collection first.
    fn lir_try_new(layout: i64, words: i64) -> i64 {
        with(|s| {
            if s.heap.fits(at(words)) {
                s.heap.new_fixed(id(layout)).cast_signed()
            } else {
                0
            }
        })
    }

    fn lir_new(layout: i64) -> i64 {
        with(|s| s.heap.new_fixed(id(layout)).cast_signed())
    }

    fn lir_new_list(layout: i64) -> i64 {
        with(|s| s.heap.new_list(id(layout)).cast_signed())
    }

    fn lir_bytes(content: i64) -> i64 {
        with(|s| s.heap.new_bytes(1, &s.data.bytes[at(content)]).cast_signed())
    }

    fn lir_push_needs(list: i64) -> i64 {
        with(|s| s.heap.push_needs(list.cast_unsigned()) as i64)
    }

    fn lir_extend(list: i64) {
        with(|s| s.heap.extend(list.cast_unsigned()));
    }

    fn lir_clone_needs(object: i64) -> i64 {
        with(|s| s.heap.clone_needs(object.cast_unsigned()) as i64)
    }

    fn lir_clone(object: i64) -> i64 {
        with(|s| s.heap.deep_clone(object.cast_unsigned()).cast_signed())
    }

    fn lir_bytes_eq(a: i64, b: i64) -> i64 {
        with(|s| i64::from(s.heap.same_bytes(a.cast_unsigned(), b.cast_unsigned())))
    }

    /// `Inst::Scan`. A sum that does not fit is told by `lir_overflowed`.
    fn lir_scan(op: i64, list: i64, value: i64) -> i64 {
        with(|s| {
            let op = Scan::numbered(op.cast_unsigned());
            let found = s.heap.scan(op, list.cast_unsigned(), value.cast_unsigned());
            s.overflowed = found.is_none();
            found.unwrap_or(0).cast_signed()
        })
    }

    fn lir_overflowed() -> i64 {
        with(|s| i64::from(s.overflowed))
    }

    /// One word of what the next `lir_emit` shows.
    fn lir_word(word: i64) {
        with(|s| s.words.push(word.cast_unsigned()));
    }

    fn lir_emit(shape: i64) {
        let written = with(|s| {
            let text = s.heap.show(&s.data.shapes, id(shape), &s.words);
            s.words.clear();
            writeln!(s.out, "{text}").is_ok()
        });
        if !written {
            stop("error: cannot write output", 2);
        }
    }

    fn lir_trap(site: i64, trap: i64, index: i64) {
        stop(&describe(site, trap, index), 2);
    }

    fn lir_raise(site: i64, trap: i64, index: i64) {
        let message = describe(site, trap, index);
        with(|s| {
            s.trap.get_or_insert(message);
            s.cells[RAISED] = 1;
        });
    }

    /// Whether a frame at `sp` leaves the stack too little room. `main` calls
    /// it first, which says where the stack starts.
    fn lir_deep(sp: i64) -> i64 {
        /// Under the stack the program starts its thread with.
        const ROOM: i64 = 56 << 20;
        /// For the `defer`s of a stack that overflowed.
        const SPARE: i64 = 1 << 20;
        static BASE: AtomicI64 = AtomicI64::new(0);
        let base = match BASE.compare_exchange(0, sp, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => sp,
            Err(first) => first,
        };
        let spare = with(|s| if s.trap.is_some() { SPARE } else { 0 });
        i64::from(base - sp > ROOM + spare)
    }

    fn lir_trapped() -> i64 {
        with(|s| i64::from(s.trap.is_some()))
    }

    fn lir_fail(shape: i64, error: i64) {
        let shown = with(|s| {
            s.heap
                .show(&s.data.shapes, id(shape), &[error.cast_unsigned()])
        });
        stop(&format!("error: `main` failed with {shown}"), 1);
    }

    fn lir_frem(a: i64, b: i64) -> i64 {
        let float = |v: i64| f64::from_bits(v.cast_unsigned());
        (float(a) % float(b)).to_bits().cast_signed()
    }

    fn lir_io(op: i64, a: i64, b: i64, c: i64) -> i64 {
        with(|s| {
            let args = [a, b, c].map(i64::cast_unsigned);
            let outcome = s
                .files
                .run(Native::numbered(op.cast_unsigned()), &mut s.heap, &args);
            if let Outcome::Trap(message) = outcome {
                s.stopped = message;
                return -1;
            }
            s.files.name(&mut s.heap);
            let need = outcome.need() as i64;
            s.pending = Some(outcome);
            need
        })
    }

    fn lir_io_done() {
        with(|s| {
            if let Some(outcome) = s.pending.take() {
                s.results = outcome.write(&mut s.heap);
            }
        });
    }

    fn lir_wide(op: i64) -> i64 {
        with(|s| {
            let found = lunitte_ir::wide::apply(WideOp::numbered(op.cast_unsigned()), &s.words);
            s.words.clear();
            match found {
                Ok(words) => {
                    s.results = words.to_vec();
                    0
                }
                Err(trap) => trap as i64 + 1,
            }
        })
    }

    fn lir_compare(shape: i64, op: i64) -> i64 {
        const OPS: [CmpOp; 6] = [
            CmpOp::Eq,
            CmpOp::Ne,
            CmpOp::Lt,
            CmpOp::Le,
            CmpOp::Gt,
            CmpOp::Ge,
        ];
        with(|s| {
            let op = OPS[at(op).min(OPS.len() - 1)];
            let found = s.heap.compare(&s.data.shapes, id(shape), op, &s.words);
            s.words.clear();
            i64::from(found)
        })
    }

    fn lir_ref_get(object: i64, position: i64) -> i64 {
        with(|s| s.heap.ref_get(object.cast_unsigned(), at(position)).cast_signed())
    }

    fn lir_ref_set(object: i64, position: i64, value: i64) {
        with(|s| {
            s.heap
                .ref_set(object.cast_unsigned(), at(position), value.cast_unsigned());
        });
    }

    fn lir_io_word(n: i64) -> i64 {
        with(|s| s.results.get(at(n)).copied().unwrap_or_default().cast_signed())
    }

    /// Says how deep the first call above the trap about to happen is made
    /// from. Only the first trap has its calls kept.
    fn lir_from(depth: i64) {
        with(|s| {
            if s.trap.is_none() {
                s.next = depth;
            }
        });
    }

    /// A function `depth` deep was left by a trap through its call at `site`.
    fn lir_called_at(site: i64, depth: i64) {
        with(|s| {
            if depth == s.next {
                s.calls.push(at(site));
                s.next -= 1;
            }
        });
    }

    /// Runs a `--release` program, and reports the trap that unwound it.
    fn lir_run(entry: extern "C-unwind" fn()) {
        if let Err(payload) = std::panic::catch_unwind(AssertUnwindSafe(|| entry())) {
            if !payload.is::<Trapped>() {
                stop("error: the runtime failed", 2);
            }
            let message = with(|s| s.trap.take().unwrap_or_default());
            stop(&format!("{message}{}", calls()), 2);
        }
    }

    fn lir_called(site: i64) {
        with(|s| s.calls.push(at(site)));
    }

    fn lir_io_trap(site: i64, unwinds: i64) {
        let calls = calls();
        let message = with(|s| {
            let place = s.data.places.get(at(site)).cloned().unwrap_or_default();
            format!(
                "{place} runtime error: {}{}{calls}",
                s.files.blame(),
                s.stopped
            )
        });
        if unwinds == 0 {
            stop(&message, 2);
        }
        with(|s| {
            s.trap.get_or_insert(message);
            s.cells[RAISED] = 1;
        });
    }

    /// The system gave no thread to run on.
    fn lir_no_thread() {
        stop("error: cannot start a thread to run on", 2);
    }

    fn lir_finish() -> i64 {
        if let Some(mut trap) = with(|s| s.trap.take()) {
            trap.push_str(&calls());
            stop(&trap, 2);
        }
        with(|s| i64::from(s.out.flush().is_err()))
    }
}

/// Which test a test build was asked to run. Only test builds read it.
fn test_index() -> usize {
    std::env::var("LUNITTE_TEST")
        .ok()
        .and_then(|i| i.parse().ok())
        .unwrap_or(usize::MAX)
}

export_unwinding! {
    /// [`lir_trap`], for the program that records its calls while unwinding.
    fn lir_throw(site: i64, trap: i64, index: i64) {
        let message = describe(site, trap, index);
        throw(message);
    }

    fn lir_io_throw(site: i64) {
        let message = with(|s| {
            let place = s.data.places.get(at(site)).cloned().unwrap_or_default();
            format!("{place} runtime error: {}{}", s.files.blame(), s.stopped)
        });
        throw(message);
    }
}

fn throw(message: String) -> ! {
    with(|s| s.trap = Some(message));
    std::panic::resume_unwind(Box::new(Trapped))
}

//! What a program built by `lunitte build` calls: its heap, `emit` and
//! traps. There is no interpreter behind these.

// Every value crosses as `i64`, whatever it holds.
#![allow(clippy::cast_possible_wrap, clippy::cast_possible_truncation)]

use lunitte_host_native::NativeHost;
use lunitte_ir::blob::Data;
use lunitte_ir::files::{Files, Outcome};
use lunitte_ir::heap::Heap;
use lunitte_ir::ir::{CmpOp, Native};
use lunitte_ir::wide::WideOp;
use lunitte_syntax::Item;
use std::cell::RefCell;
use std::io::Write as _;
use std::sync::atomic::{AtomicI64, Ordering};

/// Set to collect before every allocation, to find missing roots.
const STRESS: &str = "LUNITTE_GC_STRESS";

/// The traps of compiled code, in the order it numbers them.
pub const TRAPS: [&str; 10] = [
    "arithmetic overflow",
    "division by zero",
    "shift by the width of the number or more",
    "the value does not fit the target type",
    "assertion failed",
    "stack overflow: calls nest too deeply",
    "no `match` arm applies",
    // Where `OUT_OF_BOUNDS` is, which is written apart.
    "",
    "values nest too deeply to compare",
    // Where `MISSING` is, written apart like `OUT_OF_BOUNDS`.
    "",
];
/// The trap whose message names a field: a constant byte string.
pub const MISSING: i64 = 9;
/// The trap whose message names the index.
pub const OUT_OF_BOUNDS: i64 = 7;

struct State {
    heap: Heap,
    data: Data,
    /// The references compiled code holds across a call that may move them.
    roots: Vec<u64>,
    words: Vec<u64>,
    out: std::io::BufWriter<std::io::Stdout>,
    /// The first trap, while the `defer`s run.
    trap: Option<String>,
    /// A function was left by a trap and its caller has not seen it.
    raised: bool,
    files: Files,
    /// The file operation whose result is not written yet.
    pending: Option<Outcome>,
    /// The words of the last one, or why it stopped.
    results: Vec<u64>,
    stopped: String,
}

thread_local! {
    static PAYLOAD: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with<T: Default>(run: impl FnOnce(&mut State) -> T) -> T {
    STATE.with_borrow_mut(|state| state.as_mut().map_or_else(T::default, run))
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
    format!("{place} runtime error: {codec}{message}")
}

export! {
    fn lir_data(word: i64, len: i64) {
        PAYLOAD.with_borrow_mut(|p| p.extend(&word.to_le_bytes()[..at(len).min(8)]));
    }

    fn lir_test() -> i64 {
        i64::try_from(test_index()).unwrap_or(-1)
    }

    fn lir_start() {
        let Some(data) = PAYLOAD.with_borrow(|p| Data::decode(p)) else {
            stop("error: this program was built wrong", 2);
        };
        let arguments = std::env::args_os()
            .skip(1)
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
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
        STATE.set(Some(State {
            heap,
            data,
            roots: Vec::new(),
            words: Vec::new(),
            out: std::io::BufWriter::new(std::io::stdout()),
            trap: None,
            raised: false,
            files,
            pending: None,
            results: Vec::new(),
            stopped: String::new(),
        }));
    }

    fn lir_base() -> i64 {
        with(|s| s.heap.words.as_mut_ptr().addr() as i64)
    }

    /// Whether `lir_collect` is needed before taking `need` words.
    fn lir_need(need: i64) -> i64 {
        with(|s| i64::from(!s.heap.fits(at(need))))
    }

    fn lir_root(value: i64) {
        with(|s| s.roots.push(value.cast_unsigned()));
    }

    fn lir_unroot() -> i64 {
        with(|s| s.roots.pop().unwrap_or(0).cast_signed())
    }

    fn lir_collect(need: i64) {
        with(|s| s.heap.collect(at(need), s.roots.iter_mut()));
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
        with(|s| i64::from(s.heap.bytes(a.cast_unsigned()) == s.heap.bytes(b.cast_unsigned())))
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
            s.raised = true;
        });
    }

    fn lir_raised() -> i64 {
        with(|s| i64::from(s.raised))
    }

    fn lir_caught() {
        with(|s| s.raised = false);
    }

    fn lir_unwind() {
        with(|s| s.raised = true);
    }

    /// Whether a frame at `sp` leaves the stack too little room. `main` calls
    /// it first, which says where the stack starts.
    fn lir_deep(sp: i64) -> i64 {
        /// Under what the link asks for on macOS, and the usual limit elsewhere.
        const ROOM: i64 = if cfg!(target_os = "macos") {
            56 << 20
        } else {
            6 << 20
        };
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
            let outcome = s.files.run(Native::numbered(op.cast_unsigned()), &s.heap, &args);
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
            found.map_or(2, i64::from)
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

    fn lir_io_trap(site: i64, unwinds: i64) {
        let message = with(|s| {
            let place = s.data.places.get(at(site)).cloned().unwrap_or_default();
            format!("{place} runtime error: {}{}", s.files.blame(), s.stopped)
        });
        if unwinds == 0 {
            stop(&message, 2);
        }
        with(|s| {
            s.trap.get_or_insert(message);
            s.raised = true;
        });
    }

    fn lir_finish() -> i64 {
        if let Some(trap) = with(|s| s.trap.take()) {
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

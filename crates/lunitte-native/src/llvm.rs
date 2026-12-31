//! The same program as LLVM IR in text, for `clang` to compile: nothing of
//! LLVM is linked here. It keeps the checks and the runtime calls of the
//! Cranelift backend. Registers are `alloca`s, which LLVM promotes.

mod instruction;
mod memory;
mod numeric;

use crate::{DEPTH, LARGE_FRAME, RAISED, RUNTIME, STACK, UNREACHABLE, roots};
use lunitte_ir::ir::{Function, Program, Reg, Term};
use lunitte_ir::vm::MAX_FRAMES;
use std::fmt::Write as _;

/// The module of `program`. `data` is handed to the runtime at start.
#[must_use]
pub fn llvm(program: &Program, data: &[u8]) -> String {
    let mut out = String::from("@lun_cells = internal global ptr null\n");
    for (name, params, returns) in RUNTIME {
        let ret = if returns { "i64" } else { "void" };
        let params = vec!["i64"; params].join(", ");
        let _ = writeln!(out, "declare {ret} @{name}({params})");
    }
    for op in ["sadd", "uadd", "ssub", "usub", "smul", "umul"] {
        let _ = writeln!(
            out,
            "declare {{i64, i1}} @llvm.{op}.with.overflow.i64(i64, i64)"
        );
    }
    out.push_str("declare void @lir_run(ptr)\ndeclare i32 @__gcc_personality_v0(...)\n");
    out.push_str("declare i1 @llvm.expect.i1(i1, i1)\n");
    out.push_str("declare double @llvm.trunc.f64(double)\n");
    out.push_str("declare ptr @llvm.frameaddress.p0(i32 immarg)\n");
    for name in ["init", "setstacksize", "create", "join"] {
        let name = match name {
            "init" => "pthread_attr_init(ptr)",
            "setstacksize" => "pthread_attr_setstacksize(ptr, i64)",
            "create" => "pthread_create(ptr, ptr, ptr, ptr)",
            _ => "pthread_join(i64, ptr)",
        };
        let _ = writeln!(out, "declare i32 @{name}");
    }
    for (at, f) in program.functions.iter().enumerate() {
        out.push('\n');
        Code::new(program, f, at == program.main as usize).function(at, &mut out);
    }
    start(program, data, &mut out);
    out
}

/// What the program does, and `main`, which runs it on a thread with a stack of
/// a known size, so that deep recursion stops the same way on every system.
fn start(program: &Program, data: &[u8], out: &mut String) {
    let main = program.main;
    let returns = ret_type(program.functions[main as usize].returns);
    // Every frame has unwind tables: a trap goes up through them.
    let _ = write!(
        out,
        "\ndefine internal void @lun_entry() uwtable {{\n  \
         call {returns} @lun_{main}(i64 0, i64 0)\n  ret void\n}}\n"
    );
    out.push_str("\ndefine internal ptr @lun_start(ptr %unused) {\n");
    for chunk in data.chunks(8) {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        let _ = writeln!(
            out,
            "  call void @lir_data(i64 {}, i64 {})",
            i64::from_le_bytes(word),
            chunk.len()
        );
    }
    let _ = write!(
        out,
        "  %table = call i64 @lir_start()
  %cells = inttoptr i64 %table to ptr
  store ptr %cells, ptr @lun_cells
  call void @lir_run(ptr @lun_entry)
  %status = call i64 @lir_finish()
  %ended = inttoptr i64 %status to ptr
  ret ptr %ended
}}

define i32 @main(i32 %argc, ptr %argv) {{
  ; No system's `pthread_attr_t` is larger.
  %attr = alloca [16 x i64]
  %thread = alloca i64
  %ended = alloca i64
  call i32 @pthread_attr_init(ptr %attr)
  call i32 @pthread_attr_setstacksize(ptr %attr, i64 {STACK})
  %failed = call i32 @pthread_create(ptr %thread, ptr %attr, ptr @lun_start, ptr null)
  %refused = icmp ne i32 %failed, 0
  br i1 %refused, label %stop, label %run
stop:
  call void @lir_no_thread()
  br label %run
run:
  %id = load i64, ptr %thread
  call i32 @pthread_join(i64 %id, ptr %ended)
  %status = load i64, ptr %ended
  %code = trunc i64 %status to i32
  ret i32 %code
}}
"
    );
}

fn ret_type(returns: u32) -> String {
    match returns {
        0 => "void".to_owned(),
        1 => "i64".to_owned(),
        n => format!("{{{}}}", vec!["i64"; n as usize].join(", ")),
    }
}

/// One function being written. Values are the names of LLVM's, or constants.
struct Code<'a> {
    program: &'a Program,
    f: &'a Function,
    entry: bool,
    out: String,
    temps: u32,
    labels: u32,
    /// The label of the block being written.
    at: String,
    /// The depth of the first call above a trap made here.
    above: &'static str,
    /// Where a trap in the current block goes.
    pad: Option<u32>,
}

impl<'a> Code<'a> {
    fn new(program: &'a Program, f: &'a Function, entry: bool) -> Self {
        Code {
            program,
            f,
            entry,
            out: String::new(),
            temps: 0,
            labels: 0,
            at: String::new(),
            above: "%caller",
            pad: None,
        }
    }

    fn line(&mut self, text: &str) {
        let _ = writeln!(self.out, "  {text}");
    }

    /// A new value that is `expression`.
    fn v(&mut self, expression: &str) -> String {
        self.temps += 1;
        let name = format!("%t{}", self.temps);
        self.line(&format!("{name} = {expression}"));
        name
    }

    fn label(&mut self) -> String {
        self.labels += 1;
        format!("L{}", self.labels)
    }

    fn place(&mut self, label: &str) {
        let _ = writeln!(self.out, "{label}:");
        label.clone_into(&mut self.at);
    }

    fn jump(&mut self, label: &str) {
        self.line(&format!("br label %{label}"));
    }

    fn branch(&mut self, condition: &str, yes: &str, no: &str) {
        self.line(&format!("br i1 {condition}, label %{yes}, label %{no}"));
    }

    fn get(&mut self, r: Reg) -> String {
        self.v(&format!("load i64, ptr %r{r}"))
    }

    fn set(&mut self, r: Reg, value: &str) {
        self.line(&format!("store i64 {value}, ptr %r{r}"));
    }

    fn rt(&mut self, name: &str, args: &[String]) -> String {
        let returns = RUNTIME.iter().any(|r| r.0 == name && r.2);
        let args: Vec<String> = args.iter().map(|a| format!("i64 {a}")).collect();
        let args = args.join(", ");
        if returns {
            self.v(&format!("call i64 @{name}({args})"))
        } else {
            self.line(&format!("call void @{name}({args})"));
            "0".to_owned()
        }
    }

    /// Calls function `function` of the program from `site`, returning its
    /// values. A trap that unwinds through the call records it, which costs
    /// nothing while there is no trap.
    fn invoke(&mut self, function: u32, values: &str, site: u32) -> Vec<String> {
        let returns = self.program.functions[function as usize].returns;
        let ty = ret_type(returns);
        // A program with `defer` returns from a trap instead: `check_raised`.
        let pads = (!self.program.unwinds).then(|| (self.label(), self.label()));
        let call = match &pads {
            Some((good, pad)) => {
                format!(
                    "invoke {ty} @lun_{function}({values}) to label %{good} unwind label %{pad}"
                )
            }
            None => format!("call {ty} @lun_{function}({values})"),
        };
        let all = if returns == 0 {
            self.line(&call);
            String::new()
        } else {
            self.v(&call)
        };
        if let Some((good, pad)) = pads {
            self.place(&pad);
            let caught = self.v("landingpad { ptr, i32 } cleanup");
            self.rt("lir_called_at", &[site.to_string(), "%depth".to_owned()]);
            self.line(&format!("resume {{ ptr, i32 }} {caught}"));
            self.place(&good);
        }
        match returns {
            0 => Vec::new(),
            1 => vec![all],
            n => (0..n)
                .map(|i| self.v(&format!("extractvalue {ty} {all}, {i}")))
                .collect(),
        }
    }

    fn function(mut self, at: usize, out: &mut String) {
        let f = self.f;
        let params: Vec<String> = ["i64 %depth".to_owned(), "i64 %site".to_owned()]
            .into_iter()
            .chain((0..f.params).map(|p| format!("i64 %p{p}")))
            .collect();
        let _ = writeln!(
            self.out,
            "define internal {} @lun_{at}({}) uwtable personality ptr @__gcc_personality_v0 {{",
            ret_type(f.returns),
            params.join(", ")
        );
        self.place("entry");
        for r in 0..f.refs.len() {
            self.line(&format!("%r{r} = alloca i64"));
            let value = if r < f.params as usize {
                format!("%p{r}")
            } else {
                "0".to_owned()
            };
            self.set(r as Reg, &value);
        }
        self.line("%base = alloca ptr");
        self.line("%table = load ptr, ptr @lun_cells");
        self.moved();
        self.line("%deeper = add i64 %depth, 1");
        self.depth();
        self.jump("b0");

        let roots = roots(f);
        for (n, block) in f.blocks.iter().enumerate() {
            self.place(&format!("b{n}"));
            self.pad = block.pad;
            for (inst, roots) in block.code.iter().zip(&roots[n]) {
                self.instruction(inst, roots);
            }
            self.end(&block.end);
        }
        out.push_str(&self.out);
        out.push_str("}\n");
    }

    /// Stops a program whose calls nest too deeply.
    fn depth(&mut self) {
        self.line("%caller = add i64 %depth, -1");
        // Too deep a call is the trap of its caller, so the calls above start
        // one higher.
        self.line("%higher = add i64 %depth, -2");
        self.above = "%higher";
        let deep = self.v(&format!("icmp sge i64 %depth, {MAX_FRAMES}"));
        let (failed, good) = (self.label(), self.label());
        self.branch(&deep, &failed, &good);
        self.place(&failed);
        if self.program.unwinds {
            // Room for the `defer`s of a stack that overflowed.
            let trapped = self.rt("lir_trapped", &[]);
            let spare = self.v(&format!("mul i64 {trapped}, 64"));
            let limit = self.v(&format!("add i64 {spare}, {MAX_FRAMES}"));
            let over = self.v(&format!("icmp sge i64 %depth, {limit}"));
            let stop = self.label();
            self.branch(&over, &stop, &good);
            self.place(&stop);
        }
        self.pad = None;
        self.stop("%site", DEPTH, None);
        self.place(&good);
        // As the other backend: a large frame looks at the stack left, and so
        // does `main`, where it starts.
        if self.f.refs.len() > LARGE_FRAME || self.entry {
            let frame = self.v("call ptr @llvm.frameaddress.p0(i32 0)");
            let sp = self.v(&format!("ptrtoint ptr {frame} to i64"));
            let out = self.rt("lir_deep", &[sp]);
            let out = self.nonzero(&out);
            let (stop, good) = (self.label(), self.label());
            self.branch(&out, &stop, &good);
            self.place(&stop);
            self.stop("%site", DEPTH, None);
            self.place(&good);
        }
        self.above = "%caller";
    }

    fn end(&mut self, end: &Term) {
        match end {
            Term::Jump(to) => self.jump(&format!("b{to}")),
            Term::Branch(c, yes, no) => {
                let c = self.get(*c);
                let c = self.nonzero(&c);
                self.branch(&c, &format!("b{yes}"), &format!("b{no}"));
            }
            Term::Return(values) => {
                let values: Vec<String> = values.iter().map(|r| self.get(*r)).collect();
                match values.as_slice() {
                    [] => self.line("ret void"),
                    [one] => self.line(&format!("ret i64 {one}")),
                    all => {
                        let ty = ret_type(all.len() as u32);
                        let mut built = "undef".to_owned();
                        for (i, v) in all.iter().enumerate() {
                            built = self.v(&format!("insertvalue {ty} {built}, i64 {v}, {i}"));
                        }
                        self.line(&format!("ret {ty} {built}"));
                    }
                }
            }
            Term::Unreachable(site) => self.stop(&site.to_string(), UNREACHABLE, None),
            Term::Unwind => {
                self.set_cell(RAISED, "1");
                self.leave();
            }
        }
    }
}

//! `run` and the executable of `build` say the same, and what `expected/` keeps.
//! Both collect before every allocation, so a missed root shows.

mod files;
mod language;
mod tooling;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

type Outcome = (String, String, Option<i32>);

fn outcome(command: &mut Command) -> Outcome {
    // Linux refuses to run a file just written while a process another test is
    // starting still has it open: it is over in an instant.
    let out = loop {
        match command.output() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                std::thread::yield_now();
            }
            other => break other.unwrap_or_else(|e| panic!("{e}")),
        }
    };
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        out.status.code(),
    )
}

fn lunitte(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_lunitte"));
    command.current_dir(dir).args(args);
    command
}

/// A test run leaves the runtime's library in `deps/`, under a hashed name.
/// Built once: a second `cargo build` replaces the file while a link reads it.
fn runtime_library() -> PathBuf {
    static BUILT: OnceLock<PathBuf> = OnceLock::new();
    BUILT
        .get_or_init(|| {
            let built = Path::new(env!("CARGO_BIN_EXE_lunitte")).with_file_name("liblunitte_rt.a");
            // Always: a library left from an earlier build would be linked as it is.
            let mut cargo = Command::new(env!("CARGO"));
            cargo.args(["build", "-p", "lunitte-rt"]);
            if !cfg!(debug_assertions) {
                cargo.arg("--release");
            }
            assert!(cargo.status().is_ok_and(|s| s.success()));
            built
        })
        .clone()
}

/// Builds `target` in `dir` as `name`, and again with `--release`, returning
/// both executables. `LUNITTE_NO_CLANG` leaves the second out, on a machine
/// with no `clang`.
fn built(dir: &Path, target: &str, name: &str) -> Vec<PathBuf> {
    let release = format!("{name}-release");
    let mut builds = vec![(name, None)];
    if std::env::var_os("LUNITTE_NO_CLANG").is_none() {
        builds.push((release.as_str(), Some("--release")));
    }
    builds
        .into_iter()
        .map(|(name, flag)| {
            let mut args = vec!["build", target, "-o", name];
            args.extend(flag);
            let said = outcome(lunitte(dir, &args).env("LUNITTE_RT", runtime_library()));
            assert_eq!(said.2, Some(0), "{name}: {}{}", said.0, said.1);
            dir.join(name)
        })
        .collect()
}

/// What a program must say, kept in `expected/`. Set `LUNITTE_BLESS` to write
/// it again after a deliberate change.
fn expected(name: &str, said: &impl std::fmt::Debug) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/expected/{name}.txt"));
    let said = format!("{said:?}\n").replace("\\n", "\n");
    if std::env::var_os("LUNITTE_BLESS").is_some() {
        std::fs::write(&file, &said).unwrap_or_else(|e| panic!("{e}"));
    }
    let kept = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{name}: {e}"));
    assert_eq!(said, kept, "{name}");
}

/// What `run` and the built programs say, which must be the same and expected.
fn agrees(name: &str, source: &str) -> Outcome {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ir-{name}"));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let said = outcome(lunitte(&dir, &["run", "p.lun"]).env("LUNITTE_GC_STRESS", "1"));
    expected(name, &said);
    for program in built(&dir, "p.lun", "p") {
        let native = outcome(Command::new(&program).env("LUNITTE_GC_STRESS", "1"));
        assert_eq!(native, said, "{}\n{source}", program.display());
    }
    said
}

const OBJECTS: &str = r#"
struct Bag { name: str, items: []u64 }
impl Bag {
    fn add(&mut self, v: u64) { self.items.push(v); }
    fn total(&self) -> u64 { let mut t: u64 = 0; for v in self.items { t = t + v; } return t; }
}
class Node { pub let value: u64; pub let mut next: Node?; }
open class Shape { pub let id: u64; pub open fn area(&self) -> u64 { return 0; } }
class Square extends Shape {
    pub let side: u64;
    @override pub fn area(&self) -> u64 { return self.side * self.side; }
}
interface Named { fn name(&self) -> str; fn hello(&self) { emit ("hello", self.name()); } }
class Dog implements Named { pub fn name(&self) -> str { return "dog"; } }
struct Pair<T> { a: T, b: T }
fn swap<T>(p: Pair<T>) -> Pair<T> { return Pair { a: p.b, b: p.a }; }
fn build(n: u64) -> Node? {
    if n == 0 { return None; }
    let rest = build(n - 1);
    return Some(Node { value: n, next: rest });
}
fn walk(start: Node?) -> u64 {
    let mut total: u64 = 0;
    let mut at = start;
    while true {
        match at { Some(node) -> { total = total + node.value; at = node.next; }, None -> { break; }, }
    }
    return total;
}
fn main() {
    let mut bag = Bag { name: "numbers", items: [] };
    for i: u64 in 0..20 { bag.add(i); }
    let copy = bag;
    bag.add(100);
    emit (bag.total(), copy.total());
    emit copy;
    emit walk(build(30));
    let shapes: []Shape = [Square { id: 1, side: 3 }, Shape { id: 2 }, Square { id: 3, side: 5 }];
    let mut sum: u64 = 0;
    for s in shapes { sum = sum + s.area(); }
    emit sum;
    emit Dog { };
    let d = Dog { };
    d.hello();
    emit swap(Pair { a: "x", b: "y" });
    emit swap(Pair { a: 1, b: 2 });
    let mut grid: [][]u64 = [];
    for i: u64 in 0..5 { let mut row: []u64 = []; row.push(i); row.push(i * i); grid.push(row); }
    let before = grid;
    grid[2][1] = 99;
    emit grid;
    emit before;
    let mut bytes = b"abc";
    let kept = bytes;
    bytes.push(100);
    bytes[0] = 65;
    emit (bytes, kept, bytes == kept, kept == b"abc");
    let three: []u64 = [1, 2, 3];
    let maybe = Some(three);
    emit maybe;
    let pairs = [(1, "one"), (2, "two")];
    emit pairs;
    let signed: i8 = -100;
    emit (signed, signed as i64 / 7, ~5, -(9 % 4), 1 << 3, 200 >> 2);
}
"#;

/// Like `agrees`, over a file that each way of running finds anew. Returns
/// what they said and what they left in the file.
fn agrees_on_file(name: &str, source: &str, content: &[u8]) -> (Outcome, Vec<u8>) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("ir-{name}"));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("p.lun"), source).unwrap_or_else(|e| panic!("{e}"));
    let run = |command: &mut Command| {
        std::fs::write(dir.join("data"), content).unwrap_or_else(|e| panic!("{e}"));
        let said = outcome(command.env("LUNITTE_GC_STRESS", "1"));
        let left = std::fs::read(dir.join("data")).unwrap_or_else(|e| panic!("{e}"));
        (said, left)
    };
    let said = run(&mut lunitte(&dir, &["run", "p.lun", "data"]));
    expected(&format!("{name}-on-file"), &said);
    for program in built(&dir, "p.lun", "p") {
        let native = run(Command::new(&program).current_dir(&dir).arg("data"));
        assert_eq!(native, said, "{}", program.display());
    }
    said
}

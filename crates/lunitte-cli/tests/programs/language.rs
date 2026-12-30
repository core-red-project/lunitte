//! The language, with `run` and `build` agreeing.

use super::*;

#[test]
fn modules() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("ir-modules");
    std::fs::create_dir_all(dir.join("shapes")).unwrap_or_else(|e| panic!("{e}"));
    for (path, source) in [
        ("lunitte.toml", ""),
        (
            "shapes/base.lun",
            r#"pub interface Named { fn name(&self) -> str; fn hello(&self) -> str { return self.name(); } }
pub struct Box<T> { pub item: T }
pub enum Side { Left, Right }
pub format Tag { sig @0 { b"AB" } layout { magic: [2]u8, n: u8 } meta { n: layout.n } }
pub class Codec3 implements Codec<u32> {
    pub fn decode(&self, input: &mut Cursor) -> u32 ! ParseError { return 3; }
    pub fn encode(&self, value: u32, out: &mut Writer) -> void ! IoError {}
}
fn twice(n: u32) -> u32 { return n * 2; }
pub fn four(n: u32) -> u32 { return twice(twice(n)); }
"#,
        ),
        (
            "things.lun",
            r#"use shapes::base::{Named, Box, four};
pub struct Thing { pub id: u32 }
impl Named for Thing { fn name(&self) -> str { emit four(self.id); return "thing"; } }
pub fn boxed(id: u32) -> Box<Thing> { return Box { item: Thing { id: id } }; }
"#,
        ),
        (
            "p.lun",
            r"use things::{Thing, boxed};
use shapes::base;
use shapes::base::{Named, Side, Tag};
fn say(n: &Named) -> str { return n.hello(); }
fn twice(n: u32) -> u32 { return n + 1; }
fn main(args: []Path) -> void ! IoError with cap::read(args[0]) {
    let b = boxed(3);
    emit b;
    emit say(&b.item);
    emit (base::four(2), twice(2), Side::Left, Thing { id: 9 });
    let file = try File::open(args[0], OpenMode::ReadOnly);
    match inspect file using Tag {
        Ok(t) -> emit t.meta.n,
        Err(e) -> emit e,
    }
}
",
        ),
    ] {
        std::fs::write(dir.join(path), source).unwrap_or_else(|e| panic!("{e}"));
    }
    std::fs::write(dir.join("data"), b"AB\x07").unwrap_or_else(|e| panic!("{e}"));
    let env = |command: &mut Command| outcome(command.env("LUNITTE_GC_STRESS", "1"));
    let said = env(&mut lunitte(&dir, &["run", "p.lun", "data"]));
    expected("modules", &said);
    assert_eq!(said.2, Some(0), "{said:?}");
    for program in built(&dir, "p.lun", "p") {
        let native = env(Command::new(&program).current_dir(&dir).arg("data"));
        assert_eq!(native, as_built(&program, &said));
    }
}

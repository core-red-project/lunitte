//! Tests of the language server.

use super::completion::mended;
use super::{Server, path, uri};
use serde_json::{Value, json};
use std::path::Path;

/// What the server says to `messages`, in order.
fn talk(messages: &[Value]) -> Vec<Value> {
    let mut input = Vec::new();
    for message in messages {
        super::send(&mut input, message.clone()).unwrap_or_else(|e| panic!("{e}"));
    }
    let mut output = Vec::new();
    Server::default()
        .serve(&mut input.as_slice(), &mut output)
        .unwrap_or_else(|e| panic!("{e}"));
    let mut said = output.as_slice();
    std::iter::from_fn(|| super::receive(&mut said).unwrap_or_else(|e| panic!("{e}"))).collect()
}

#[test]
fn a_project_of_two_files() {
    let dir = std::env::temp_dir().join(format!("lunitte lsp {}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(dir.join("shapes.lun"), "pub struct Box { pub side: u32 }\n")
        .unwrap_or_else(|e| panic!("{e}"));
    let main = uri(&dir.join("main.lun"));
    let text = "use shapes::Box;\nfn main() {\nlet é = Box { side: 1 };\n    emit é.side;\n}\n";
    let wrong = text.replace("side: 1", "side: \"x\"");
    let document = json!({"uri": main});
    let at = |line: u32, character: u32| json!({"textDocument": document, "position": {"line": line, "character": character}});
    let good = text.replace('é', "item");
    let said = talk(&[
        json!({"id": 1, "method": "initialize", "params": {}}),
        json!({"method": "textDocument/didOpen", "params": {"textDocument": {"uri": main, "text": wrong.replace('é', "item")}}}),
        json!({"method": "textDocument/didChange", "params": {"textDocument": document, "contentChanges": [{"text": good}]}}),
        json!({"id": 2, "method": "textDocument/definition", "params": at(2, 12)}),
        json!({"id": 3, "method": "textDocument/hover", "params": at(3, 10)}),
        json!({"id": 4, "method": "textDocument/completion", "params": at(3, 14)}),
        json!({"id": 5, "method": "textDocument/formatting", "params": {"textDocument": document}}),
        json!({"id": 6, "method": "shutdown"}),
        json!({"method": "exit"}),
    ]);
    std::fs::remove_dir_all(&dir).ok();
    let answer = |id: u32| {
        said.iter()
            .find(|m| m["id"] == id)
            .map_or_else(|| panic!("no answer {id}: {said:?}"), |m| &m["result"])
    };
    let published: Vec<usize> = said
        .iter()
        .filter(|m| m["method"] == "textDocument/publishDiagnostics")
        .map(|m| m["params"]["diagnostics"].as_array().map_or(0, Vec::len))
        .collect();
    assert_eq!(published, [1, 0], "{said:?}");
    let target = answer(2)[0]["uri"].as_str().unwrap_or_default();
    assert!(target.ends_with("shapes.lun"), "{said:?}");
    let hover = answer(3)["contents"]["value"].as_str().unwrap_or_default();
    assert!(hover.contains("let item: shapes::Box"), "{hover}");
    let offered = answer(4).as_array().into_iter().flatten();
    assert!(
        offered.map(|i| &i["label"]).any(|l| l == "side"),
        "{said:?}"
    );
    assert!(
        answer(5)[0]["newText"]
            .as_str()
            .is_some_and(|t| t.contains("\n    let item"))
    );
}

#[test]
fn a_check_stands_until_a_file_it_read_says_something_else() {
    let file = std::env::temp_dir().join("lunitte-lsp-kept.lun");
    let mut server = Server::default();
    let text = "fn main() {}\n".to_owned();
    server.open.insert(file.clone(), text);
    let first = server.check(&file);
    assert!(std::rc::Rc::ptr_eq(&first, &server.check(&file)));
    server
        .open
        .insert(file.clone(), "fn main() { emit x; }\n".to_owned());
    let second = server.check(&file);
    assert!(!std::rc::Rc::ptr_eq(&first, &second));
    assert_eq!(second.diagnostics.len(), 1);
}

#[test]
fn after_a_dot_only_the_members_of_that_type_are_offered() {
    let file = std::env::temp_dir().join("lunitte-lsp-members.lun");
    let head = "fn broken( {\n}\nstruct A { wide: u8 }\nstruct B { tall: u8 }\nimpl A { fn grow(&self) {} fn new() {} }\nfn f(x: u8) {}\n";
    let offered = |line: &str| {
        let text = format!(
            "{head}fn main() {{\n    let a = A {{ wide: 1 }};\n    let l: []u8 = [1];\n    {line}\n}}\n"
        );
        let at = text.find('|').unwrap_or_default();
        let mut server = Server::default();
        server.open.insert(file.clone(), text.replace('|', ""));
        let found = server.completion(&file, at);
        let labels = found.as_array().into_iter().flatten();
        labels
            .filter_map(|i| i["label"].as_str().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    for line in ["a.|", "a.wi|", "emit a.|", "f(a.|", "let y = a.|"] {
        assert_eq!(offered(line), ["grow", "wide"], "{line}");
    }
    assert_eq!(
        offered("l.|"),
        ["count", "encode", "find", "len", "push", "sum"]
    );
    // Broken after the cursor, in this function or in another one.
    for line in [
        "a.|\n    let = ;",
        "a.|\n}\nfn half( {",
        "a.|\n}\nfn open() { if x {",
    ] {
        assert_eq!(offered(line), ["grow", "wide"], "{line}");
    }
}

#[test]
fn what_does_not_parse_is_left_out() {
    let text = "fn a() {}\nfn b( {\n@test\nfn c() {}\n";
    let left = mended(text, None);
    assert_eq!(left, "fn a() {}\n       \n@test\nfn c() {}\n");
}

#[test]
fn a_name_after_a_dot_leads_to_the_type_of_the_value() {
    let file = std::env::temp_dir().join("lunitte-lsp-narrow.lun");
    let text = "struct A { side: u8 }\nstruct B { side: u16 }\nfn main() {\n    let b = B { side: 1 };\n    emit b.side;\n}\n";
    let at = text.find("b.side").map_or(0, |n| n + 3);
    let mut server = Server::default();
    server.open.insert(file.clone(), text.to_owned());
    let found = server.definition(&file, at);
    assert_eq!(found.as_array().map(Vec::len), Some(1), "{found}");
    assert_eq!(found[0]["range"]["start"]["line"], 1, "{found}");
}

#[test]
fn uris_keep_odd_names() {
    let file = Path::new("/a b/ñ#.lun");
    assert_eq!(uri(file), "file:///a%20b/%c3%b1%23.lun");
    assert_eq!(path(&uri(file)).as_deref(), Some(file));
}

const SHAPES: &str = "\
pub interface Area {
    fn area(&self) -> u64;
}

pub struct Square {
    pub side: u64,
}

impl Area for Square {
    fn area(&self) -> u64 {
        return self.side * self.side;
    }
}

pub open class Animal {
    pub let legs: u64;
    pub open fn sound(&self) -> u64 {
        return self.legs;
    }
}

pub class Dog extends Animal {
    @override
    pub fn sound(&self) -> u64 {
        return super.sound() + 1;
    }
}

pub enum Kind {
    Round,
    Flat(u64),
}

/// Twice `n`.
pub fn double(n: u64) -> u64 {
    return n * 2;
}
";

const MAIN: &str = "\
use shapes::{Area, Square, Dog, Kind, double as twice};
use shapes;

fn measure<T: Area>(shape: &T) -> u64 {
    return shape.area();
}

fn main() {
    let side: u64 = 3;
    let square = Square { side };
    let other = Square { side: square.side };
    let dog = Dog { legs: 4 };
    let kind = Kind::Flat(side);
    match kind {
        Kind::Round -> {}
        Kind::Flat(side) -> {
            emit twice(side);
        }
    }
    for item: u64 in [1, 2] {
        emit shapes::double(item);
    }
    emit measure(&square) + other.area() + dog.sound();
}
";

/// A server with the two files open, and the folder they are in.
fn project_of(name: &str) -> (Server, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("lunitte-lsp-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let mut server = Server::default();
    for (file, text) in [("shapes.lun", SHAPES), ("main.lun", MAIN)] {
        std::fs::write(dir.join(file), text).unwrap_or_else(|e| panic!("{e}"));
        server.open.insert(dir.join(file), text.to_owned());
    }
    (server, dir)
}

/// Where `needle` starts in `text`, moved `past` bytes into it.
fn spot(text: &str, needle: &str, past: usize) -> usize {
    text.find(needle).unwrap_or_else(|| panic!("{needle}")) + past
}

/// The files after a rename of what is at `needle` in `file`.
fn renamed(
    server: &Server,
    dir: &Path,
    file: &str,
    (needle, past): (&str, usize),
    new: &str,
) -> Result<(String, String), String> {
    let text = if file == "main.lun" { MAIN } else { SHAPES };
    let edits = server.rename(&dir.join(file), spot(text, needle, past), new)?;
    let after = |name: &str, text: &str| {
        let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let found = edits["changes"][uri(&dir.join(name))].as_array();
        for edit in found.into_iter().flatten().rev() {
            let number = |v: &Value| usize::try_from(v.as_u64().unwrap_or(0)).unwrap_or(0);
            let line = number(&edit["range"]["start"]["line"]);
            let from = number(&edit["range"]["start"]["character"]);
            let to = number(&edit["range"]["end"]["character"]);
            let new = edit["newText"].as_str().unwrap_or_default();
            lines[line].replace_range(from..to, new);
        }
        lines.join("\n")
    };
    Ok((after("shapes.lun", SHAPES), after("main.lun", MAIN)))
}

#[test]
fn a_rename_follows_the_name_and_nothing_else() {
    let (server, dir) = project_of("rename");
    let done = |file, at, new| {
        renamed(&server, &dir, file, at, new).unwrap_or_else(|e| panic!("{new}: {e}"))
    };

    // A method of an interface, with what implements it and what calls it
    // through a bound.
    let (shapes, main) = done("main.lun", ("shape.area", 6), "surface");
    assert_eq!(shapes, SHAPES.replace("fn area", "fn surface"));
    assert_eq!(main, MAIN.replace(".area()", ".surface()"));

    // An override, with the method it overrides and `super`.
    let (shapes, main) = done("main.lun", ("dog.sound", 4), "bark");
    assert_eq!(shapes, SHAPES.replace("sound", "bark"));
    assert_eq!(main, MAIN.replace("sound", "bark"));

    // A field, one of whose values is written `{ side }`; the locals called
    // the same stay.
    let (shapes, main) = done("shapes.lun", ("side: u64", 0), "edge");
    assert_eq!(shapes, SHAPES.replace("side", "edge"));
    let wanted = MAIN
        .replace("Square { side }", "Square { edge: side }")
        .replace("side: square.side", "edge: square.edge");
    assert_eq!(main, wanted);

    // A local, and not the field or the name a pattern gives.
    let (shapes, main) = done("main.lun", ("let side", 4), "length");
    assert_eq!(shapes, SHAPES);
    let wanted = MAIN
        .replace("let side", "let length")
        .replace("Square { side }", "Square { side: length }")
        .replace("Flat(side);", "Flat(length);");
    assert_eq!(main, wanted);

    // A function imported under another name, and by its module.
    let (shapes, main) = done("main.lun", ("shapes::double", 8), "doubled");
    assert_eq!(shapes, SHAPES.replace("fn double", "fn doubled"));
    let wanted = MAIN
        .replace("double as", "doubled as")
        .replace("shapes::double(", "shapes::doubled(");
    assert_eq!(main, wanted);

    // The other name is its own.
    let (shapes, main) = done("main.lun", ("emit twice", 5), "two");
    assert_eq!(shapes, SHAPES);
    assert_eq!(main, MAIN.replace("twice", "two"));

    // A type, a variant and a type parameter.
    let (shapes, main) = done("shapes.lun", ("Square {", 0), "Box");
    assert_eq!(shapes, SHAPES.replace("Square", "Box"));
    assert_eq!(main, MAIN.replace("Square", "Box"));
    let (shapes, main) = done("main.lun", ("Kind::Flat(side) ->", 6), "Level");
    assert_eq!(shapes, SHAPES.replace("Flat", "Level"));
    assert_eq!(main, MAIN.replace("Flat", "Level"));
    let (_, main) = done("main.lun", ("<T:", 1), "S");
    assert_eq!(main, MAIN.replace("<T:", "<S:").replace("&T)", "&S)"));
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn a_rename_that_would_change_the_program_is_refused() {
    let (server, dir) = project_of("refused");
    for (file, at, new) in [
        // Another local, another function, a keyword, and what starts a program.
        ("main.lun", ("let square", 4), "other"),
        ("main.lun", ("fn measure", 3), "main"),
        ("main.lun", ("let square", 4), "for"),
        ("main.lun", ("fn main", 3), "start"),
        ("main.lun", ("emit twice", 0), "say"),
    ] {
        assert!(
            renamed(&server, &dir, file, at, new).is_err(),
            "{at:?} {new}"
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn references_symbols_signatures_and_hover() {
    let (server, dir) = project_of("asking");
    let main = dir.join("main.lun");
    let found = server.references(&main, spot(MAIN, "shapes::double", 8), true);
    // The declaration, the `use`, the call through the alias and by the module.
    assert_eq!(found.as_array().map(Vec::len), Some(5), "{found}");
    let found = server.references(&main, spot(MAIN, "shapes::double", 8), false);
    assert_eq!(found.as_array().map(Vec::len), Some(3), "{found}");

    let symbols = server.workspace_symbols("sq");
    let names: Vec<&str> = symbols
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s["name"].as_str())
        .collect();
    assert_eq!(names, ["Square"]);

    let help = server.signature_help(&main, spot(MAIN, "emit twice(", 11));
    assert_eq!(help["signatures"][0]["label"], "fn double(n: u64) -> u64");
    assert_eq!(help["signatures"][0]["parameters"][0]["label"], "n: u64");
    assert_eq!(help["signatures"][0]["documentation"], "Twice `n`.");

    // As it is while being typed, when the file does not parse.
    let mut typing = Server {
        open: server.open.clone(),
        ..Server::default()
    };
    let half = MAIN.replace("emit twice(side);", "emit twice(");
    let cursor = spot(&half, "emit twice(", 11);
    typing.open.insert(main.clone(), half);
    let help = typing.signature_help(&main, cursor);
    assert_eq!(help["signatures"][0]["label"], "fn double(n: u64) -> u64");

    let hover = |at: (&str, usize)| {
        let said = server.hover(&main, spot(MAIN, at.0, at.1));
        said["contents"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    };
    assert!(hover(("emit twice", 5)).contains("fn double(n: u64) -> u64"));
    assert!(hover(("emit twice", 5)).ends_with("Twice `n`."));
    assert!(hover(("twice(side)", 6)).contains("side: u64"));
    assert!(hover(("double(item)", 7)).contains("item: u64"));
    assert!(hover(("measure(&square)", 9)).contains("let square: shapes::Square"));
    assert!(hover(("(shape: &T)", 1)).contains("shape: &T"));
    std::fs::remove_dir_all(&dir).ok();
}

/// Bare variants in patterns, a field read inside a literal of another type
/// with the same field, and a `format` block named like a declaration.
const CORNERS: &str = "\
enum Shape { Dot, Line(u32) }
struct Size { width: u64 }
struct Frame { width: u64 }
enum layout { One }
format F {
    layout { sig: u8 }
    meta { first: layout.sig }
}

fn area(s: Shape, f: &Frame) -> u64 {
    let size = Size { width: f.width };
    match s {
        Dot -> return 0,
        Line(n) -> return n as u64 + size.width,
    }
}

fn main() {
    emit area(Shape::Dot, &Frame { width: 2 });
}
";

#[test]
fn a_rename_reads_patterns_literals_and_formats_as_the_checker_does() {
    let dir = std::env::temp_dir().join(format!("lunitte-lsp-corners-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let file = dir.join("corners.lun");
    // Beside it, a file that does not check and has nothing to do with it.
    std::fs::write(dir.join("broken.lun"), "fn main() { emit Dot + width; }\n")
        .unwrap_or_else(|e| panic!("{e}"));
    let mut server = Server::default();
    server.open.insert(file.clone(), CORNERS.to_owned());
    let edits = |needle: &str, past: usize, new: &str| {
        let edits = server
            .rename(&file, spot(CORNERS, needle, past), new)
            .unwrap_or_else(|e| panic!("{needle}: {e}"));
        edits["changes"][uri(&file)].as_array().map_or(0, Vec::len)
    };
    // Declared, matched bare, and named by its enum.
    assert_eq!(edits("Dot", 0, "Point"), 3);
    // `Size.width`: declared, in the literal and read; not `Frame.width`.
    assert_eq!(edits("width: u64 }", 0, "span"), 3);
    // The enum, not the `layout` block of the format.
    assert_eq!(edits("enum layout", 5, "Order"), 1);
    std::fs::remove_dir_all(&dir).ok();
}

/// Members and parameters that a reflection names in quotes.
const QUOTED: &str = "\
annotation column(title: str);
struct Size {
    @column(\"Width\") width: u32,
}
fn scale(@column(\"By\") by: u32) -> u32 { return by; }

fn main() {
    emit column::on(Size, \"width\");
    emit column::on(scale, \"by\");
}
";

#[test]
fn a_name_in_the_quotes_of_a_reflection_is_renamed_too() {
    let file = std::env::temp_dir().join("lunitte-lsp-quoted.lun");
    let mut server = Server::default();
    server.open.insert(file.clone(), QUOTED.to_owned());
    for (needle, past, new, count) in [("width:", 0, "wide", 2), ("by: u32", 0, "times", 3)] {
        let edits = server
            .rename(&file, spot(QUOTED, needle, past), new)
            .unwrap_or_else(|e| panic!("{needle}: {e}"));
        let found = edits["changes"][uri(&file)].as_array().map(Vec::len);
        assert_eq!(found, Some(count), "{edits}");
    }
}

#[test]
fn references_in_a_file_that_does_not_check() {
    let file = std::env::temp_dir().join("lunitte-lsp-wrong.lun");
    let found = |text: &str| {
        let mut server = Server::default();
        server.open.insert(file.clone(), text.to_owned());
        let found = server.references(&file, spot(text, "side: u8", 0), true);
        found.as_array().map_or(0, Vec::len)
    };
    let text = "struct A { side: u8 }\nfn f(a: &A) -> u8 { return a.side; }\n";
    // A wrong type elsewhere, and a declaration that does not parse.
    assert_eq!(found(&format!("{text}fn g() {{ emit 1 + \"x\"; }}\n")), 2);
    assert_eq!(found(&format!("{text}fn g( {{\n}}\n")), 2);
}

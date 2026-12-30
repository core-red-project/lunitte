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

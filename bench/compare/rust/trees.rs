// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
struct Node { left: Option<Box<Node>>, right: Option<Box<Node>> }
fn make(d: u64) -> Option<Box<Node>> { (d > 0).then(|| Box::new(Node { left: make(d - 1), right: make(d - 1) })) }
fn count(t: &Option<Box<Node>>) -> u64 { t.as_ref().map_or(1, |n| count(&n.left) + count(&n.right)) }
fn main() { let d = size(15); let mut a = 0; for _ in 0..50 { a += count(&make(d)); } println!("{a}"); }

// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
fn s(n: u64) -> u64 { if n == 0 { 0 } else { n + s(n - 1) } }
fn main() { println!("{}", s(size(200_000))); }

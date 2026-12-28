// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
fn main() { let n = size(100_000); let mut s = String::new(); for _ in 0..n { s.push('x'); } println!("{}", s.len()); }

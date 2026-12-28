// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
fn main() { let (n, mut i, mut a) = (size(10_000_000), 0u64, 0u64); while i != n { a += i % 7; i += 1; } println!("{a}"); }

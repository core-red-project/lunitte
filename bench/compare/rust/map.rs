// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
fn main() {
    let n = size(200_000);
    let mut m = std::collections::HashMap::new();
    for i in 0..n { m.insert(i, i); }
    let mut a = 0u64;
    for i in 0..n { a += m.get(&i).copied().unwrap_or(0); }
    println!("{a}");
}

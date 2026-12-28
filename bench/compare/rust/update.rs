// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
fn main() {
    let n = size(1_000_000) as usize;
    let mut a = vec![0u64; 1000];
    for i in 0..n { a[i % 1000] += 1; }
    println!("{}", a[7]);
}

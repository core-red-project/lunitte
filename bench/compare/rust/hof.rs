// The size comes from the command line, so it cannot be computed at compile time.
fn size(default: u64) -> u64 { std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(default) }
fn main() {
    let n = size(1_000_000);
    let (mut xs, mut ys, mut zs, mut sum) = (Vec::new(), Vec::new(), Vec::new(), 0u64);
    for i in 0..n { xs.push(i); }
    for &x in &xs { ys.push(x * 2); }
    for &y in &ys { if y % 3 == 0 { zs.push(y); } }
    for &z in &zs { sum += z; }
    println!("{sum}");
}

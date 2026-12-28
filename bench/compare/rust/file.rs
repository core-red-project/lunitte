use std::io::Read;
fn main() -> std::io::Result<()> {
    let mut f = std::fs::File::open(std::env::args().nth(1).unwrap_or_default())?;
    let mut chunk = vec![0u8; 65536];
    let mut sum = 0u64;
    loop {
        let n = f.read(&mut chunk)?;
        if n == 0 { break; }
        for &b in &chunk[..n] { sum += u64::from(b); }
    }
    println!("{sum}");
    Ok(())
}

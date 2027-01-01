use std::fmt::Write;

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut buf = String::new();
    for i in 0..n {
        write!(buf, "id={};", i + seed).unwrap();
    }
    buf.bytes()
        .enumerate()
        .map(|(i, v)| i64::from(v) * (i as i64 + 1))
        .sum()
}

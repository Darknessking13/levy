#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut xs = Vec::new();
    for i in 0..n {
        xs.push((i + seed) % 997);
    }
    let mut sum = 0;
    while let Some(v) = xs.pop() {
        sum += v * (xs.len() as i64 + 1);
    }
    sum
}

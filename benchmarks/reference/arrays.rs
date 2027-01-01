fn update(bins: &mut [i64], n: i64, mut x: i64) -> i64 {
    for _ in 0..n {
        x = x * 48271 % 2147483647;
        bins[(x % bins.len() as i64) as usize] += x;
    }
    bins.iter().enumerate().map(|(i, v)| v * (i as i64 + 1)).sum()
}

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    update(&mut [0; 4096], n, seed)
}

fn step(x: i64) -> i64 {
    x * 48271 % 2147483647
}

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut state = seed;
    for _ in 0..n {
        state = step(state);
    }
    state
}

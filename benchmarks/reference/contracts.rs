fn step(x: i64) -> i64 {
    if cfg!(any(contracts = "requires", contracts = "full")) {
        assert!(x > 0 && x < 2147483647);
        assert!(x % 2147483647 != 0);
    }
    let result = x * 48271 % 2147483647;
    if cfg!(contracts = "full") {
        assert!(result != x);
        assert!(result > 0 && result < 2147483647);
    }
    result
}

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut state = seed;
    if cfg!(contracts = "full") {
        assert!(state > 0 && state < 2147483647);
    }
    for _ in 0..n {
        state = step(state);
        if cfg!(contracts = "full") {
            assert!(state > 0 && state < 2147483647);
        }
    }
    state
}

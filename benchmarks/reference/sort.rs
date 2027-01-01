// Max-heap sort, as in std/arr.levy.
fn sift(xs: &mut [i64], mut root: usize, less: impl Fn(i64, i64) -> bool) {
    while 2 * root + 1 < xs.len() {
        let child = 2 * root + 1;
        let mut pick = if less(xs[root], xs[child]) { child } else { root };
        if child + 1 < xs.len() && less(xs[pick], xs[child + 1]) {
            pick = child + 1;
        }
        if pick == root {
            break;
        }
        xs.swap(root, pick);
        root = pick;
    }
}

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut xs = Vec::with_capacity(n as usize);
    let mut x = seed;
    for _ in 0..n {
        x = x * 48271 % 2147483647;
        xs.push(x % 100000);
    }
    let less = |a, b| a < b;
    for start in (0..xs.len() / 2).rev() {
        sift(&mut xs, start, less);
    }
    for end in (1..xs.len()).rev() {
        xs.swap(0, end);
        sift(&mut xs[..end], 0, less);
    }
    xs.iter().enumerate().map(|(i, v)| v * (i as i64 + 1)).sum()
}

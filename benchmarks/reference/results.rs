enum Problem {
    Missing,
    Odd,
}

fn lookup(x: i64) -> Option<i64> {
    (x % 5 != 0).then_some(x)
}

fn even(x: i64) -> Result<i64, Problem> {
    let v = lookup(x).ok_or(Problem::Missing)?;
    if v % 2 != 0 {
        return Err(Problem::Odd);
    }
    Ok(v)
}

fn twice(x: i64) -> Result<i64, Problem> {
    Ok(even(x)? * 2)
}

#[no_mangle]
pub extern "C" fn levy_bench(n: i64, seed: i64) -> i64 {
    let mut sum = 0;
    for i in 0..n {
        sum += match twice(i + seed) {
            Ok(v) => v,
            Err(Problem::Missing) => -1,
            Err(Problem::Odd) => -2,
        };
    }
    sum
}

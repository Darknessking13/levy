### 12.7 Worked Contract Programs [v-contracts]

All programs below use only current Levy surface syntax. Unless noted, compile with
`--contracts=full`.

#### 12.7.1 Refinement alias, `pure fn`, `requires` / `ensures` (`bank.levy`)

```levy
import std::io;

type Pos = { x: i32 | x > 0 };

pure fn double(n: i32) -> i32 { return n + n; }

fn deposit(balance: i32, amount: Pos) -> i32
    requires amount > 0
    requires balance >= 0
    ensures result == balance + amount
{
    return balance + amount;
}

fn main() {
    let after = deposit(100, 25);
    io::println(str("after=", after));
}
```

Expected output:
```text
after=125
```

#### 12.7.2 Loop `invariant`, `decreases`, `old(...)`, and `assert` (`sum.levy`)

```levy
import std::io;

fn sum_to(n: i64) -> i64
    requires n >= 0
    ensures result >= 0
    ensures result == old(n) * (old(n) + 1) / 2
{
    var i: i64 = 0;
    var acc: i64 = 0;
    while i < n
        invariant 0 <= i && i <= n
        invariant acc == i * (i + 1) / 2
        decreases n - i
    {
        i += 1;
        acc += i;
        assert acc == i * (i + 1) / 2;
    }
    return acc;
}

fn main() {
    io::println(str("sum=", sum_to(10)));
}
```

Expected output:
```text
sum=55
```

#### 12.7.3 Quantifiers, `pure fn` runtime check, and `spec fn` contract check (`allpos.levy`)

```levy
import std::io;

pure fn is_pos(x: i32) -> bool { return x > 0; }
spec fn is_pos_spec(x: i32) -> bool { return x > 0; }

fn all_pos(a: [:]const i32) -> bool
    requires a.len >= 0
    ensures result == (forall i in 0..a.len : is_pos_spec(a[i]))
{
    var i: i64 = 0;
    while i < a.len
        invariant 0 <= i && i <= a.len
        invariant forall j in 0..i : is_pos_spec(a[j])
        decreases a.len - i
    {
        if !is_pos(a[i]) {
            return false;
        }
        i += 1;
    }
    return true;
}

fn main() {
    let data: [i32; 4] = [1, 2, 3, 4];
    io::println(str(all_pos(data[..])));
}
```

Expected output:
```text
true
```

#### 12.7.4 Value-indexed types: `[T; N]` and `const N` generics (`fixed.levy`)

```levy
import std::io;

fn first[T, const N: usize](a: [T; N]) -> T
    requires N > 0
    ensures result == a[0]
{
    return a[0];
}

fn main() {
    let xs: [i32; 3] = [7, 8, 9];
    let a = first(xs);
    let b = first.[i32, const 3](xs);
    io::println(str(a, ",", b));
}
```

Expected output:
```text
7,7
```

#### 12.7.5 `ensures_err` with an error union (`div.levy`)

```levy
import std::io;

enum MathErr { DivZero }

fn div(a: i64, b: i64) -> i64 ! MathErr
    requires b >= 0
    ensures result == a / b
    ensures_err MathErr.DivZero => err == MathErr.DivZero
{
    if b == 0 {
        return Err(MathErr.DivZero);
    }
    return Ok(a / b);
}

fn main() {
    match div(10, 0) {
        Ok(v) => io::println(str("ok=", v)),
        Err(MathErr.DivZero) => io::println("div by zero"),
    }
}
```

Expected output:
```text
div by zero
```

#### 12.7.6 A program that FAILS a `requires` contract in `full` mode (`bank.levy`)

```levy
import std::io;

fn deposit(balance: i32, amount: i32) -> i32
    requires amount > 0
    ensures result == balance + amount
{
    return balance + amount;
}

fn main() {
    io::println("before");
    let after = deposit(100, -5);
    io::println(str("after=", after));
}
```

Expected output (`before` on stdout; the violation is written to stderr; the process
aborts, so `after=` is never printed):

```text
before
levy: contract violation (mode=full)
  blame: caller
  check: requires
  function: deposit
  expr: amount > 0
  location: bank.levy:4
```

#### 12.7.7 A program that FAILS an `ensures` contract in `full` mode (`proof.levy`)

```levy
import std::io;

fn double(n: i32) -> i32
    requires n > 0
    ensures result == n + n + 1
{
    return n + n;
}

fn main() {
    io::println(str("got=", double(5)));
}
```

Expected output (blame is the callee `double`, at the `ensures` clause):

```text
levy: contract violation (mode=full)
  blame: callee
  check: ensures
  function: double
  expr: result == n + n + 1
  location: proof.levy:5
```

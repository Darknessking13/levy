## 13. Open Questions for the Language Author

The original seven questions are preserved; questions 8–16 concern the contract /
refinement-type extension ([v-contracts]).

1. **`levy_rt.h` Alignment (`setjmp` vs. Discriminant Propagation & Refcounted Queues)**:
   Should [`levy_rt.h`](levy_rt.h) be refactored immediately to replace `levy_err_throw`/`levy_err_catch` (`setjmp`/`longjmp`) and `_Thread_local levy_err_target` with explicit `ctx->err_target` / `ctx->err_slot` propagation and refcounted `levy_queue` wrappers? (Doing so eliminates C11 `setjmp` UB, guarantees `defer` execution on `bail`, and unblocks TinyCC multi-threaded execution.) **Status after this revision:** the `err_target`/`err_slot` fields and discriminant helpers have been added to `levy_rt.h`; queue refcounting remains open.
2. **Array/Slice Syntax vs. `levy_rt.h` Comment Conventions**:
   Comments in `levy_rt.h` mention Goose-style `u8[>..]&` and `return E from f`. Are you comfortable committing fully to Levy's LL(2)-clean prefix arrays (`[+]u8`, `[:]const u8`, `&[+]u8`) + `[T]`/`T@` + `bail ... to`, or would you prefer keeping postfix `u8[+]` and switching generics back to `<T>` (`Pool<T>`)?
3. **Implicit Numeric Widening (`u8 -> u32`, `i32 -> i64`)**:
   This v1 spec disallows all implicit widening between typed numeric variables (requiring explicit `as`), whereas Goose widens `u8 -> i64` and `int -> float` implicitly. Would you prefer allowing lossless implicit widening (e.g., `u8 -> u32`, `i32 -> i64`) while still blocking signed/unsigned mixes?
4. **`Pool[T]` Cross-Pool Safety vs. 8-Byte Handle Compactness**:
   Including `u64 pool_id` makes `T@` 16 bytes instead of 8 bytes (`{ u32 index, u32 gen }`), catching accidental cross-pool handle mixups deterministically. Is 16 bytes acceptable, or is 8-byte compactness preferred (e.g. packed `(pool_id:16, index:24, gen:24)` or accepting cross-pool type-safe misses)?
5. **String Indexing & UTF-8 Ergonomics**:
   In v1, strings are `[:]const u8` byte slices (`s[i]` is `u8`, `s.len` is byte count). Should v1 `std::str` include a UTF-8 code-point iterator (`str::chars(s)` / `for cp in ...`) as part of the minimal core?
6. **C Callback Interop in v1**:
   With runtime function pointers deferred to v2, C APIs requiring function-pointer callbacks (e.g., `qsort`, GUI/window callbacks) cannot accept Levy closures directly in v1. Should v1 carve out a narrow exception for non-capturing `extern fn` pointers (`c_fn(A) -> R`), or keep v1 strictly without function-pointer values?
7. **`bail` Error Ergonomics with `!`**:
   Currently `bail Err(e) to parse_doc;` repeats `Err(...)` if `parse_doc` returns `Ast ! ParseErr`. Would syntactic sugar allowing `bail e to parse_doc;` to wrap `e` automatically when `parse_doc` returns `T ! E` (and `T != E`) be desirable?
8. **Type-level arithmetic semantics (wrap vs. mathematical integers)**:
   In v1, contract/refinement expressions use exact-width two's-complement arithmetic (so `i32` overflow wraps in the runtime checker). In v2 SMT, integers are mathematical (unbounded). Should v2 either (a) restrict the type-level fragment to `u64`/`usize` with no overflow, (b) insert explicit no-overflow obligations, or (c) keep both semantics and document the difference? This is the largest soundness gap for `prove`.
9. **Quantifiers in refinement predicates**:
   v1 excludes `forall`/`exists` from refinement predicates and array bounds (E0804). Should v2 add bounded quantifiers (`forall i in 0..a.len : P`) to the type-level fragment with an instantiation strategy, or keep refinement predicates quantifier-free (with quantifiers only in contracts)?
10. **Field access and indexing in type-level expressions**:
    The v1 fragment allows only `.len` and `sizeof` as projections. Should v2 allow pure field access (`p.x`) and fixed-array indexing (`a[i]`) for refinement predicates over structs and arrays? This is necessary for expressive data-structure invariants but complicates SMT translation and completeness.
11. **Contracts on `pure fn` and proof assumptions**:
    Should a `pure fn`'s own `requires`/`ensures` be *assumed* by callers in `prove` mode (modular reasoning), or must `pure fn` always be inlined? If assumed, callers need to prove `requires` at each call; if inlined, recursion/complexity must be bounded.
12. **`ensures_err` matching vs. exhaustiveness**:
    Should a function with `ensures` and an error union be required to cover *all* error variants with `ensures_err` when the error type is a closed `enum`, or is a single `ensures_err _ =>` enough? (Current rule only requires at least one clause.)
13. **`assert` and `prove` mode**:
    `assert` is always checked at runtime in all modes (C14). In v2 `prove`, should a proven `assert` be removed, and should an unproven `assert` be a compile error (as proposed) or merely a warning with runtime fallback?
14. **Default mode in release builds**:
    The default is `full` for all builds. Should `levy build --release` default to `requires` (or `off`) for performance, with an explicit flag for `full`? This affects whether release binaries can still catch postcondition violations.
15. **Contract expression libraries**:
    Should the standard library provide `spec fn` helpers (e.g. `sorted(xs)`, `disjoint(a, b)`, `max`) so contracts are readable, or should users write their own? If provided, they become part of the decidable fragment's trusted library.
16. **Snapshot granularity for `old(...)`**:
    The compiler snapshots only referenced scalar subexpressions. Should v2 allow `old(arr[..])` to snapshot a slice view (cheap pointer+len) or should such expressions remain rejected to avoid accidental O(N) copies? Current v1 rule snapshots only `.len` and scalar/pointee snapshots.

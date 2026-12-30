# The Levy Programming Language — Complete Specification (v1)

---

## 0. Design Foundations: Goals, Assumptions, Conflicts, Goose Audit, and Open Decisions

### 0.1 Understanding of Goals & Assumptions

**Levy** is a low-level, statically typed, memory-safe systems programming language designed to deliver C-level speed and layout control without a garbage collector and without Rust-style lifetime annotations or borrow-checker exclusivity rules.

Core premises assumed throughout this specification:

1. **Compiler architecture**: A single-developer-friendly, closed-world, whole-program compiler written to emit **portable C11** (strictly free of undefined behavior and compiler extensions). **TinyCC** (`tcc`) serves as the fast development/in-process backend; **GCC** and **Clang** serve as optimizing release backends. There is no LLVM dependency.
2. **Memory safety without lifetime syntax**: Every dynamic value lives on a compiler-assigned **data stack** (virtual address reservation with bump-pointer allocation and guard pages) or in a **generational pool** (`Pool[T]`). Reference lifetimes and array shrink validity are inferred statically across the whole program via monomorphized reference roots; non-nested lifetimes use runtime generation-checked handles (`T@`).
3. **Whole-program compilation in v1**: Separate compilation (`.o` / ABI boundary linking between independently compiled Levy modules) is explicitly out of scope for v1. Wherever a design choice relies on whole-program visibility, this specification calls out the exact complication that separate compilation would introduce.
4. **Simplicity & regularity**: Features requiring pages of special-case rules are intentionally cut or deferred to v2 (`varint` compression, root-owner structs, linear types, coroutines, ad-hoc function overloading, runtime closures).

---

### 0.2 Identified Requirement Conflicts & Proposed Resolutions [v-contracts]

Before defining the language, direct conflicts between requirements, Goose's design, the existing workspace runtime header (`levy_rt.h`), and the contract/dependent-type extensions must be resolved explicitly:

| # | Conflict | Conflicting Elements | Proposed Resolution |
|---|---|---|---|
| **C1** | **Multi-frame unwind vs. intermediate cleanup & TinyCC** | `levy_rt.h` currently models long-distance error returns with `return E from f`, `setjmp`/`longjmp` (`levy_err_catch` / `levy_err_throw`), and `_Thread_local int levy_err_target`. However, Requirement 6 requires `bail ... to` to run intermediate frame scope cleanup (`defer` blocks and `levy_stack_restore` watermarks), which raw `longjmp` bypasses (and introduces `volatile`/UB hazards around `setjmp`), while TinyCC's in-process runner struggles with `_Thread_local`. | **Replace `setjmp`/`longjmp` and `_Thread_local` with explicit discriminant propagation inside `levy_ctx`.** Add `int err_target;` and `void *err_slot;` to `levy_ctx` (passed explicitly to functions on data/error paths). `bail expr to target` writes `expr` into `err_slot`, sets `ctx->err_target = TARGET_ID`, runs local `defer`s/stack restores, and returns normally. Intermediate frames check `if (ctx->err_target != 0)`, run their `defer`s in LIFO order and restore stack tops, and return cleanly. Zero UB, 100% deterministic cleanup, works uniformly in TinyCC, GCC, and Clang. (Update `levy_rt.h` accordingly.) |
| **C2** | **Square-bracket generics (`Pool[T]`) vs. postfix square-bracket arrays (`T[N]`) & LL(k) parsing** | Open Decision #2 proposes `Pool[T]` (square brackets for generics), while Goose (and comments in `levy_rt.h` referencing `u8[>..]&`) uses postfix square brackets for arrays (`T[N]`, `T[>..]`), and the grammar constraint forbids unbounded lookahead (`f<T>(` vs. `a < b > c`). | **Adopt `[T]` for generic declarations/types (`Pool[T]`, `Pair[A, B]`), `.[T]` in expression position (`Pool.[Node].new()`, `qget.[Job]()`), and prefix array/slice syntax (`[T; N]`, `[]T`, `[+]T`, `[+-]T`, `[..N]T`, `[..]T`, `[:]T`).** This eliminates `<` vs. `>` comparison ambiguity *and* eliminates `T[N]` vs. `Generic[T]` type/expression clashes, keeping the grammar strictly LL(2)/Pratt without symbol-table feedback. |
| **C3** | **Generational `Pool[T]` vs. "no general heap" & `Queue[T]` lifetime** | A pure bump stack cannot reclaim arbitrary freed slots; conversely, `levy_rt.h` states the runtime never uses a general heap except for thread queues (`levy_queue`), yet `levy_queue` currently has no refcount for detached workers. | **Back `Pool[T]` with a single grow-only data stack using an intrusive freelist inside dead slots** (zero `malloc`, zero general heap). For `Queue[T]`, retain runtime-allocated ring buffers (explicitly sanctioned by `levy_rt.h`) wrapped with an atomic reference count and a static acyclicity check (`Queue[T]` cannot transitively contain `Queue[T]`), guaranteeing safe reclamation without GC. |
| **C4** | **`let` mutability vs. reference safety** | Goose allows taking writable `&x` references to `let` locals/globals unless marked `const`, creating edge cases around `let` array sizes and `u64` comparisons. | **Make `let` strictly immutable storage (only `&const T` may borrow a `let`), `var` mutable storage (allows `&T` and `&const T`), and `const` compile-time constants.** Eliminate Goose's `.=` and `.==` special syntax by using explicit `*r` dereferencing (with auto-deref on `.` and `[i]`) so `=` always assigns and `==` compares values. |
| **C5** | **Packed structs (`levy_rt.h`) vs. C FFI ABI** | `levy_rt.h` mandates packed, unaligned-friendly structs via `levy_load*`/`levy_store*`, which do not match C's natural padded ABI for foreign structs. | **Keep `struct` packed by default (C11 byte-array structs + `memcpy` helpers), and introduce `extern struct` for C-ABI natural alignment.** Only `extern struct`s, primitives, `c_ptr`, slices (`levy_slice`), and `&T` references to them may cross `extern fn` / `export fn` boundaries. |
| **C6** | **Value-indexed `[T; N]` vs. earlier `[N]T` fixed-array syntax** | Earlier v1 drafts wrote fixed-length arrays as prefix `[N]T`, whereas lightweight dependent typing specifies `[T; N]` (and `fn f[T, const N: usize](a: [T; N])`). Supporting both `[N]T` and `[T; N]` simultaneously requires unbounded lookahead in `PrefixType`. | **Standardize fixed-length arrays on `[T; N]`** (matching array fill literals `[0; N]` and Rust conventions) while preserving `[]T`, `[+]T`, `[+-]T`, `[..N]T`, `[..]T`, and `[:]T`. `PrefixType` remains strictly LL(2). |
| **C7** | **`LEVY_CHECK` macro collision between `levy_rt.h` and `levy_contract.h`** | `levy_rt.h` previously defined a 1-argument `#define LEVY_CHECK(cond)` for debug integer overflow checks, colliding with `levy_contract.h`'s 2-argument `#define LEVY_CHECK(id, cond)`. | **Rename the internal debug-overflow hook in `levy_rt.h` to `LEVY_DBG_CHECK(cond)`**, reserving `LEVY_CHECK(id, cond)` exclusively for `levy_contract.h`. |
| **C8** | **Contracts (`requires`/`ensures`) vs. `bail ... to` unwinding** | A function with `ensures` that exits via `bail ... to` or `Err(...)` bypasses its normal return value `result`, leaving callers unsure of state invariants on `&T` parameters. | **Require any function with `ensures` that can return `Err` or sit on a `bail ... to` exit path to declare at least one `ensures_err` clause**, and enforce exit-label check ordering (`ensures`/`ensures_err` before `defer` and stack-mark restore). |
| **C9** | **Quantifier precedence vs. PrimaryExpr** | The v1.1 grammar had `QuantExpr` inside `PrimaryExpr`, giving quantifiers the *highest* binding power, while the precedence table (§1.4) lists `forall`/`exists` at level 15 (lowest, right-extending body). | **Move `forall`/`exists` to the top of `Expr` (`Expr = QuantExpr | CoalesceExpr`).** A quantifier is valid only as a whole expression, a contract clause body, or inside parentheses; using it as a binary operand or call argument requires parentheses (`(forall ... ) && ok`). No lookahead needed (`forall`/`exists` are keywords). |
| **C10** | **Explicit compile-time integer generic arguments** | `GenericArgs`/`TypeArg` admit only `Type`, so `f.[i32, 4]()` has no unambiguous parse: `4` and a named constant are not values of type `Type`, while a bare identifier could be either a type or a const parameter. | **Add an explicit keyword form `TypeArg = Type | "const" , NoStructExpr`**, e.g. `f.[i32, const 4]()` or `zeroes.[i32, const LEN]()`. `const` cannot start a `Type`, keeping the rule LL(1). Const args may also be omitted and inferred from `[T; N]` parameters. |
| **C11** | **Contract keywords collide with user identifiers** | `pure`, `spec`, `requires`, `ensures`, `ensures_err`, `invariant`, `decreases`, `assert`, `forall`, `exists` are reserved as keywords (some were already added); existing Levy/Goose programs may use `pure`, `spec`, or `decreases` as names. | **Reserve them globally** (a deliberate v1 syntax break; listed in the keyword table §1.2). Keep `result`, `old`, `err`, and `to` **contextual** ([CS-4]/[CS-5]) so common variable names remain legal outside contract clauses. Migration: rename with `_` suffix. |
| **C12** | **`never` used by the stdlib but absent from the type grammar** | §8.1 declares `abort`/`exit` returning `never`, but `never` is neither a primitive nor a keyword; the mechanical parser rejects the section. | **Add `never` as a primitive bottom type** (`PrimType` and keyword table). A `never` expression diverges; it coerces to every expected type. This is an accepted additive fix surfaced by mechanical verification. |
| **C13** | **`spec fn` erasure vs. `--contracts=off`** | If `spec fn` is callable only from contracts and erased when contracts are off, an accidental runtime call must still be diagnosed even though the body disappears. | **Diagnose all `spec fn` runtime uses in the front end in every mode** (`off`/`requires`/`full`/`prove`), before erasure. `spec fn` bodies still undergo purity/decidable-fragment checks while contracts are off, so switching modes cannot turn a type error into a valid program. |
| **C14** | **`assert` vs. contract modes** | If `assert <expr>;` were gated by `--contracts`, turning contracts off would silently change program behavior (assertions vanish). | **Keep `assert` as a core runtime check, independent of `--contracts`**: checked in all modes including `off`; v2 `prove` additionally attempts to discharge it statically. Only `requires`/`ensures`/`ensures_err`/`invariant`/`decreases` and refinement checks are mode-gated. |
| **C15** | **Quantifiers in refinement predicates** | Contract clauses allow `forall`/`exists`, but the type-level fragment for `{ x: T \| P }` and `[T; N]` is limited to integer arithmetic, comparisons, boolean logic, and length-of. Allowing quantifiers in types would make v2 SMT discharge non-terminating/brittle. | **Exclude quantifiers from type-level predicates in v1** (E0804). They remain legal in `requires`/`ensures`/`ensures_err`/`invariant`/`decreases`/`spec fn`-free contract clauses. v2 may add bounded quantifiers to the type fragment later (open question 9). |
| **C16** | **Type-level arithmetic: exact-width wrap vs. mathematical SMT integers** | v1 runtime refinement checks use Levy's exact-width two's-complement arithmetic (§4.5), while v2 SMT treats integers as mathematical (unbounded). A predicate could pass in v1 and fail (or vice versa) in v2 at overflow boundaries. | **Document the difference as an open question (8), not silently unify**: v1 uses exact-width arithmetic in the evaluator; v2 `prove` is only applied to obligations whose type-level terms are proven overflow-free, or reports an explicit overflow side-condition. See §12.5.4 and §13.8. |
| **C17** | **Contracts on `spec fn`** | A `spec fn` is contract-only and erased, so giving it `requires`/`ensures` would create contract-on-contract obligations with no runtime body to blame. | **Disallow contract clauses on `spec fn`**; express any preconditions as part of its defining fragment or at the call site's contract. `pure fn` may have contracts. |
| **C18** | **Contract reading of `&T` parameters** | The feature requires mutable-reference parameters to be readable as `p` (exit value) and `old(p)` (entry value), but in ordinary Levy expressions a reference must be explicitly dereferenced (`*p`; only `.` and `[i]` auto-deref, §3.9). | **Allow, in contract clauses only, a reference parameter name `p: &T` used in a value position to denote its pointee** (implicit `*p`), and `old(p)` to snapshot the pointee at entry. `*p`/`old(*p)` remain valid. This is the only contract-specific dereference rule; documented in §12.1. |

---

### 0.3 Goose Language Audit: Adopt, Adapt, or Reject

| Goose Concept | Decision | Rationale |
|---|---|---|
| **Compiler-assigned data stacks + bump allocation** | **Adopt** | Eliminates `malloc`/free-list overhead, destructors, and relocation invalidation while remaining 100% deterministic and C11-portable. |
| **Inferred reference roots (no `'a` annotations)** | **Adopt** | Delivers dangling-reference safety via whole-program specialization without annotation burden. |
| **No Rust-style aliasing/exclusivity rules** | **Adopt** | Without shared-memory concurrency across threads, multiple `&T` aliases are sound under stack + layout rules. |
| **Size classes (`fixed`, `variable`, `resizable`) & tail rule** | **Adopt** | Directly enables inline nested data (`[+][]u8`), sequential variable arrays, and static stack placement. |
| **In-place construction & guaranteed NRVO** | **Adopt** | Lets functions return built-up `[+]T` and `[]T` values without hidden heap allocations or $O(N)$ copies. |
| **Grow-only (`[+]T`) vs. grow-shrink (`[+-]T`) split** | **Adopt** | Essential for separating stable arenas (safe interior `&T` across `push`) from LIFO stacks (no stored `&T`, checked shrink). |
| **Variable-mode vs. fixed-mode ADTs (`Shape` vs. `Shape..`)** | **Adopt** | Sound existential-type rule: fixed mode allows in-place variant replacement; variable mode packs compactly and allows interior `&` into payloads. |
| **Explicit `copy(x)` for non-fixed values** | **Adopt** | Prevents silent $O(N)$ copies of dynamic buffers while keeping fixed-size value semantics natural. |
| **Exact-width integer math + Euclidean `%` + debug overflow trap** | **Adopt** | Eliminates C implicit-promotion bugs, avoids negative-modulo indexing crashes, and keeps `uN` wrapping fast and explicit. |
| **Thread isolation (`thread fn` + flat message copying)** | **Adopt** | Eliminates data races and lock discipline from user data structures completely. |
| **`reusable` / `slot_pool<T>` without stale-handle checks** | **Adapt** | Goose permits silent reading of wrong reused values. Levy replaces this with built-in generational **`Pool[T]` and `T@` handles** so stale accesses fail loudly (or return `null` via `get`). |
| **`return E from f` multi-frame error return** | **Adapt** | Adapted to **`bail expr to target`** (clearer syntax, pairs cleanly with `T ! E`, `?`, `!`, `??`) and lowered via `ctx->err_target` discriminant checks rather than `setjmp`/`longjmp` so intermediate `defer`s run reliably. |
| **Singleton per-type global queues (`qput`/`qget<T>`)** | **Adapt** | Adapted to **explicit typed `Queue[T]` handles**, enabling multiple independent queues of the same type and request/reply patterns. |
| **Compile-time non-escaping closures** | **Adapt** | Kept compile-time-only and non-escaping, but replaced trailing `{ it }` blocks with explicit `\|x\| expr` syntax where `return` returns from the closure and `bail ... to` exits to an enclosing named function. |
| **Decoupled `import` + `namespace` (all public)** | **Adapt** | Adapted to **1-file = 1-module DAG** with explicit `pub` visibility on declarations and struct fields. |
| **Self-relative pointers (`T&<u32>`, `in pool`, `self`)** | **Reject (v1)** | `Pool[T]` handles (`T@`) cleanly solve cyclic graphs and non-nested pools without pointer-offset subtleties or serialization verifiers; self-relative offsets and `from_bytes` are deferred to v2. |
| **`varint` storage type** | **Reject (v1)** | Dual ULEB128/zigzag encodings, write-only-at-construction semantics, and non-addressable `varint&` rules add significant complexity for a niche size optimization; defer to v2. |
| **Transparent references (`r = v`, `.=`, `.==`)** | **Reject** | Requiring `.=` to rebind vs. `=` to assign—and special-casing `.=` inside generic functions—creates persistent cognitive friction. Explicit `*r` deref with `.` auto-deref removes `.=` and `.==` completely. |
| **Multiple return values without a tuple type** | **Reject** | Adding first-class **tuples** `(A, B)` unifies multi-value returns with `match`, `if`/`else`, variables, and generics. |
| **Ad-hoc function overloading & case functions** | **Reject** | Overloading + implicit int-to-float + literal adaptation creates complex tie-breaking rules. Levy uses `impl` methods on types, exhaustive `match`, and compiler-builtin `str`/`format` instead. |
| **Untyped generic parameters (`fn f(x)`)** | **Reject** | Implicitly turning a forgotten type annotation into a generic template hides bugs; Levy requires explicit `[T]` generic lists while still inferring type arguments at call sites. |
| **Per-array index types (`u32 in a`), `root struct`, `linear`, `coro`, `par`/`simd` loops** | **Reject (v1 → v2)** | Each is valuable long-term, but pushes v1 beyond single-developer scope. Marked explicitly as **v2** extensions. |

---

### 0.4 Resolutions of Open Decisions (1–8) [v-contracts]

1. **Blocks: Braces vs. Indentation**
   - **Choice**: **Braces `{ ... }`** with required semicolons on non-block statements and optional trailing expression in blocks.
   - **Justification**: Braces survive refactoring, code formatting, and expression-oriented control flow (`let x = if c { a } else { b };`) cleanly, and permit multi-line method chains without indentation-stack lexer state.
   - **Alternatives**: Significant indentation (Python/Nim/Lobster-style; rejected due to expression-block fragility and whitespace sensitivity); keyword terminators (`end`, Lua/Ruby-style; rejected as overly verbose in short expressions).

2. **Pools and Handles (`Pool[T]` and `T@`)**
   - **Choice**: Built-in generic type **`Pool[T]`** (fixed-size `T` only) backed by a single grow-only data stack with an intrusive freelist inside dead slots, paired with 16-byte flat handles **`T@`** (`{ u64 pool_id, u32 index, u32 gen }`, `gen == 0` reserved as `null` for `T@?`).
   - **Surface Syntax**:
     - Construct: `var pool = Pool.[Enemy].new();`
     - Allocate: `let h: Enemy@ = pool.alloc(Enemy { hp: 100, .. });`
     - Checked indexing (panics/aborts if stale/wrong pool): `pool[h].hp -= 10;`
     - Safe optional lookup (`&Enemy?` or `&const Enemy?`): `if let Some(e) = pool.get(h) { ... }`
     - Validity query: `pool.valid(h) -> bool`
     - Free: `pool.free(h);` (aborts on stale/double-free) and `pool.try_free(h) -> bool` (returns `false` on stale)
     - Clear: `pool.clear();` (invalidates all handles by advancing every live slot's generation)
   - **Stale-Handle Behavior**: Generations start at `1` (odd = alive, even = free). Freeing increments `slot.gen` by 1 (even, pushed onto intrusive freelist); reallocating increments `slot.gen` by 1 (odd). If `slot.gen >= 0xFFFFFFFE`, the slot is permanently retired instead of re-queued, preventing $2^{31}$-reuse ABA wraparound. Comparing `pool_id`, `index < len`, `(gen & 1) == 1`, and `slot.gen == h.gen` makes stale-handle and cross-pool detection 100% deterministic at runtime. Taking `&pool[h]` creates a zero-cost `T&` rooted at `pool` whose liveness prevents `pool.free`/`pool.clear` at compile time, while `T@` handles are flat values that can be stored anywhere (including cyclic graphs) with zero lifetime annotations.
   - **Alternatives**: (a) Pointer-carrying fat handles (`{ pool*, index, gen }`) enabling `h.hp` without naming `pool` (rejected: forces root-lifetime tracking onto handles, sacrificing storable cyclic graph simplicity); (b) Unchecked indices / Goose `slot_pool` (rejected: silent wrong-element reads); (c) 8-byte `{ u32 index, u32 gen }` without `pool_id` (rejected: handle from `pool_a` could accidentally collide with `pool_b`).

3. **Comments and String Literals**
   - **Choice**: `//` single-line comments, **nesting** `/* ... */` block comments; `"..."` single-line escaped strings (UTF-8 escapes `\n \r \t \0 \\ \" \' \xNN \u{...}`), `r"..."` / `r#"..."#` inline raw strings, and `"""..."""` dedented multiline raw strings (stripping the closing delimiter's leading indentation from every content line). No string interpolation in v1; `str(...)` and `format(...)` handle formatting.
   - **Justification**: Nesting `/* */` lets developers comment out code blocks safely; `r#"..."#` handles regexes and Windows paths cleanly; `"""..."""` avoids ugly indentation breaks inside nested blocks.
   - **Alternatives**: Non-nesting C `/* */` (error-prone); backtick `` `...` `` raw strings (cannot contain backticks); Zig `\\` per-line literals (clean diffs, awkward for inline regexes).

4. **Module/Import System and Visibility Rules**
   - **Choice**: **1 file = 1 module**, resolved as a **DAG** (no cyclic imports) rooted at the entry file. `import std::io;` binds `io`; `import std::io as my_io;` aliases it; `import std::io::{println, read_file};` brings specific public items into scope. All declarations (`fn`, `struct`, `enum`, `impl` methods, `type`, `const`, `let`, `var`) and `struct` fields are **module-private by default** and exported via `pub`. A `pub struct` with any private field cannot be constructed via struct literal outside its defining module (enforcing invariant constructors like `new()`).
   - **Justification**: Eliminates Goose's confusion between file path and `namespace`, guarantees deterministic topological global initialization order, and gives real encapsulation via `pub` without traits or headers.
   - **Separate Compilation Note**: While `pub` + DAG imports map easily to separate compilation, whole-program monomorphization across module boundaries (root inference, stack counts, `bail ... to` checking) requires serializing AST/MIR into module interface artifacts if separate compilation is added in v2.
   - **Alternatives**: Goose's decoupled `import` + `namespace` with everything public (rejected: poor encapsulation, confusing name lookup); allowing cyclic imports (rejected: ambiguous global initialization order).

5. **Generics: Syntax and Semantics**
   - **Choice**: **Bracket syntax `[T, U]`** on declarations and types (`struct Box[T]`, `fn sort[T](...)`, `Pool[Node]`), **`.[T]`** for explicit type arguments in expression position (`qget.[Job]()`, `Pool.[Node].new()`, `xs.map.[i32](...)`), **call-site inference** when arguments constrain `T`, **`const N: Type`** integer generics (`[const N: i64]`), and **`F: fn(...)`** compile-time closure bounds. Explicit compile-time integer arguments use the unambiguous keyword form `f.[i32, const 4]()` or `zeroes.[i32, const LEN]()` (§0.2 C10; inferred when a `[T; N]` parameter determines `N`). Whole-program **monomorphization** (C++ template-style checking at concrete instantiations, no traits/typeclasses in v1). No ad-hoc function overloading.
   - **Justification**: `[T]` + `.[T]` keeps the grammar strictly LL(2) without C++/Rust `<` vs. `>` lookahead hacks, integrates cleanly with `Pool[T]`, and avoids ad-hoc overloading ambiguity.
   - **Alternatives**: `<T>` + `::<T>` (rejected: collides with `<` comparison and clashes with `Pool[T]`); Rust-style traits/bounded generics (deferred to v2 to keep compiler scope single-developer sized).

6. **Closures and Function Values**
   - **Choice**: **Compile-time only, non-escaping** closures (`|x, y| x + y`, `|| work()`, `|x: i32| { ... }`) and function items, usable *only* as arguments to generic `[F: fn(A) -> R]` parameters (or directly called). Closures capture outer locals lexically by reference under normal root/writability/shrink rules. `return` inside a closure returns from the **closure**; multi-frame exits use `bail val to ancestor_fn;`.
   - **Allowed**: Passing named functions or `|...|` closures to generic HOFs (`filter`, `map`, `sort`), capturing outer `let`/`var`/`[+]T`/`Pool[T]`, nesting closures, calling generic HOFs that infer closure return types per instantiation.
   - **Disallowed (compile-time errors)**: Assigning a closure or function item to a `let`/`var`/global, storing one in a struct/enum/tuple/array/pool, returning one from a function, comparing for equality, passing across `spawn` or `Queue[T]`, or forming runtime function pointers (deferred to v2).
   - **Justification**: Static call-graph knowledge is mandatory for root inference, static stack assignment `N`, and `bail ... to` path checking. Every HOF call monomorphizes and inlines into a direct loop with zero closure allocation.
   - **Alternatives**: Heap-allocated escaping closures (impossible without GC/heap); stack-allocated fat pointers with lifetime annotations (adds Rust-like lifetime syntax); non-capturing runtime C `fn` pointers (complicates `bail ... to` call-graph soundness; deferred to v2).

7. **Concurrency Surface Syntax**
   - **Choice**: Shared-nothing workers declared with **`thread fn name(params...)`** (separate program instance with its own data stacks and copied globals), spawned with **`spawn name(args...) -> Thread`** or **`spawn_contained name(args...) -> Thread`**, joined via **`t.wait() -> bool`** / **`t.wait_msg(&err_buf) -> bool`**, and communicating via explicit **`Queue[T]`** handles (`Queue.[T].new()`, `Queue.[T].bounded(cap)`, `.put(v) -> bool`, `.get() -> T`, `.poll() -> T?`, `.get_timeout(ms) -> T?`, `.limit(n)`). Only **Flat** (`Send`) types may be passed to `spawn` or stored in `Queue[T]`.
   - **Justification**: Explicit `Queue[T]` handles allow multiple queues of the same type and request-reply patterns (improving on Goose's singletons) while matching `levy_rt.h`'s `levy_queue*` API cleanly.
   - **Alternatives**: Goose singleton global queues (`qput`/`qget<T>()`, rejected due to single-instance limitation); Rust `Arc<Mutex<T>>` shared memory (rejected: destroys aliasing simplicity); structured-only scoped threads (simpler memory, prevents daemon/pipeline workers; possible v2 addition).

8. **FFI Syntax (Calling C & Exposing Levy to C)**
   - **Choice**:
     - Calling C: **`extern fn c_name(p: T) -> R;`** (with optional `= "actual_c_symbol"`), **`extern "lib" { fn ...; }`** for dynamic shared library binding, **`extern struct`** for C-ABI natural alignment, and opaque **`c_ptr`** for foreign pointers (cannot be dereferenced in safe Levy code).
     - Exposing to C: **`export fn name(...) -> R { ... }`** (optional `export "c_sym"`), generating C-ABI wrappers + `--header out.h` with `levy_init(argc, argv)` and `levy_exit()`.
     - Allowed FFI boundary types: primitives (`bool`, `i8..i64`, `u8..u64`, `isize`, `usize`, `f32`, `f64`), `c_ptr`, fixed-size `extern struct`s, fixed arrays `[T; N]` of them, `&T` / `&const T` references (C pointers), and `[:]T` / `[:]const T` slices (`levy_slice { void *data; int64_t len; }`).
   - **Justification**: Separates Levy's packed internal layout from C's padded ABI explicitly via `extern struct`, preventing silent cross-ABI corruption while keeping zero-overhead direct C11 calls.
   - **Alternatives**: Making all Levy structs C-aligned by default (wastes memory in tight arrays); allowing arbitrary Levy structs in `extern fn` (breaks silently when fields aren't naturally aligned).

---

## 1. Lexical Structure

Levy source files are UTF-8 encoded text. An optional UTF-8 BOM (`0xEF 0xBB 0xBF`) at byte 0 is ignored. Line endings (`\r\n` or `\n`) normalize to `\n`.

### 1.1 Whitespace & Comments

- **Whitespace**: ASCII space (`0x20`), horizontal tab (`\t`), `\r`, `\n`.
- **Line comments**: `//` through end of line (`\n`). Doc-comment convention `///` is lexed identically as a comment.
- **Block comments**: `/* ... */` **nest** to arbitrary depth (`/* outer /* inner */ still comment */`). Unclosed block comments are lexical errors.

### 1.2 Identifiers & Keywords [v-contracts]

- **Identifiers**: Match `[A-Za-z_][A-Za-z0-9_]*`, excluding reserved keywords and the standalone wildcard token `_`.
- **Wildcard**: `_` is a dedicated token used in patterns (`let _ = ...;`, `match x { _ => ... }`, `ensures_err _ => ...`) and ignored `for` loop bindings (`for _ in 0..n`).

| Category | Keywords |
|---|---|
| **Declarations** | `import`, `pub`, `struct`, `enum`, `impl`, `type`, `fn`, `let`, `var`, `const`, `extern`, `export`, `thread`, `recursive`, `pure`, `spec` |
| **Contracts & Verification** | `requires`, `ensures`, `ensures_err`, `invariant`, `decreases`, `assert`, `forall`, `exists` |
| **Types & Primitives** | `bool`, `i8`, `i16`, `i32`, `i64`, `isize`, `u8`, `u16`, `u32`, `u64`, `usize`, `f32`, `f64`, `c_ptr`, `never` |
| **Control Flow** | `if`, `else`, `match`, `while`, `for`, `in`, `loop`, `block`, `break`, `continue`, `return`, `defer`, `guard`, `bail` |
| **Literals & Intrinsics** | `true`, `false`, `null`, `self`, `copy`, `default`, `sizeof`, `spawn`, `spawn_contained`, `as` |

- **Contextual words**: `to` (recognized after `bail Expr` inside a `bail` statement), `Self` (type alias inside `impl`), `Pool`, `Queue`, `Thread`, `Some`, `Ok`, `Err` (prelude identifiers/constructors), and contract-scoped names `result` (bound in `ensures`), `old` (function-like snapshot operator in `ensures`/`ensures_err`), and `err` (bound in `ensures_err`). Outside contracts, `result`, `old`, and `err` remain ordinary identifiers; `old` is recognized as the snapshot operator only when clause kind is `ensures`/`ensures_err` ([CS-5], §2.2).
- **`never` (bottom type)**: a `never` expression diverges (calls `abort`/`exit`, or a diverging jump); it coerces to any expected type. Reserved as a keyword ([v-contracts], §0.2 C12).
- **Single-token multi-char keywords/operators**: `as!` (`AS_BANG`), `..=` (`DOTDOTEQ`), `..` (`DOTDOT`), `::` (`COLONCOLON`), `->` (`ARROW`), `=>` (`FATARROW`), `??` (`QQ`), `+%` (`PLUS_WRAP`), `-%` (`MINUS_WRAP`), `*%` (`STAR_WRAP`), `&&`, `||`, `==`, `!=`, `<=`, `>=`, `<<`, `>>`, `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`, `<<=`, `>>=`.

### 1.3 Literals

| Kind | Examples | Rules |
|---|---|---|
| **Integer** | `42`, `1_000_000`, `0xFF_00`, `0b1010_0101`, `0o755` | Arbitrary-radix underscores allowed only *between* two digits (`1__0`, `1_`, `0x_1` are errors). No type suffix; untyped constant adapts to any integer type holding its value (default `i64`, or `u64` if $> 2^{63}-1$ and $\le 2^{64}-1$). |
| **Float** | `3.14`, `1_000.5e-2`, `2e10` | `.` starts a fraction *only* if followed immediately by a decimal digit (so `0..10` lexes as `0`, `..`, `10`, never `0.` + `.10`). Adapts to `f32` or `f64` (default `f64`). |
| **Character** | `'a'`, `'\n'`, `'\x7F'`, `'\u{1F600}'` | Yields an untyped integer constant of the Unicode scalar value (fits `u8` for ASCII `'a'`..`'z'`, `u32` for wider code points). |
| **String** | `"hello\n"`, `"byte \x00"` | UTF-8 byte slice literal (`[:]const u8`), stored in static read-only data. Escapes: `\n`, `\r`, `\t`, `\0`, `\\`, `\"`, `\'`, `\xNN` (2 hex digits), `\u{H...}` (1–6 hex digits, UTF-8 encoded). Unescaped newlines inside `"..."` are errors. |
| **Raw String** | `r"C:\Users\levy"`, `r#"say "hi""#` | Zero escape processing. `r` followed by $k \ge 0$ `#` characters and `"` ends at `"` followed by $k$ `#` characters. |
| **Multiline String** | `"""\n  hi\n  """` | Opening `"""` must end its line; closing `"""` must start its line after optional horizontal whitespace (`ind`). Raw (no escapes). Every non-empty content line must begin with `ind`, which is stripped; lines with only whitespace shorter than `ind` become empty. Leading/trailing delimiter newlines are excluded. |
| **Boolean / Null** | `true`, `false`, `null` | `null` adapts to any optional type `T?`. |

### 1.4 Operators: Precedence & Associativity [v-contracts]

Listed from **highest** (tightest) to **lowest** (loosest) binding power:

| Level | Operators | Category | Associativity | Notes |
|---:|---|---|---|---|
| **1** | `()`, `[]`, `.field`, `.0`, `.method()`, `.[T]`, `?`, `!` | Postfix | Left-to-right | `?` propagates `T?`/`T!E`; `!` force-unwraps |
| **2** | `-`, `!`, `~`, `*`, `&`, `&const` | Prefix Unary | Right-to-left | `!` is `bool` NOT; `*` deref; `&` address-of |
| **3** | `as`, `as!` | Type Cast | Left-to-right | Target must be `CastTargetType` |
| **4** | `*`, `/`, `%`, `*%` | Multiplicative | Left-to-right | `%` is Euclidean; `*%` is wrapping mul |
| **5** | `+`, `-`, `+%`, `-%` | Additive | Left-to-right | `+%`/`-%` are wrapping add/sub |
| **6** | `<<`, `>>` | Bit Shift | Left-to-right | Logical/arithmetic per signedness; shift masked |
| **7** | `&` | Bitwise AND | Left-to-right | |
| **8** | `^` | Bitwise XOR | Left-to-right | |
| **9** | `|` | Bitwise OR | Left-to-right | |
| **10** | `<`, `<=`, `>`, `>=` | Relational | **Non-associative** | `a < b < c` is a syntax error |
| **11** | `==`, `!=` | Equality | **Non-associative** | Structural equality (`a == b == c` rejected) |
| **12** | `&&` | Logical AND | Left-to-right | Short-circuiting, `bool` only |
| **13** | `||` | Logical OR | Left-to-right | Short-circuiting, `bool` only |
| **14** | `??` | Coalescing | **Right-to-left** | Short-circuiting unwrap/fallback; RHS may jump |
| **15** | `forall i in lo..hi : body`, `exists i in lo..hi : body` | Quantifier | Right-extending body | Lowest precedence, and only legal at the **top level of an expression** (or parenthesized). Valid in contracts, invariants, and `spec fn`; in refinement predicates only in v2 (v1 rejects quantifiers in types, §12.5). |

*(Assignments `=`, `+=`, `-=`, `*=`, `/=`, `%=`, `&=`, `|=`, `^=`, `<<=`, `>>=` and `assert <expr>;` are **statements**, never expressions, preventing `if x = 1` and chained assignment hazards.)*

### 1.5 Newlines & Statement Termination [v-contracts]

- **Semicolon-terminated statements**: Variable declarations (`let`/`var`/`const`), `import`, `type`, `global`, `guard c;`, `defer stmt;`, `assert expr;`, assignments, jumps (`return`, `bail`, `break`, `continue`), and non-block expression statements require `;`.
- **Block-ended statements**: Statements whose top-level form ends in a brace block (`if ... { }`, `match ... { }`, `while ... { }`, `for ... { }`, `loop { }`, `block { }`, `{ ... }`, `defer { }`, `guard ... else { }`) **do not require `;`** and terminate immediately at their closing `}`. An extra `;` after `}` is accepted and ignored.
- **Newlines are non-significant whitespace** everywhere except inside single-line comments, single-line string literals, and multiline `"""..."""` delimiter lines. Expressions freely span multiple lines without continuation markers.
- **Trailing block expressions**: Inside `{ Stmt* Expr? }`, the final expression omitting `;` supplies the block's result value (if all branches agree). Putting `;` after it turns the expression into a statement and gives the block unit type `()`.

---

## 2. Formal Grammar

The normative machine-readable grammar lives in [`grammar.ebnf`](grammar.ebnf) and is formulated for a **single-pass LL(2) recursive-descent + Pratt expression parser** with **no unbounded lookahead**.

### 2.1 Core Top-Level & Type Productions (Summary) [v-contracts]

```ebnf
Program        = { ImportDecl } , { TopDecl } ;
TopDecl        = StructDecl | EnumDecl | ImplDecl | TypeAliasDecl | FnDecl | ExternBlock | GlobalDecl ;

ContractClause = "requires" , NoStructExpr
               | "ensures" , NoStructExpr
               | "ensures_err" , ErrorContractTarget , "=>" , NoStructExpr ;
ErrorContractTarget = "_" | QualIdent , [ "." , IDENT ] ;
LoopContract   = "invariant" , NoStructExpr | "decreases" , NoStructExpr ;
AssertStmt     = "assert" , Expr , ";" ;
QuantExpr      = ( "forall" | "exists" ) , IDENT , "in" , RangeExpr , ":" , Expr ;
RangeExpr      = CoalesceExprNoStruct , ".." , [ "=" ] , CoalesceExprNoStruct ;
Expr           = QuantExpr | CoalesceExpr ;       (* quantifier = lowest precedence *)
NoStructExpr   = QuantExprNoStruct | CoalesceExprNoStruct ;
TypeArg        = Type | "const" , NoStructExpr ;  (* explicit const generic arg *)

Type           = OptType , [ "!" , OptType ] ;
OptType        = PrefixType , [ "?" ] ;
PrefixType     = "&" , [ "const" ] , PrefixType
               | "[" , "]" , PrefixType
               | "[" , ":" , "]" , [ "const" ] , PrefixType
               | "[" , "+" , "]" , PrefixType
               | "[" , "+" , "-" , "]" , PrefixType
               | "[" , ".." , "]" , PrefixType
               | "[" , ".." , Expr , "]" , PrefixType
               | "[" , Type , ";" , Expr , "]"
               | HandleType ;
HandleType     = BaseType , [ "@" ] ;
BaseType       = PrimType
               | QualIdent , [ GenericArgs ] , [ ".." ]
               | RefinementType
               | "(" , [ TupleTypeInner ] , ")"
               | FnType ;
RefinementType = "{" , IDENT , ":" , Type , "|" , NoStructExpr , "}" ;
```

Notice why `PrefixType` is strictly **LL(2)**: because Levy has no unary `+` operator, `[` followed by `]`, `:`, `+`, `+-`, or `..` picks those 6 forms immediately, and anything else inside `[...]` is `[Type; Expr]`. Generic types `Ident[TypeList]` and `.[TypeList]` never overlap with `<` or `>` binary operators, and `{ ident : Type | ... }` starts unambiguously with `{` in `BaseType`.

### 2.2 Context-Sensitive Rules Callout (`[CS-1]` – `[CS-5]`) [v-contracts]

Every departure from pure context-free parsing is strictly bounded and isolated to five points:

1. **`[CS-1]` Block-ended statement boundary**:
   When parsing a statement inside `Block`, if the statement begins with `if`, `match`, `while`, `for`, `loop`, `block`, or `{`, the parser stops immediately at the closing `}` (consuming an optional `;`) and does **not** invoke Pratt infix continuation. To use a block expression's value as an infix operand (e.g., `(if c { 1 } else { 2 }) + 3`), parentheses are required.
2. **`[CS-2]` Struct literal suppression in header/contract/refinement positions (`NoStructExpr`)**:
   Just as in Rust, `if Foo { ... }` or `requires Foo { ... }` would be ambiguous between `Foo { ... }` as a struct literal and `Foo` followed by the body `{ ... }`. Therefore, expressions directly inside the headers of `if`, `while`, `for ... in`, `match`, `guard`, function contracts (`requires`, `ensures`, `ensures_err`), loop contracts (`invariant`, `decreases`), quantifier bounds/bodies, and refinement type predicates `{ x: T | P }` are parsed in `NoStructExpr` mode, which suppresses `StructLitBody` after `QualIdent`, `.IDENT`, and `.GenericArgs`. Wrapping in parentheses `(Foo { x: 1 })` re-enables struct literals.
3. **`[CS-3]` Nested tuple index token splitting (`t.0.1`)**:
   In `let x = t.0.1;`, maximal-munch lexing turns `0.1` after the first `.` into a `FLOAT_LIT` `"0.1"`. In `PostfixOp` after `.`, if the parser sees a `FLOAT_LIT` whose raw lexeme consists solely of `<digits>.<digits>` (no exponent, no underscores at boundaries), it splits it into two consecutive tuple-field accesses `.first` `.second` (matching `rustc`).
4. **`[CS-4]` Contextual `to` in `bail Expr to QualIdent`**:
   To avoid reserving the common identifier `to` as a global keyword, `to` is contextual inside `bail`: while parsing `bail`'s `Expr`, `to` has no infix binding power, so Pratt expression parsing stops naturally at an unparenthesized `to` token; `JumpExpr` then requires the identifier `"to"` followed by `QualIdent` (so `bail to to recover;` parses `to` as the primary `Expr`, then `"to"`, then `recover`).
5. **`[CS-5]` Contract-scoped contextual names (`result`, `old`, `err`)**:
   These three names are ordinary identifiers everywhere except inside contract clauses. The parser resolves them by clause kind with no lookahead: in `ensures`/`ensures_err`, a bare identifier `result` resolves to the return value binding, `err` (only in `ensures_err`) resolves to the error binding, and a call-shaped `old(<expr>)` resolves to the snapshot operator rather than a user function named `old`. In `requires`, `invariant`, `decreases`, and refinement predicates all three are ordinary identifiers (using them as special names is a compile error, §11.13/E0805). Since resolution depends only on the clause keyword already consumed, this is LL(1).

---

## 3. Types

### 3.1 Size Classes & Flatness Classification [v-contracts]

Every concrete monomorphized type belongs to one of three **size classes**, which determine copying, placement, and stack allocation:

| Size Class | Meaning | Types in Class |
|---|---|---|
| **Fixed** | Byte size is a compile-time constant. | Primitives (`bool`, `i8..i64`, `isize`, `u8..u64`, `usize`, `f32`, `f64`, `c_ptr`, `never`), `&T`, `&const T`, `T@`, `[:]T`, `[:]const T`, `[T; N]`, `[..N]T`, fixed-mode `enum`, `T?` (of fixed `T`), `T ! E` (of fixed `T, E`), tuples/structs of fixed fields, refinements `{ x: T | P }` of fixed `T`. |
| **Variable** | Size fixed at construction; never changes thereafter. | `[]T`, `[..]T`, variable-mode `enum..` (without resizable payloads), `T?`/`T ! E` wrapping variable types, structs/tuples with variable fields and no resizable field. |
| **Resizable** | Length may grow (or shrink) after construction; elements top a data stack. | `[+]T`, `[+-]T`, `Pool[T]`, variable-mode `enum..` with a resizable variant payload, structs/tuples whose **final** field is resizable. |

**Flat (`Send`) types**: A type is **Flat** iff it contains **no references** (`&T`, `&const T`), **no slices** (`[:]T`, `[:]const T`), **no `Pool[T]`**, and **no `c_ptr`** at any depth. (Handles `T@` and `Queue[U]` *are* Flat provided `Queue[T]` is not transitively cyclic; see §7.) Only Flat types may cross thread boundaries; only a strict subset of fixed Flat types + raw slices/refs may cross C FFI (§7, §8).

### 3.2 Primitives

- **Signed integers**: `i8`, `i16`, `i32`, `i64`, `isize` (two's complement, pointer-sized `isize`).
- **Unsigned integers**: `u8`, `u16`, `u32`, `u64`, `usize`.
- **Floating point**: `f32` (IEEE-754 binary32), `f64` (IEEE-754 binary64).
- **Boolean**: `bool` (`true` = `1`, `false` = `0`, 1 byte storage).
- **Foreign pointer**: `c_ptr` (opaque C `void*`, nullable via `c_ptr?` or `null` check helper; **cannot be dereferenced or offset in Levy** — usable only to pass opaque handles across `extern fn`).
- **Bottom type**: `never` (uninhabited; a diverging expression such as `abort(...)`, `exit(...)`, or a `never`-typed jump). `never` coerces to any expected type and is only valid as a return type or diverging expression result.

### 3.3 Structs

```levy
pub struct Record {
    pub id: u32,
    tag: u8 = 0,
    name: []u8,       // inline variable-size frozen string
    items: [+]Item,   // optional final resizable tail
}

pub extern struct CPoint {
    tag: u8,
    x: i32,
    y: i32,
}
```

- **Default `struct`**: Packed in declaration order with alignment 1 and **zero implicit padding**. Unaligned scalar fields are loaded/stored safely via `memcpy` in C11.
- **`extern struct`**: Uses the target C compiler's natural C ABI alignment and padding, restricted to C-FFI-compatible fixed fields.
- **Field defaults**: Any field may declare `= Expr` (evaluated per construction in declaration order, allowed to reference globals/constants, never sibling fields or caller locals). Struct literals ending in `..` fill remaining fields with their declared defaults or type defaults (`0`, `false`, `null`, `[]`).
- **Visibility**: Fields are module-private unless marked `pub`. External modules cannot use struct-literal syntax if any field is private.
- **Tail placement rule**: Variable fields may sit anywhere (accessing fields *after* a variable field computes dynamic byte offsets). A **resizable** field may appear **at most once** in a struct and **must be the final field** (recursively: a struct whose final field is resizable is itself resizable and may only be the final field of an enclosing struct).

### 3.4 Enums / Sum Types (Fixed vs. Variable Mode)

```levy
pub enum Shape {
    Dot,
    Circle(f64),
    Rect { w: f64, h: f64 },
}
```

Every `enum` declaration supports two storage modes chosen at the **type use site** (following Goose):

- **Fixed mode (`Shape`)**: Allowed only when all variant payloads are Fixed. Layout = tag (`u8` for $\le 256$ variants, `u16` otherwise) + `max(sizeof(payload))` bytes.
  - Elements can be randomly indexed `[i]` and overwritten in place with a different variant (`s = Shape.Dot;`).
  - **Interior references into payloads are forbidden** (because overwriting the variant could reinterpret memory at a different type). `match` binds payloads by value (or `copy`).
- **Variable mode (`Shape..`)**: Layout = tag + exact active variant payload bytes.
  - Packs small variants tightly without wasting space on the largest variant; variable-size or resizable payloads are allowed.
  - **Variant replacement in place is forbidden** (unless reassigning a whole resizable `enum..`). Because the tag never changes once constructed, **interior `&` references into payloads are allowed** in `match` (`Shape.Rect { w, h }` matched on `&s` yields `&f64` fields)!
  - Arrays of `Shape..` are **sequential**: iterable with `for`, not randomly indexable with `[i]` (use a parallel `[+]u32` offset array or `Pool[Shape]` if random access is needed).

### 3.5 Tuples

- **Syntax**: `()` (unit, 0 bytes logically; 1 dummy byte in C structs), `(T,)` (1-tuple), `(A, B, ...)` (N-tuple).
- **Layout**: Packed identically to anonymous structs in element order; obeys the same placement rules (at most one resizable element, strictly in the final position).
- **Access**: Zero-based `.0`, `.1`, or pattern destructuring `let (a, b) = pair;`.

### 3.6 Fixed, Variable, Bounded, and Growable Arrays [v-contracts]

All arrays store elements contiguously in memory with zero heap indirection (except element storage on a compiler-assigned data stack for `[+]` / `[+-]`):

| Type | Size Class | Metadata | Elem Restriction | Indexing | Grow / Shrink |
|---|---|---|---|---|---|
| `[T; N]` | Fixed | None (`N` is compile-time const or `const` generic) | Fixed only | `a[i]` (bounds checked) | Neither |
| `[]T` | Variable | Length (`u32` default; `u64` if $> 2^{32}-1$) | Fixed or Variable | Fixed elems: `a[i]`; Variable elems: sequential `for` only | Frozen at construction |
| `[..N]T` | Fixed | Length (`smallest uint fitting N`) | Fixed only | `a[i]` (checked vs `len`) | Grow & shrink in place up to `N` (aborts past `N`) |
| `[..]T` | Variable | Capacity + Length (`u32`) | Fixed only | `a[i]` (checked vs `len`) | Grow & shrink in place up to runtime `cap` |
| `[+]T` | Resizable (Grow-only) | Header `{ base*, len }` + Stack top | Fixed or Variable | Fixed elems: `a[i]`; Variable elems: sequential `for` only | Grow by bump anytime; shrink (`pop`/`truncate`/`clear`) **only when no `&`/`[:]` into it is live** |
| `[+-]T` | Resizable (Grow-shrink) | Header `{ base*, len }` + Stack top | Fixed only | `a[i]` | Grow & shrink anytime no variable holds `&`/`[:]` into it (refs cannot be stored!) |

### 3.7 Slices & Strings

- **Slices (`[:]T` and `[:]const T`)**: A fat pointer `{ data: T*, len: i64 }` (16 bytes, ABI-identical to `levy_slice`). Created by `arr[lo..hi]`, `arr[lo..=hi]`, `arr[..]` or implicit array-to-slice coercion at function arguments and typed slice slots (`arr` -> `[:]const T`; `&arr` -> `[:]T` when `arr` is `var`). Slices of variable-element arrays (`[:]Shape..`) are sequential (iterable, not indexable).
- **Strings**: Levy has **no distinct primitive string class**. A string is simply an array/slice of UTF-8 `u8` bytes:
  - String literals `"abc"` have type `[:]const u8`.
  - String builders have type `[+]u8`.
  - Compact frozen strings inside structs have type `[]u8`.
  - Inline fixed-max strings in structs have type `[..32]u8`.
  UTF-8 validity is upheld by string literals and checked on demand via `str::is_valid_utf8`; indexing `s[i]` yields a `u8` byte in $O(1)$.

### 3.8 Optionals (`T?`) and Error Unions (`T ! E`)

- **Optionals (`T?`)**: Represents either a value of `T` or `null`.
  - **Zero-overhead niche representation** for `&T`, `&const T`, `T@`, `c_ptr` (`NULL` pointer or `gen == 0`).
  - Tagged struct `{ bool has_val; T val; }` for primitives, structs, enums, tuples, arrays, and slices.
  - Implicitly promotes `x: T` into `T?` where expected (`Some(x)` also works explicitly). Not transparent: requires `if let`, `guard let`, `match`, flow narrowing (`x != null`), `?`, `!`, or `??`.
- **Error Unions (`T ! E`)**: Tagged sum `{ bool is_ok; union { T ok; E err; }; }` constructed via `Ok(val)` (or `return val;` directly when `T` and `E` are distinct) and `Err(e)`. Inspected via `match`, `if let`, `?`, `!`, or `??` (§6).

### 3.9 References (`&T`, `&const T`)

- **Explicit dereference, auto-dot**: `&T` is a non-null machine address (8 bytes, or 16-byte fat pointer `{ header*, stack_id }` when referencing a resizable `[+]T` / `[+-]T` / `Pool[T]`).
- Reading/writing the pointee uses `*r`; accessing fields, indexing, and calling methods (`r.x`, `r[0]`, `r.push(v)`) **auto-dereferences** `r`.
- `&const T` forbids mutation of the pointee and forbids calling `&self` mutating methods. Any `&T` coerces implicitly to `&const T`; dropping `const` is never permitted.
- Taking `&x` (mutable) is legal **only** on `var` bindings (or fields/elements reached through `var` or `&T`). Taking `&const x` is legal on `let`, `var`, and temporaries (subject to scope rules).

### 3.10 Pools & Generational Handles (`Pool[T]` and `T@`)

- `Pool[T]` (where `T` is Fixed) is a built-in resizable arena storing `{ gen: u32, payload_or_next_free }` slots on a single grow-only data stack via an intrusive freelist.
- `T@` is a **16-byte Flat handle** `{ pool_id: u64, index: u32, gen: u32 }`. `gen == 0` is never issued by `Pool.alloc`, so `T@?` represents `null` in the same 16 bytes with no extra tag.
- `T@` carries **no pointer** and **no compile-time root**. It can be copied, stored in structs/globals/arrays, or placed inside `Pool[T]` elements themselves to form arbitrary cyclic graphs, while stale accesses fail safely at runtime (§5.3).

### 3.11 Function Types (`fn(A, B) -> R`)

- Function types denote the signature of compile-time callable entities (named functions and closures).
- In v1, `fn(...) -> ...` **may appear only as a constraint on a generic parameter** (`[F: fn(i32) -> bool]`). Storing a `fn` value in a variable, field, array, or return type is a compile error (§0.4 #6).
- Omitting `-> R` defaults the return type to unit `()`.

### 3.12 Refinement & Value-Indexed Types [v-contracts]

- **Refinement types** `{ x: T | P }` constrain a base type `T` with a boolean predicate `P` drawn from the **type-level decidable fragment** (§12.5). `x` is bound only inside `P`. Named aliases such as `type Pos = { x: i32 | x > 0 };` introduce a refined view of `T` with the **identical runtime representation and size class** as `T` (the predicate is erased from layouts).
- **Refinement checking sites (v1, `full` mode)**: `let`/`var`/`const` initializers and assignments whose destination has a refined type; function arguments passed to refined parameters; values returned from a refined return type; struct-literal fields with refined types. In `requires` mode only refined *parameters* (at call/entry) are checked; in `off` none are checked. v1 checks abort on violation with blame `refinement` (§12.6); v2 `prove` discharges them with an SMT solver (§12.5).
- **Value-indexed types** `[T; N]` and compile-time integer generics (`fn f[T, const N: usize](a: [T; N])`) index fixed-length array types by compile-time integer expressions from the same fragment. `N` must reduce to a non-negative integer constant at monomorphization; an unknown or negative `N` is a compile error (E0804).
- **Explicit const generic arguments** use the keyword form `f.[i32, const 4]()` or `zeroes.[i32, const LEN]()` (§0.2 C10); otherwise `N` is inferred from `[T; N]` arguments.
- **No full dependent-type language**: no user proofs, tactics, or arbitrary computation in types. Quantifiers are allowed in contract expressions (§12.1) but, in v1, **not** in refinement predicates or array bounds; see §12.5 and §13 (open questions).
- **Out of scope (v1 and v2)**: dependent function types, `Prop`/proof terms, rewrite/reflection, type-level recursion, and non-terminating type computations.

---

## 4. Semantics

### 4.1 Evaluation Order [v-contracts]

Evaluation is **strictly left-to-right** everywhere:
1. Binary operators (`a + b`, `a && b`, `a ?? b`): evaluate `a` completely before `b` (`&&`, `||`, `??` short-circuit).
2. Function and method calls `recv.f(a1, a2, a3)`: evaluate `recv`, then `a1`, `a2`, `a3` in order.
3. Array/tuple literals `[e1, e2, e3]`, `(e1, e2)`: left to right.
4. Struct literals `S { f1: e1, f2: e2 }`: evaluated in **declaration order** (writing named fields out of declaration order is permitted when reordered expressions are provably effect-free; otherwise the compiler requires declaration order so in-place stack construction needs no staging copies).
5. Assignments `lhs = rhs`: evaluate `lhs` storage place first, then `rhs`. Compound assignments `lhs += rhs` evaluate `lhs` place once, read its current value, evaluate `rhs`, compute, and store. (Whole-resizable assignment `a = expr` clears `a` first and rejects any reference to `a` inside `expr`.)
6. Function contracts & `old(...)` snapshots: On function entry, **parameter refinements (in parameter declaration order) evaluate first**, then `requires` clauses in source order; all are combined by logical AND and evaluated left-to-right. Only after every precondition succeeds are `old(...)` snapshot expressions evaluated left-to-right (in the source order of the `ensures`/`ensures_err` clauses in which they appear). On function exit, `ensures` / `ensures_err` clauses evaluate **at the exit label before `defer` blocks and data-stack restores** (§12.6 gives the exact order for normal return, `?`, and `bail ... to`). Contract expressions are pure, so this ordering is observable only by aborting on a failure.
7. Loop contracts: `invariant` is evaluated before each loop-condition check (entry and back-edge), in source order and combined by logical AND; `decreases` is evaluated on entry and after each iteration body (before back-edge `invariant`) to verify strict integer decrease $\ge 0$. A loop with any `invariant` clause must declare a `decreases` clause (E0803, §12.2).
8. Refinement checks: a value flowing into a refined destination (binding, argument, return, or struct field) is checked **at the destination boundary after the value is computed**, before the destination is observable to later code (§3.12, §12.5).

### 4.2 Mutability Rules [v-contracts]

| Binding | Reassignable? | Mutable `&T` allowed? | Read-only `&const T` allowed? | Initialization |
|---|---|---|---|---|
| `let x = ...` | No | **No** (compile error) | Yes | Must be initialized (or definite-assigned before read). |
| `var x = ...` | Yes (subject to size class) | Yes | Yes | Initializer optional if `var x: T;` and `T` has a default. |
| `const N = ...` | No (compile-time constant) | No | Static slice/ref only | Must be a compile-time constant expression. |

- **Contract & Purity Mutability**: Contract expressions (`requires`, `ensures`, `ensures_err`, `invariant`, `decreases`), refinement predicates, `pure fn`, and `spec fn` cannot mutate `&T` parameters, global `var`s, or captured outer variables. Inside `ensures` / `ensures_err`, a function's mutable `&T` parameters may be *read* (without mutating) both as `p` (exit value) and `old(p)` (entry value).

- **Assignment by size class**:
  - Fixed `var` locals/fields/elements and fixed-mode `enum`s: freely assignable with `=`.
  - Variable-class lvalues (`[]T`, `[..]T`, `enum..`, structs with variable fields): **frozen after construction** (`=` is a compile error; rebuild the container).
  - Resizable lvalues (`[+]T`, `[+-]T`, structs ending in one): reassignable **whole** (`xs = build_new();`), semantically clearing old contents before constructing new contents in place (rejected if RHS mentions `xs` or if live references point into `[+]xs`).
  - Bounded `[..N]T` / `[..]T`: assignable if new length $\le$ capacity (aborts otherwise).

### 4.3 Parameter Passing, Move & Copy Rules

- **Fixed-size arguments**: Passed by value (copied). Mutation requires explicit `&x` at the call site (`inc(&count)`). Method receivers (`x.push(v)`) automatically borrow `&self` (on `var` receivers) or `&const self`.
- **Non-fixed arguments (`[]T`, `[+]T`, `[+-]T`, `Pool[T]`, `enum..`, structs containing them)**:
  - **Never copied implicitly.** Passing a non-fixed lvalue `xs` to a by-value parameter `fn f(a: [+]i64)` is a **compile error**; the caller must either pass `&xs` / `xs[..]` (borrowed) or write **`copy(xs)`** explicitly to pay the $O(N)$ copy visibly.
  - Passing an rvalue (`f(make_arr())`, `f([1, 2, 3])`) constructs the value **directly in the callee's argument slot** on the assigned stack (zero copy).
- **Iteration (`for`)**: `for x in arr` binds `x: T` by copy when `T` is Fixed, and `x: &const T` by read-only reference when `T` is Variable or Resizable (preventing silent $O(N)$ copies). `for &x in arr` binds `x: &T` (writable reference) on mutable arrays. `for x, i in arr` binds index `i: i64`.
- **Return & Guaranteed NRVO (Named Return Value Optimization)**:
  - Returning a local variable of non-fixed size (`return buf;`) **moves** ownership cleanly at zero cost when all return paths return the same local (allocated directly at the caller's destination stack from birth). If multiple distinct locals are returned across branches, only non-NRVO branches perform a single copy into the caller's destination slot.
  - There is no general `move` operator on locals in v1 (deferred to v2); returning is the only move.

### 4.4 Shadowing

- Inner blocks may freely shadow names declared in outer blocks, parameters, or globals (`let x = ...;`).
- Sequential `let`/`var` declarations in the **same** block may also shadow earlier bindings (`let s = str::trim(raw); let s = str::to_i64(s)?;`). The old binding becomes unreachable, though its data-stack storage remains allocated until the enclosing block exits (and references rooted at the old binding retain their distinct internal identity).
- Duplicate field names, enum variant names, generic parameter names, or top-level module declarations are compile errors.

### 4.5 Integer Overflow, Divisions, and Conversions

- **No silent promotion**: `u8 + u8` performs 8-bit arithmetic. Mixing widths or signedness (e.g., `u32 + i32`, `i32 + i64`) is a **compile error** unless one operand is an untyped literal constant that fits the other's type; widening requires an explicit `as` cast (`(a as i64) + b`) so every operation's width is visible in source. *(Exception: unsigned/signed widening `u8 -> u16 -> u32 -> u64`, `i8 -> i16 -> i32 -> i64`, and `uN -> iM` where `M > N` may be explicitly requested or kept uniform; in Levy v1, **no implicit numeric widening between distinct primitive widths** keeps type inference and C arithmetic 100% predictable—literals adapt, typed variables use `as`.)*
- **Signed integer overflow (`i8..i64`, `isize`)**:
  - **Debug builds**: Checked on every `+`, `-`, `*`, unary `-`, and `MIN / -1`; overflow **aborts** with a runtime diagnostic (`signed integer overflow at file:line`).
  - **Release builds**: Defined **two's-complement wrap** modulo $2^w$ (lowered via unsigned arithmetic in C11 so there is **never C11 undefined behavior**).
  - **Explicit wrapping operators `+%`, `-%`, `*%`**: Wrap modulo $2^w$ in **all** builds (debug and release), ideal for hashes, CRCs, and PRNGs.
- **Unsigned integer arithmetic (`u8..u64`, `usize`)**: Wraps modulo $2^w$ in **all** builds.
- **Division `/` & Euclidean Modulo `%`**:
  - `/` truncates toward zero; division by zero aborts in all builds.
  - `%` is **Euclidean modulo**: result always lies in $[0, |b|)$ and is **never negative** (`-7 % 3 == 2`, `7 % -3 == 1`). Therefore `x % arr.len` is always a valid non-negative index when `arr.len > 0`! Truncating remainder (`rem`) and floor quotient (`div_euclid`) live in `std`.
- **Casts `as` and `as!`**:
  - `x as T`: Widening is lossless. Narrowing or signedness change is **range-checked in debug builds** (aborts if value is not representable in `T`) and truncates/wraps in release. Float-to-int truncates toward zero (`NaN` -> `0`, out-of-range aborts in debug).
  - `x as! T`: Unchecked two's-complement wrap/truncate in **all** builds.

### 4.6 Pattern Matching Exhaustiveness

- Every `match` expression must cover **100% of possible values** of the scrutinee type, checked at compile time:
  - `enum`: every variant covered (or `_`).
  - `bool`: both `true` and `false` covered (or `_`).
  - `T?`: both `Some(...)` (with exhaustive inner pattern) and `null` covered (or `_`).
  - `T ! E`: both `Ok(...)` and `Err(...)` covered (or `_`).
  - Integers / `[:]const u8` strings / floats: must end with an unguarded catch-all `_` (or cover the complete finite range for `u8`/`i8`, e.g., `0..=255`).
- Arms with `if cond` guards **do not** count toward exhaustiveness.
- Unreachable arms (subsumed by an earlier unguarded arm) are **compile errors**.

---

## 5. Memory Safety Rules

Levy guarantees **zero use-after-free, zero out-of-bounds reads/writes, zero type confusion, and zero null dereferences** without a garbage collector or lifetime syntax. Every rule below states explicitly whether enforcement is **`[Compile-Time]`** or **`[Run-Time]`**.

### 5.1 Data-Stack Invariant & Scope Reclamation

1. **Nested Stack Lifetimes `[Compile-Time]`**: Each function specialization and thread program uses $N$ static data stacks computed at compile time. Within one stack, values push in lexical scope order and pop en masse at block exit (`levy_stack_restore`). At most **one live resizable value** occupies a stack at any instant and remains at its top.
2. **Guard-Page Overflow Protection `[Run-Time]`**: Data stacks reserve virtual address space up front (default 64 MB–1 GB per stack, committed on demand) capped by an uncommitted **guard page**. Exhausting a stack triggers a hardware fault caught by the runtime handler and aborts safely—never silently corrupting adjacent memory.

### 5.2 Reference & Slice Rules (Compile-Time Root Analysis)

Every `&T`, `&const T`, `[:]T`, and `[:]const T` carries an inferred static **root set** (the owning local variables, globals, or caller parameter placeholders bounding the target's lifetime). Because the whole program is specialized in call-graph order, roots require zero user annotations.

| Rule | Exact User-Visible Constraint | Why It Guarantees Safety | Enforcement |
|---|---|---|---|
| **R1. Outlives Rule** | A reference/slice `r` may be bound to a variable or stored into a field/element/global owned by `L` **only if** `scope(root) >= scope(L)` for every root in `r`'s root set. Returning `r` requires all roots to belong to caller-provided arguments, globals, or static data. | Ensures `L` (and anything reading `L`) always dies before or at the same time as the stack/frame owning `r`'s target. | **`[Compile-Time]`** |
| **R2. Branch & Temporary Lifetime** | A reference/slice viewing a block-local variable cannot escape that block (`if c { var t = [1]; t[..] } else { a[..] }` is rejected). A view into an rvalue temporary (e.g., `make_arr()[..]`) lives only for the enclosing statement and cannot be stored in a variable outliving that statement. | Prevents references to popped inner-block stack frames or dead statement temporaries. | **`[Compile-Time]`** |
| **R3. `[+]T` Grow-Only Shrink Check** | Calling `.pop()`, `.pop_n()`, `.truncate()`, `.clear()`, or reassigning `xs = ...` on a grow-only `[+]T` (directly or through a `&[+]T` / global) is allowed **only if** no variable or stored container field/element that is **live after the shrink** holds a reference or slice rooted at `xs`. (Growing via `.push()`/`.append()` is always allowed while refs are live!) | Bump growth never moves existing elements, so `&T` and `[:]T` stay valid across `.push()`. Rewinding the stack top can drop elements, so forbidding shrink while any view is live prevents dangling pointers completely. | **`[Compile-Time]`** |
| **R4. `[+-]T` Grow-Shrink No-Store Rule** | References and slices into a grow-shrink `[+-]T` **may only be held in local variables or function parameters/returns**. Storing them into any struct, tuple, enum, array, pool, or global is forbidden. Shrinking `[+-]T` is forbidden while any live variable holds a reference/slice into it (unless the call is balanced: restores `.len` to its entry `let mark = a.len`). | Once `[+-]T` pops elements, its stack memory can be overwritten by later values/types. Keeping views out of heap-like containers lets exact local liveness analysis verify safety without tracking arbitrary stored graphs. | **`[Compile-Time]`** |
| **R5. Variable-Mode vs. Fixed-Mode Enum Interior Refs** | Taking `&payload` in `match` is permitted on `Enum..` (variable mode) and forbidden on `Enum` (fixed mode). Overwriting an `Enum..` value in place with a different variant is forbidden (except whole-resizable reassignment under R3). | Prevents reading payload fields of Variant A after overwriting the tag/bytes with Variant B (type confusion). | **`[Compile-Time]`** |
| **R6. Recursive Cycle Rules** | Functions in a recursive cycle (marked `recursive`) cannot keep any non-fixed local or live non-fixed temporary across a call back into the cycle. References rooted at a cycle function's own locals may be passed *down* as arguments, but **cannot be stored** into fields/arrays/globals or returned. | Prevents unbounded data-stack demand per recursion depth (bounding stack count $N$ statically) and prevents activation $k+1$ from storing pointers to activation $k$'s native stack frame. | **`[Compile-Time]`** |
| **R7. Bounded Array In-Place Mutation** | `[..N]T` and `[..]T` elements are fixed-size and capacity is fixed at construction; interior `&T` and `[:]T` survive `.pop()`/`.push()`. Reading uninitialized slots beyond `.len` is blocked by length checks; pushing beyond `.cap` aborts. | Slots within `[0, cap)` never change type or move; a retained `&T` into a popped-then-reused slot reads a valid `T` ("type-safe reuse"). | **Storage safety `[Compile-Time]`**; **bounds/capacity `[Run-Time]`** |

### 5.3 Generational Pool Safety Rules (`Pool[T]` and `T@`)

1. **Fixed-size elements only `[Compile-Time]`**: `Pool[T]` requires `T` to be Fixed so every slot maintains uniform size and alignment across reuse.
2. **Stale & wrong-pool handle checks `[Run-Time]`**: Every `pool[h]`, `pool.get(h)`, `pool.valid(h)`, `pool.free(h)`, and `pool.try_free(h)` validates at runtime:
   - `h.gen != 0 && (h.gen & 1) == 1` (not null and odd/alive),
   - `h.pool_id == pool.id` (belongs to this pool instance),
   - `h.index < pool.slots_len` (within bounds),
   - `pool.slots[h.index].gen == h.gen` (generation matches live slot).
   - `pool[h]` and `pool.free(h)` abort on failure; `pool.get(h)` returns `null`; `pool.valid(h)` and `pool.try_free(h)` return `false`.
3. **Interior `&T` references into `Pool[T]` `[Compile-Time]`**: Borrowing `&pool[h]` or `pool.get(h)` produces a `&T` rooted at `pool`. Under Rule R3, calling `pool.free(...)`, `pool.try_free(...)`, or `pool.clear()` while any `&T` rooted at `pool` is live is a **compile-time error**. Meanwhile, `T@` handles are unaffected and can stay live across any `free`/`clear`.

### 5.4 Comprehensive Enforcement Summary (Compile-Time vs. Run-Time) [v-contracts]

| Safety Check | When Checked | Behavior on Failure |
|---|---|---|
| Dangling `&T` / `[:]T` outliving owner or surviving shrink | **Compile-Time** | Compiler error showing root & destination/shrink |
| Storing `&T` / `[:]T` from `[+-]T` in structs/arrays/globals | **Compile-Time** | Compiler error |
| Implicit copy of non-fixed value without `copy()` | **Compile-Time** | Compiler error |
| Mutating through `let` or `&const T` | **Compile-Time** | Compiler error |
| Unnarrowed dereference of `T?` or `T ! E` | **Compile-Time** | Compiler error |
| Recursive call holding non-fixed local/temp or storing local ref | **Compile-Time** | Compiler error |
| Escaping closure / runtime function value | **Compile-Time** | Compiler error |
| Non-flat type sent to `spawn` or `Queue[T]` | **Compile-Time** | Compiler error |
| Uncaught `bail ... to target` path | **Compile-Time** | Compiler error |
| Definite out-of-bounds / constant `/ 0` proven by BCE | **Compile-Time** | Compiler error |
| Contract purity (`pure`/`spec`), `old`/`result`/`err` placement, decidable fragment, `decreases` required with `invariant`, `ensures_err` on error-exiting contracted fn | **Compile-Time** | Compiler error (checked in **all** contract modes, including `off`) |
| Function with `ensures` that can return `Err`/bail but lacks `ensures_err` | **Compile-Time** | Compiler error E0807 (§11.17) |
| Loop with `invariant` but no `decreases` | **Compile-Time** | Compiler error E0803 |
| Calling `spec fn` from runtime code or `forall`/`exists` outside contracts | **Compile-Time** | Compiler error |
| Contract checks (`requires`, `ensures`, `ensures_err`, `invariant`, `decreases`, `forall`/`exists`) & `{ x: T \| P }` refinements | **Run-Time** per `--contracts` mode (v1) / **Compile-Time SMT** (v2 `prove`) | Calls `levy_contract_fail(id)` with blame (`caller`/`callee`/`loop`/`refinement`); compiled out in `off`; mode recorded in binary (§12.4) |
| Statement `assert <expr>;` | **Run-Time in all modes** (v1); v2 `prove` also attempts static discharge | Safe runtime abort; **not** disabled by `--contracts=off` (§0.2 C14) |
| `spec fn` called from runtime code | **Compile-Time** (all modes) | Compiler error E0806; spec bodies erased from generated code |
| Stale, null, double-freed, or cross-pool `T@` access | **Run-Time** | `pool.get`/`valid`/`try_free` return `null`/`false`; `pool[h]`/`pool.free(h)` abort |
| Array/slice bounds `a[i]`, `a[lo..hi]` | **Run-Time** *(elided if BCE proves safe)* | Safe runtime abort |
| `[..N]T` / `[..]T` capacity overflow on `push`/`append` | **Run-Time** *(compile error for static literal overflow)* | Safe runtime abort |
| `.pop()` / `.pop_n()` / `.truncate()` below `0` | **Run-Time** *(elided where proven)* | Safe runtime abort |
| Force unwrap `opt!` (`null`) or `res!` (`Err`) | **Run-Time** | Safe runtime abort |
| Signed integer overflow & checked `as` narrowing | **Run-Time (Debug)** / **Wrap (Release)** | Abort in debug; two's-complement wrap in release |
| Integer division/modulo by `0` | **Run-Time** | Safe runtime abort |
| Data-stack / native call-stack exhaustion | **Run-Time** | Virtual guard page fault -> safe runtime abort |

### 5.5 Trade-Offs vs. Rust (Honesty Note)

Where Levy is deliberately more restrictive than Rust, and how to work around it:

1. **No general heap (`Box[T]`, `Rc[T]`, `Arc[T]`)**: You cannot allocate arbitrary long-lived single objects individually on a global heap and return them past the creating scope freely.
   - *Workaround*: Create a `Pool[T]` (or `[+]T` arena) in an outer driver function (e.g., `main` or `run_frame`), pass `&Pool[T]` down, and store `T@` handles anywhere.
2. **No non-fixed locals across recursion (`recursive fn`)**: Recursive functions cannot hold local `[+]T` builders across recursive calls.
   - *Workaround*: Pass `&[+]T` / `&[+-]T` scratch buffers or a context struct of references from a non-recursive wrapper function.
3. **One resizable tail per struct**: A struct cannot own two independent `[+]T` fields directly.
   - *Workaround*: Own the two arrays as separate locals in the owning scope and bundle `&[+]A`, `&[+]B` in a fixed context struct (or store `[]T` frozen fields when only constructed once).
4. **No escaping closures / trait objects**: You cannot store heterogeneous callbacks in `Vec[Box<dyn Fn>]`.
   - *Workaround*: Use `enum` sum types with exhaustive `match` dispatch.

---

## 6. Error Handling

Levy provides two complementary error mechanisms—local algebraic error unions (`T ! E`, `?`, `!`, `??`) and statically checked multi-frame exits (`bail ... to`)—plus optionals (`T?`).

### 6.1 Optional & Error-Union Operators (`!`, `?`, `??`)

#### 1. Type Constructors
- `T?`: Optional value (`Some(T)` or `null`).
- `T ! E`: Error union (`Ok(T)` or `Err(E)`). In a function returning `T ! E`, `return val;` wraps `val: T` into `Ok(val)` automatically when `T` and `E` are distinct types (if `T == E`, `Ok(val)` is required). `Err(e)` always constructs the error case.

#### 2. Postfix Propagation (`expr?`)
- On `expr: T ! E`:
  - Evaluates `expr`. If `Ok(v)`, evaluates to `v: T`.
  - If `Err(e)`, executes active `defer` blocks in LIFO order, restores local data stacks, and immediately returns `Err(e)` from the innermost enclosing function (or closure). The enclosing function's return type **must** be `U ! E` (exact error type match; no hidden implicit `From` conversions in v1).
- On `expr: T?`:
  - Evaluates `expr`. If `Some(v)`, evaluates to `v: T`.
  - If `null`, runs local `defer`s/stack cleanup and immediately returns `null` from the enclosing function/closure (which must return `U?`).

#### 3. Postfix Force-Unwrap (`expr!`)
- On `expr: T ! E`: Returns `v: T` if `Ok(v)`; **aborts at runtime** (or exits contained worker) printing the file, line, and formatted error if `Err(e)`.
- On `expr: T?`: Returns `v: T` if `Some(v)`; **aborts at runtime** if `null`.

#### 4. Infix Coalescing (`lhs ?? rhs`)
- Short-circuiting, right-associative (`a ?? b ?? c` = `a ?? (b ?? c)`).
- On `lhs: T?`: Evaluates `lhs`. If present, returns unwrapped `T` **without evaluating `rhs`**. If `null`, evaluates `rhs`. `rhs` must either have type `T` (or `T?` only if chaining on the right) or be a diverging `JumpExpr` (`return`, `bail ... to`, `break`, `continue`) or `abort(...)`.
- On `lhs: T ! E`: Evaluates `lhs`. If `Ok(v)`, returns `v: T` without evaluating `rhs`. If `Err(_)`, evaluates `rhs` (type `T` or diverging jump). To inspect `e`, use `match`.

### 6.2 Multi-Frame Error Return (`bail expr to target`) [v-contracts]

```levy
fn parse_file(src: [:]const u8) -> Ast ! ParseErr {
    var cursor = Cursor { src: src, pos: 0 };
    return Ok(parse_expr(&cursor)); // notice parse_expr returns Ast cleanly!
}

fn parse_expr(c: &Cursor) -> Ast {
    // ... 6 recursive calls deep ...
    if !c.has_more() {
        bail Err(ParseErr.UnexpectedEof(c.pos)) to parse_file;
    }
    // ...
}
```

#### Exact Semantics
1. **Static Call-Graph Verification `[Compile-Time]`**: Every `bail expr to target` resolves `target` statically in the enclosing module/import scope. The compiler verifies across the whole-program call graph that **every static call path reaching that `bail` statement passes through an active call to `target`**.
   - Calling `parse_expr` from `main` without `parse_file` on the call stack is a **compile error**.
   - Crossing a `spawn` boundary starts a new thread call graph; a worker cannot `bail` to a function in its spawning parent thread.
   - `expr` must match `target`'s exact return type.
2. **Dynamic Target Selection**: At runtime, `bail expr to target` unwinds up to the **innermost active frame** of `target` on the dynamic call stack (handling recursive `target` calls cleanly: the closest `target` catches it).
3. **Contract Requirement on Bailable Functions (`ensures_err`)**: Any function `f` that declares an `ensures` postcondition and can exit via `Err(...)`, `?`, or `bail ... to` (either directly or via a callee that `bail`s past `f`) **must** declare at least one `ensures_err` clause (e.g., `ensures_err _ => ...`) so callers have explicit error-exit guarantees; omitting `ensures_err` is a compile error (§11.17).
4. **Intermediate Frame Exit & Scope Cleanup Order (`ensures_err` → `defer` → Stack Restore)**:
   - On normal return, `?` propagation, and `bail ... to` unwinding, postcondition checks always execute **first at the exit label** while `result`, mutable `&T` parameters, and local data stacks remain alive:
     1. **Bailing frame**: Write `expr` to `ctx->err_slot` and set `ctx->err_target = TARGET_ID`; evaluate matching `ensures_err` clauses (if any); run active `defer`s (LIFO); restore data-stack watermarks (`levy_stack_restore`).
     2. **Each intermediate frame strictly between bailing frame and `target`** (seeing `ctx->err_target != 0`): Skip normal `ensures`; evaluate matching `ensures_err` clauses (`LEVY_CHECK` in `full` mode); run active `defer`s (LIFO); restore data-stack watermarks; propagate return.
     3. **Catching `target` frame** (seeing `ctx->err_target == TARGET_ID`): Clear `ctx->err_target = 0` and read caught value; evaluate `target`'s `ensures` (if `Ok`/normal) or matching `ensures_err` (if `Err`); run `target`'s active `defer`s (LIFO); restore `target`'s data-stack watermarks; return caught value.
5. **Restrictions on `defer` during `bail`**:
   - A `defer` body **cannot** contain `return`, `break`, `continue`, or `bail`, and **cannot** call any function that may `bail` past that `defer` (checked statically at compile time). This guarantees an in-flight `bail` is never overwritten or aborted by a cleanup handler.
   - `bail` inside a closure `|x| { bail Err(e) to outer; }` is fully supported and unwinds cleanly through the HOF frames to `outer`.

---

## 7. Concurrency Model

Levy uses **shared-nothing isolated worker threads** communicating exclusively through **typed message queues (`Queue[T]`)**. There are no mutexes, condition variables, atomics, or shared mutable memory in user code—eliminating data races by construction.

### 7.1 Thread Programs & Isolation

- A worker entry function is marked `thread fn worker(args...)` (must return `()`, no generic params, no `bail` escaping the worker).
- Conceptually, each `thread fn` compiles as an **independent program** with its own statically computed stack count $N'$ and its own private copy of all mutable/immutable runtime globals it touches.
- **Spawning**:
  - `spawn worker(a, b) -> Thread`: Allocates a fresh `levy_ctx` ($N'$ data stacks), deep-copies flat arguments and used non-const globals, launches a detached OS thread, and returns a monotonic `Thread` handle (`i64` ID). An uncaught runtime abort inside the worker terminates the entire process.
  - `spawn_contained worker(a, b) -> Thread`: Same, except runtime aborts (bounds errors, `opt!`, `pool[h]`, `assert`, `abort`) terminate **only that worker**, run its `levy_ctx_destroy`, and capture its diagnostic message for `t.wait_msg(&buf)`. (Guard-page faults, `exit()`, and OOM still terminate the process.)
- **Waiting**:
  - `t.wait() -> bool`: Blocks until worker `t` completes and its data stacks are released. Returns `true` on clean exit, `false` if a contained worker aborted. Waiting on self or an invalid ID aborts.
  - `t.wait_msg(out: &[+]u8) -> bool`: Same, appending the abort message to `out` on the first call that observes a contained abort.
- **Globals in threads**:
  - Mutable globals (`var`) accessed by a `thread fn` must be **Flat**. They are copied into the worker's `levy_ctx` at `spawn`; mutating a global inside a worker never affects the parent or sibling workers.
  - Immutable `const` globals (including string literal slices) live in read-only static storage and are shared safely across all threads without copying.
  - Unreferenced non-flat globals (like a `main`-only `Pool[Node]`) do not restrict unrelated `thread fn`s.

### 7.2 What May Cross Thread Boundaries (`Flat` / `Send`) [v-contracts]

Arguments passed to `spawn` / `spawn_contained`, globals copied into workers, and messages sent through `Queue[T]` **must satisfy the `Flat` constraint** (`[Compile-Time]`):

| Allowed (`Flat`) | Disallowed (Compile Error across threads) |
|---|---|
| All numeric primitives (`i8..i64`, `u8..u64`, `isize`, `usize`, `f32`, `f64`), `bool` | References `&T`, `&const T` |
| Fixed arrays `[T; N]`, frozen arrays `[]T`, bounded arrays `[..N]T`/`[..]T`, growables `[+]T`/`[+-]T` **of Flat `T`** | Slices `[:]T`, `[:]const T` (borrowed pointers into another thread's stack!) |
| Structs, tuples, fixed/variable `enum`s, `T?`, `T ! E`, refinements `{ x: T \| P }` composed purely of Flat fields | `Pool[T]` (owns non-transferable stack identity) |
| `T@` handles (flat 16-byte IDs; safe opaque tokens, though only valid on the originating `Pool`'s thread) | `c_ptr` (raw foreign pointer; unsafe to assume thread-safety across OS threads) |
| `Queue[U]` where `U` does not transitively contain `Queue[U]` (allows sending reply `Queue` handles!) | Cyclic `Queue[T]` (e.g., `Queue[Queue[T]]` or `struct M { q: Queue[M] }`) |

When a non-fixed Flat value (such as `struct Frame { y: i32, pixels: []u8 }`) is sent via `q.put(copy(frame))` or `q.put(build_frame())`, it serializes into a contiguous ring-buffer entry inside `Queue[T]` and unpacks directly onto the receiver thread's data stack—zero shared pointers. Each spawned `thread fn` worker also maintains its own thread-local contract violation handler slot (`levy_set_violation_handler`, §12.6).

### 7.3 Typed Message Queues (`Queue[T]`)

- **Creation**: `Queue.[T].new()` (unbounded) or `Queue.[T].bounded(cap: i64)` (aborts if `cap <= 0`).
- **Ownership**: Internally backed by a mutex/spinlock-guarded runtime ring buffer with an **atomic reference count** (freed automatically when the last handle drops or thread exits; guaranteed leak-free by the static non-cyclicity check above).
- **Operations**:
  - `q.put(val: T) -> bool`: Never blocks. Copies `val` into `q` (explicit `copy()` required if `val` is a non-fixed lvalue). Returns `false` immediately if bounded queue is full.
  - `q.get() -> T`: Blocks until an element arrives, then pops and returns it (constructing non-fixed `T` directly into caller destination).
  - `q.poll() -> T?`: Non-blocking; returns `null` immediately if empty.
  - `q.get_timeout(ms: i64) -> T?`: Blocks up to `ms` milliseconds; returns `null` on timeout.
  - `q.limit(n: i64)`: Updates capacity bound (aborts if `n <= 0`; retains existing queued items if `n < len`, blocking further `put`s until `len < n`).

---

## 8. Minimal Standard-Library Surface (v1 Core)

### 8.1 Built-in Core Intrinsics (Always in Scope) [v-contracts]

```levy
pure fn str(args...) -> [+]u8                 // Renders any combination of primitives, strings, structs, enums, tuples, arrays into a fresh [+]u8 builder.
fn format(out: &[+]u8, args...)               // Appends rendered text representation of args directly into out.
assert <cond: bool>;                          // Statement-level runtime assertion (aborts with file:line if false; checked in v2 prove).
fn abort(msg: [:]const u8) -> never           // Terminates program (or contained worker) with msg.
fn exit(code: i32) -> never                   // Exits the whole OS process immediately with exit status code.
pure fn copy[T](val: &const T) -> T           // Performs an explicit deep value copy of any non-fixed value at destination.
pure fn default.[T]() -> T                    // Returns the type default (0, false, null, empty array, variant 0) for fixed/constructible T.
pure fn sizeof(T) -> usize                    // Compile-time constant byte size of fixed type T.
```
*(Read-only query functions in `std::str` and `std::arr`—such as `str::len`, `str::eq`, `str::find`, `arr::find`, and `.len`—are marked `pure` so they may be called inside contract expressions.)*

### 8.2 Strings (`std::str`) & UTF-8 Byte Slices

```levy
pub fn len(s: [:]const u8) -> i64                         // Returns byte length of slice s.
pub fn eq(a: [:]const u8, b: [:]const u8) -> bool         // Returns true if byte slices a and b have equal bytes.
pub fn trim(s: [:]const u8) -> [:]const u8                // Returns subslice with leading/trailing ASCII whitespace removed.
pub fn starts_with(s: [:]const u8, p: [:]const u8) -> bool// True if s begins with prefix p.
pub fn ends_with(s: [:]const u8, suf: [:]const u8) -> bool// True if s ends with suffix suf.
pub fn find(s: [:]const u8, pat: [:]const u8) -> i64?     // Returns byte index of first match of pat in s, or null.
pub fn contains(s: [:]const u8, pat: [:]const u8) -> bool // True if pat occurs inside s.
pub fn split(s: [:]const u8, sep: u8) -> [+][:]const u8   // Returns grow-only array of zero-copy subslices split at sep.
pub fn words(s: [:]const u8) -> [+][:]const u8            // Splits s on ASCII whitespace runs, omitting empty slices.
pub fn is_valid_utf8(s: [:]const u8) -> bool              // Validates that s is well-formed UTF-8.
pub enum ParseErr { Empty, InvalidDigit, Overflow }       // Error enum returned by string numeric parsers.
pub fn parse_i64(s: [:]const u8) -> i64 ! ParseErr        // Parses signed decimal integer from s.
pub fn parse_f64(s: [:]const u8) -> f64 ! ParseErr        // Parses IEEE-754 decimal float from s.
```

### 8.3 Arrays, Slices & Pools (Methods & `std::arr`)

```levy
// Built-in Array/Slice Methods (available directly on appropriate array/slice kinds):
fn push(&self, val: T) -> &T          // Appends val in place on [+], [+-], [..N], [..] and returns reference to slot.
fn append(&self, src: [:]const T)     // Appends copied elements from src onto [+], [+-], [..N], [..].
fn pop(&self) -> T                    // Removes and returns last element (aborts if empty; shrink-checked on [+]).
fn pop_n(&self, n: i64)               // Drops last n elements (aborts if n < 0 or n > len).
fn truncate(&self, n: i64)            // Shrinks length to n (aborts if n < 0 or n > len).
fn clear(&self)                       // Sets length to 0 (shrink-checked on [+]).
fn index_of(&const self, r: &const T) -> i64 // Returns O(1) element index for pointer r statically rooted at self.

// Built-in Pool[T] Methods:
fn Pool.[T].new() -> Pool[T]          // Constructs an empty generational pool on its assigned data stack.
fn alloc(&self, val: T) -> T@         // Inserts val into a free or fresh slot and returns its generational handle.
fn get(&self, h: T@) -> &T?           // Returns mutable reference if h is live in self, or null if stale/wrong-pool.
fn get_const(&const self, h: T@) -> &const T? // Read-only checked handle lookup.
fn valid(&const self, h: T@) -> bool  // True iff h currently refers to a live slot in self.
fn free(&self, h: T@)                 // Marks h's slot free and advances generation; aborts if h is stale/wrong-pool.
fn try_free(&self, h: T@) -> bool     // Non-aborting free; returns false if h is already stale or wrong-pool.
fn clear(&self)                       // Invalidates all live handles by bumping generations (requires no live &T into pool).

// std::arr Generic Helpers:
pub fn swap[T](a: &T, b: &T)                                 // Exchanges the values pointed to by a and b.
pub fn find[T, F: fn(&const T) -> bool](xs: [:]const T, pred: F) -> i64? // First index matching pred, or null.
pub fn filter[T, F: fn(&const T) -> bool](xs: [:]const T, pred: F) -> [+]T // Builds new [+]T of copies matching pred.
pub fn map[T, U, F: fn(&const T) -> U](xs: [:]const T, f: F) -> [+]U // Maps each element via f into fresh [+]U.
pub fn fold[T, A, F: fn(A, &const T) -> A](xs: [:]const T, init: A, f: F) -> A // Left fold over xs.
pub fn sort[T, F: fn(&const T, &const T) -> bool](xs: [:]T, less: F) // In-place quicksort/heapsort using comparator less.
```

### 8.4 Standard I/O (`std::io`)

```levy
pub enum IoErr { NotFound, PermissionDenied, IoFailure, InvalidUtf8 }
pub fn print(s: [:]const u8)                                  // Writes raw bytes s to stdout (atomic per call).
pub fn println(s: [:]const u8)                                // Writes s + '\n' to stdout in a single OS write.
pub fn eprintln(s: [:]const u8)                               // Writes s + '\n' to stderr atomically.
pub fn read_file(path: [:]const u8) -> [+]u8 ! IoErr          // Reads entire file into a fresh [+]u8 buffer.
pub fn write_file(path: [:]const u8, data: [:]const u8) -> () ! IoErr // Creates/overwrites file with data.
pub fn append_file(path: [:]const u8, data: [:]const u8) -> () ! IoErr// Appends data to existing or new file.
pub fn read_line() -> [+]u8 ! IoErr                           // Reads next line from stdin (excluding trailing '\n').
```

### 8.5 Threads & Queues (`std::thread` + `Queue[T]`)

```levy
pub fn hardware_threads() -> i64       // Logical CPU count bounded by available data-stack virtual address space.
pub fn sleep_ms(ms: i64)               // Suspends the calling thread for at least ms milliseconds.

// Built-in Thread Methods:
fn wait(self) -> bool                  // Joins worker and frees its context; false if contained worker aborted.
fn wait_msg(self, out: &[+]u8) -> bool // Joins worker and appends contained abort diagnostic to out on first take.

// Built-in Queue[T] Methods (T must be Flat and non-cyclic):
fn Queue.[T].new() -> Queue[T]         // Creates an unbounded thread-safe typed FIFO queue.
fn Queue.[T].bounded(cap: i64) -> Queue[T] // Creates a bounded queue of capacity cap (aborts if cap <= 0).
fn put(&const self, item: T) -> bool   // Non-blocking enqueue; copies item and returns false if full.
fn get(&const self) -> T                // Blocks until an item is available, then pops and returns it.
fn poll(&const self) -> T?             // Non-blocking dequeue; returns null immediately if queue is empty.
fn get_timeout(&const self, ms: i64) -> T? // Blocks up to ms milliseconds; returns null on timeout.
fn limit(&const self, cap: i64)        // Updates max capacity (aborts if cap <= 0).
fn len(&const self) -> i64             // Snapshot count of items currently queued.
```

---

## 9. C11 Compilation Mapping

Generated C11 targets [`levy_rt.h`](levy_rt.h) with zero undefined behavior (no strict-aliasing violations, no signed overflow UB, no unaligned pointer dereference UB).

*(Note on `levy_rt.h` deltas: The spec assumes `levy_ctx` adds `int err_target; void *err_slot;` for discriminant unwinding instead of `setjmp`/`longjmp`, and wraps `levy_queue` with an atomic refcount `_Atomic size_t rc` for `Queue[T]`.)*

### 9.1 Primitives, Signed Overflow, & Euclidean `%` [v-contracts]

**Levy:**
```levy
let sum = a + b;      // a, b: i32
let idx = k % n;      // k, n: i64
```
**Lowered C11:**
```c
/* Safe two's-complement addition in uint32_t avoids C11 signed overflow UB */
uint32_t ua = (uint32_t)a, ub = (uint32_t)b;
uint32_t usum = ua + ub;
LEVY_DBG_CHECK(!(((~(ua ^ ub)) & (ua ^ usum)) >> 31)); /* debug-only overflow check */
int32_t sum;
memcpy(&sum, &usum, sizeof(sum)); /* bit-preserving, zero UB */

/* Euclidean modulo avoiding INT64_MIN % -1 UB */
if (n == 0) levy_runtime_abort((levy_slice){"division by zero", 16}, __FILE__, __LINE__);
int64_t idx;
if (k == INT64_MIN && n == -1) {
    idx = 0;
} else {
    int64_t rem = k % n;
    uint64_t abs_n = (n < 0) ? (0ULL - (uint64_t)n) : (uint64_t)n;
    idx = (rem < 0) ? (int64_t)((uint64_t)rem + abs_n) : rem;
}
```

### 9.2 Packed Struct vs. `extern struct`

**Levy:**
```levy
struct PackedHdr { tag: u8, len: u32 }
extern struct CPoint { tag: u8, x: i32 }
```
**Lowered C11:**
```c
/* Default packed struct: raw byte array + memcpy loads/stores (portable C11, no __attribute__((packed))) */
typedef struct { unsigned char _b[5]; } levy_PackedHdr;
static inline uint32_t levy_PackedHdr_get_len(const levy_PackedHdr *p) {
    return levy_load32(p->_b + 1);
}
static inline void levy_PackedHdr_set_len(levy_PackedHdr *p, uint32_t v) {
    levy_store32(p->_b + 1, v);
}

/* extern struct: standard C-ABI alignment */
typedef struct { uint8_t tag; int32_t x; } CPoint;
```

### 9.3 Data-Stack Allocation & Scope Rewind (`[+]T`)

**Levy:**
```levy
fn main() {
    var buf: [+]i32 = [];
    buf.push(42);
}
```
**Lowered C11 (Compiler assigns stack index `0`):**
```c
{
    unsigned char *saved_top_0 = ctx->stacks[0].top;
    struct { unsigned char *base; int64_t len; } buf = { ctx->stacks[0].top, 0 };
    int32_t *slot = (int32_t *)levy_stack_alloc(ctx, 0, sizeof(int32_t));
    int32_t tmp = 42;
    memcpy(slot, &tmp, sizeof(int32_t));
    buf.len += 1;
    levy_stack_restore(ctx, 0, saved_top_0); /* O(1) scope free */
}
```

### 9.4 Guaranteed In-Place Return (NRVO)

**Levy:**
```levy
fn make_seq(n: i64) -> [+]i64 {
    var out: [+]i64 = [];
    for i in 0..n { out.push(i); }
    return out;
}
```
**Lowered C11 (Destination stack index `dst_stack` passed or monomorphized):**
```c
typedef struct { unsigned char *base; int64_t len; } levy_arr_i64;

static levy_arr_i64 levy_make_seq(levy_ctx *ctx, size_t dst_stack, int64_t n) {
    levy_arr_i64 out = { ctx->stacks[dst_stack].top, 0 };
    for (int64_t i = 0; i < n; i++) {
        void *p = levy_stack_alloc(ctx, dst_stack, sizeof(int64_t));
        memcpy(p, &i, sizeof(int64_t));
        out.len += 1;
    }
    return out; /* elements already live at caller's destination stack top */
}
```

### 9.5 Generational `Pool[T]` & `T@` Lookup

**Levy:**
```levy
let e = pool.get(h);
pool[h].hp -= 10;
```
**Lowered C11:**
```c
typedef struct { uint64_t pool_id; uint32_t index; uint32_t gen; } levy_Handle;
typedef struct { uint32_t gen; union { levy_Enemy val; uint32_t next_free; } u; } levy_Slot_Enemy;
typedef struct {
    unsigned char *base;
    int64_t len;
    uint32_t free_head; /* UINT32_MAX = empty */
    uint64_t pool_id;
    size_t stack_idx;
} levy_Pool_Enemy;

static inline levy_Enemy *levy_pool_get_Enemy(levy_Pool_Enemy *p, levy_Handle h) {
    if (h.gen == 0 || (h.gen & 1u) == 0 || h.pool_id != p->pool_id || (int64_t)h.index >= p->len) {
        return NULL;
    }
    levy_Slot_Enemy *s = (levy_Slot_Enemy *)(p->base + (size_t)h.index * sizeof(levy_Slot_Enemy));
    return (s->gen == h.gen) ? &s->u.val : NULL;
}

static inline levy_Enemy *levy_pool_idx_Enemy(levy_Pool_Enemy *p, levy_Handle h, const char *f, int l) {
    levy_Enemy *r = levy_pool_get_Enemy(p, h);
    if (!r) levy_runtime_abort((levy_slice){"stale or mismatched pool handle", 31}, f, l);
    return r;
}
```

### 9.6 Sum Types (`enum`) & `match`

**Levy:**
```levy
enum Val { Int(i64), Flag(bool) }

fn main() {
    let v = Val.Int(5);
    let r = match v { Val.Int(n) => n, Val.Flag(b) => if b { 1 } else { 0 } };
}
```
**Lowered C11 (Fixed Mode):**
```c
typedef struct { uint8_t tag; unsigned char payload[8]; } levy_Val;
int64_t res;
switch (v.tag) {
    case 0: {
        int64_t n = (int64_t)levy_load64(v.payload);
        res = n;
        break;
    }
    case 1: {
        bool b = v.payload[0] != 0;
        res = b ? 1 : 0;
        break;
    }
}
```

### 9.7 Optionals (`T?`) & Error Unions (`T ! E`) with `?`

**Lowered C11:**
```c
typedef struct { bool is_ok; union { int64_t ok; levy_ParseErr err; } u; } levy_res_i64_ParseErr;

/* Evaluating: let x = parse_i64(s)?; inside a function returning i64 ! ParseErr */
levy_res_i64_ParseErr tmp = levy_parse_i64(ctx, s);
if (!tmp.is_ok) {
    /* run local defers and levy_stack_restore before returning */
    levy_stack_restore(ctx, 0, saved_top_0);
    return (levy_res_i64_ParseErr){ .is_ok = false, .u.err = tmp.u.err };
}
int64_t x = tmp.u.ok;
```

### 9.8 Multi-Frame `bail ... to` + Intermediate `defer` Cleanup

**Levy:**
```levy
fn outer() -> i64 { return inner(); }
fn mid() -> i64 { defer cleanup(); return leaf(); }
fn leaf() -> i64 { bail -1 to outer; }
```
**Lowered C11 (Discriminant unwinding—no `setjmp`/`longjmp`):**
```c
/* Target IDs assigned statically: outer = 1 */
static int64_t levy_leaf(levy_ctx *ctx) {
    int64_t bailed = -1;
    memcpy(ctx->err_slot, &bailed, sizeof(int64_t));
    ctx->err_target = 1;
    return 0;
}

static int64_t levy_mid(levy_ctx *ctx) {
    unsigned char *saved_top_0 = ctx->stacks[0].top;
    int64_t r = levy_leaf(ctx);
    if (ctx->err_target != 0) {
        levy_cleanup(ctx);                   /* intermediate defer runs! */
        levy_stack_restore(ctx, 0, saved_top_0);
        return 0;                            /* propagate cleanly */
    }
    levy_cleanup(ctx);
    levy_stack_restore(ctx, 0, saved_top_0);
    return r;
}

static int64_t levy_outer(levy_ctx *ctx) {
    int64_t caught = 0;
    void *prev_slot = ctx->err_slot;
    ctx->err_slot = &caught;
    int64_t r = levy_mid(ctx);
    ctx->err_slot = prev_slot;
    if (ctx->err_target == 1) {
        ctx->err_target = 0;
        return caught;
    }
    return r;
}
```

### 9.9 Compile-Time Closures

**Levy:** `let evens = nums.filter(|x| *x % 2 == 0);`
**Lowered C11 (Monomorphized + Inlined):**
```c
levy_arr_i64 evens = { ctx->stacks[dst_stack].top, 0 };
for (int64_t i = 0; i < nums.len; i++) {
    int64_t v = ((const int64_t *)nums.data)[i];
    if ((v & 1) == 0) {
        void *p = levy_stack_alloc(ctx, dst_stack, sizeof(int64_t));
        memcpy(p, &v, sizeof(int64_t));
        evens.len += 1;
    }
}
```

### 9.10 Threads (`thread fn`) & `Queue[T]`

**Lowered C11:**
```c
typedef struct { levy_queue_rc *jobs; levy_queue_rc *out; } levy_worker_args;

static void levy_worker_trampoline(levy_ctx *ctx) {
    levy_worker_args args;
    memcpy(&args, ctx->globals, sizeof(args));
    levy_worker(ctx, args.jobs, args.out);
    levy_q_release(args.jobs);
    levy_q_release(args.out);
}
```

### 9.11 FFI (`extern fn` & `export fn`)

**Levy:**
```levy
extern fn hypot(x: f64, y: f64) -> f64;
export "levy_sum" fn sum(xs: [:]const i32) -> i64 {
    var total: i64 = 0;
    for x in xs { total += x; }
    return total;
}
```
**Lowered C11:**
```c
extern double hypot(double, double);

/* Exported C wrapper declared in --header out.h */
int64_t levy_sum(const int32_t *data, int64_t len) {
    levy_slice s = { (void *)data, len };
    return levy_impl_sum(&levy_global_ctx, s);
}
```

### 9.12 Contract, Refinement, & Exit-Order Lowering (`levy_contract.h`) [v-contracts]

The following complete example demonstrates lowering `requires`, parameter refinement `{ f: i32 | f > 0 }`, `old(...)`, loop `invariant` + `decreases`, `ensures`, `ensures_err`, `defer`, and data-stack restoration in the exact required exit order:

**Levy:**
```levy
enum AppendErr { Overflow }

fn push_scaled(dst: &[+]i32, factor: { f: i32 | f > 0 }, count: i64) -> i64 ! AppendErr
    requires count >= 0
    ensures result == dst.len
    ensures dst.len == old(dst.len) + count
    ensures_err AppendErr.Overflow => dst.len == old(dst.len)
{
    var scratch: [+]i32 = [];
    defer io::println("leaving push_scaled");
    var i: i64 = 0;
    while i < count
        invariant 0 <= i && i <= count
        invariant scratch.len == i
        decreases count - i
    {
        let v: i64 = i * (factor as i64);
        if v > 2_000_000_000 {
            return Err(AppendErr.Overflow);
        }
        scratch.push(v as i32);
        i += 1;
    }
    dst.append(scratch[..]);
    return Ok(dst.len);
}
```

**Lowered C11 (`--contracts=full`, linking `levy_rt.h` + `levy_contract.h`):**
```c
#define LEVY_CONTRACT_MODE LEVY_CONTRACT_MODE_FULL
#include "levy_rt.h"
#include "levy_contract.h"

const uint32_t levy_contract_mode = LEVY_CONTRACT_MODE_FULL;
const char levy_contract_mode_tag[] = "levy:contracts=full";

const LevyContract levy_contracts[] = {
    { "push_scaled", "factor > 0",                          "app.levy", 3, LEVY_CONTRACT_REFINEMENT  }, /* 0 */
    { "push_scaled", "count >= 0",                          "app.levy", 4, LEVY_CONTRACT_REQUIRES    }, /* 1 */
    { "push_scaled", "0 <= i && i <= count",                "app.levy", 13, LEVY_CONTRACT_INVARIANT  }, /* 2 */
    { "push_scaled", "scratch.len == i",                    "app.levy", 14, LEVY_CONTRACT_INVARIANT  }, /* 3 */
    { "push_scaled", "count - i >= 0",                      "app.levy", 15, LEVY_CONTRACT_DECREASES  }, /* 4 */
    { "push_scaled", "count - i < old_measure",             "app.levy", 15, LEVY_CONTRACT_DECREASES  }, /* 5 */
    { "push_scaled", "result == dst.len",                   "app.levy", 5, LEVY_CONTRACT_ENSURES     }, /* 6 */
    { "push_scaled", "dst.len == old(dst.len) + count",     "app.levy", 6, LEVY_CONTRACT_ENSURES     }, /* 7 */
    { "push_scaled", "dst.len == old(dst.len)",             "app.levy", 7, LEVY_CONTRACT_ENSURES_ERR }, /* 8 */
};
const size_t levy_contracts_len = sizeof(levy_contracts) / sizeof(levy_contracts[0]);

static levy_res_i64_AppendErr levy_push_scaled(
    levy_ctx *ctx, levy_arr_i32 *dst, size_t dst_stack, int32_t factor, int64_t count
) {
    /* 1. Parameter refinement + preconditions checked first */
    LEVY_CHECK(0, factor > 0);
    LEVY_CHECK(1, count >= 0);

    /* 2. Snapshot old(...) only for referenced expressions after preconditions pass */
    int64_t __old_dst_len = levy_snap_len(dst->len);

    /* 3. Save local data-stack watermark (stack 1 for local `scratch`) */
    unsigned char *saved_top_1 = ctx->stacks[1].top;
    levy_arr_i32 scratch = { ctx->stacks[1].top, 0 };
    levy_res_i64_AppendErr __ret;
    bool __has_defer = true;

    int64_t i = 0;
    for (;;) {
        LEVY_CHECK(2, 0 <= i && i <= count);
        LEVY_CHECK(3, scratch.len == i);
        if (!(i < count)) break;

        int64_t __dec_prev = count - i;
        LEVY_CHECK(4, __dec_prev >= 0);

        int64_t v = i * (int64_t)factor;
        if (v > 2000000000LL) {
            __ret = (levy_res_i64_AppendErr){ .is_ok = false, .u.err = LEVY_APPENDERR_OVERFLOW };
            goto __levy_exit_err;
        }
        int32_t *slot = (int32_t *)levy_stack_alloc(ctx, 1, sizeof(int32_t));
        int32_t iv = (int32_t)v;
        memcpy(slot, &iv, sizeof(iv));
        scratch.len += 1;
        i += 1;

        int64_t __dec_next = count - i;
        LEVY_CHECK(5, __dec_next >= 0 && __dec_next < __dec_prev);
    }

    levy_arr_append_i32(ctx, dst, dst_stack, (levy_slice){ scratch.base, scratch.len });
    __ret = (levy_res_i64_AppendErr){ .is_ok = true, .u.ok = dst->len };

__levy_exit_ok:
    /* 4a. Normal exit: postconditions run BEFORE defers and stack restores */
    {
        int64_t result = __ret.u.ok;
        LEVY_CHECK(6, result == dst->len);
        LEVY_CHECK(7, dst->len == __old_dst_len + count);
    }
    goto __levy_cleanup;

__levy_exit_err:
    /* 4b. Error exit: error postconditions run BEFORE defers and stack restores */
    if (__ret.u.err == LEVY_APPENDERR_OVERFLOW) {
        LEVY_CHECK(8, dst->len == __old_dst_len);
    }

__levy_cleanup:
    /* 5. Active defer blocks run LIFO, THEN data-stack marks are restored */
    if (__has_defer) {
        levy_io_println((levy_slice){ "leaving push_scaled", 19 });
    }
    levy_stack_restore(ctx, 1, saved_top_1);
    return __ret;
}
```

---

## 10. Worked Examples

### 10.1 Example 1: Hello World & Formatting

```levy
import std::io;

fn main() {
    let lang = "Levy";
    let version = 1;
    io::println(str("hello, ", lang, " v", version, "!"));
}
```
**Expected Output:**
```
hello, Levy v1!
```

### 10.2 Example 2: In-Place String Builder & Zero-Copy Slicing

```levy
import std::io;
import std::str;

fn main() {
    var log: [+]u8 = [];
    log.append("  alice=100; bob=250; carol=75  ");

    let cleaned = str::trim(log);
    let parts = str::split(cleaned, ';');

    var total: i64 = 0;
    for part in parts {
        let entry = str::trim(part);
        if let Some(eq) = str::find(entry, "=") {
            let name = entry[..eq];
            let score = str::parse_i64(entry[eq + 1..]) ?? 0;
            total += score;
            io::println(str(name, " -> ", score));
        }
    }
    io::println(str("total = ", total));
}
```
**Expected Output:**
```
alice -> 100
bob -> 250
carol -> 75
total = 425
```

### 10.3 Example 3: Generational `Pool[T]` Cyclic Graph & Stale Handle Safety

```levy
import std::io;

struct Entity {
    name: [..16]u8,
    hp: i32,
    target: Entity@?,
}

fn main() {
    var pool = Pool.[Entity].new();

    var h_name: [..16]u8 = [];
    h_name.append("Hero");
    let hero = pool.alloc(Entity { name: h_name, hp: 100, target: null });

    var g_name: [..16]u8 = [];
    g_name.append("Goblin");
    let goblin = pool.alloc(Entity { name: g_name, hp: 30, target: hero });

    pool[hero].target = goblin;
    pool[goblin].hp -= 15;

    if let Some(t_handle) = pool[hero].target {
        if let Some(t) = pool.get(t_handle) {
            io::println(str(t.name, " hp=", t.hp));
        }
    }

    pool.free(goblin);
    let hp_or_default = match pool.get(goblin) {
        Some(e) => e.hp,
        null => -1,
    };
    io::println(str("stale lookup = ", hp_or_default));
    io::println(str("try_free again = ", pool.try_free(goblin)));
}
```
**Expected Output:**
```
Goblin hp=15
stale lookup = -1
try_free again = false
```

### 10.4 Example 4: Sum Types, Closures, `?`, `??`, `defer`, & `bail ... to`

```levy
import std::io;
import std::str;
import std::arr;

enum EvalErr { BadToken([+]u8), DivByZero }

struct Lexer {
    tokens: [+][:]const u8,
    pos: i64,
}

fn eval_top(line: [:]const u8) -> i64 ! EvalErr {
    var lex = Lexer { tokens: str::words(line), pos: 0 };
    defer io::println("eval_top finished cleanup");
    let val = eval_sum(&lex);
    return Ok(val);
}

fn eval_sum(lex: &Lexer) -> i64 {
    defer io::println("eval_sum leaving");
    var acc = eval_term(lex);
    while lex.pos < lex.tokens.len {
        let op = lex.tokens[lex.pos];
        if str::eq(op, "+") {
            lex.pos += 1;
            acc += eval_term(lex);
        } else if str::eq(op, "/") {
            lex.pos += 1;
            let rhs = eval_term(lex);
            if rhs == 0 {
                bail Err(EvalErr.DivByZero) to eval_top;
            }
            acc /= rhs;
        } else {
            break;
        }
    }
    return acc;
}

fn eval_term(lex: &Lexer) -> i64 {
    if lex.pos >= lex.tokens.len {
        bail Err(EvalErr.BadToken(str("<eof>"))) to eval_top;
    }
    let tok = lex.tokens[lex.pos];
    lex.pos += 1;
    return str::parse_i64(tok) ?? bail Err(EvalErr.BadToken(str(tok))) to eval_top;
}

fn main() {
    let cases = ["30 / 2 + 5", "10 / 0"];
    let valid_count = arr::fold(cases, 0, |acc, line| {
        match eval_top(*line) {
            Ok(v) => {
                io::println(str("ok: ", v));
                acc + 1
            },
            Err(EvalErr.DivByZero) => {
                io::println("err: division by zero");
                acc
            },
            Err(EvalErr.BadToken(t)) => {
                io::println(str("err: bad token ", t));
                acc
            },
        }
    });
    io::println(str("succeeded: ", valid_count));
}
```
**Expected Output:**
```
eval_sum leaving
eval_top finished cleanup
ok: 20
eval_sum leaving
eval_top finished cleanup
err: division by zero
succeeded: 1
```

### 10.5 Example 5: Recursive Tree Walk with Context & `[+-]i64` Scratch

```levy
import std::io;

struct Node {
    val: i64,
    left: i64?,
    right: i64?,
}

struct WalkCtx {
    nodes: &const [+]Node,
    scratch: &[+-]i64,
}

recursive fn sum_depths(ctx: WalkCtx, idx: i64, depth: i64) -> i64 {
    let mark = ctx.scratch.len;
    ctx.scratch.push(ctx.nodes[idx].val * depth);
    var total = ctx.scratch[mark];
    if let Some(l) = ctx.nodes[idx].left {
        total += sum_depths(ctx, l, depth + 1);
    }
    if let Some(r) = ctx.nodes[idx].right {
        total += sum_depths(ctx, r, depth + 1);
    }
    ctx.scratch.truncate(mark); // balanced shrink restores scratch
    return total;
}

fn main() {
    var nodes: [+]Node = [];
    nodes.push(Node { val: 10, left: 1, right: 2 });
    nodes.push(Node { val: 5, left: null, right: null });
    nodes.push(Node { val: 8, left: null, right: null });

    var scratch: [+-]i64 = [];
    let ctx = WalkCtx { nodes: &const nodes, scratch: &scratch };
    let ans = sum_depths(ctx, 0, 1);
    io::println(str("weighted sum=", ans, " scratch_len=", scratch.len));
}
```
**Expected Output:**
```
weighted sum=36 scratch_len=0
```

### 10.6 Example 6: Multithreaded Worker Pool (`thread fn`, `spawn`, `Queue[T]`)

```levy
import std::io;
import std::thread;

struct Job {
    id: i64,
    limit: i64,
}

struct Result {
    id: i64,
    sum: i64,
}

thread fn worker(jobs: Queue[Job], out: Queue[Result]) {
    loop {
        let job = jobs.get();
        if job.limit < 0 {
            break; // sentinel stop signal
        }
        var acc: i64 = 0;
        for i in 1..=job.limit {
            acc += i;
        }
        let _ = out.put(Result { id: job.id, sum: acc });
    }
}

fn main() {
    let n_workers: i64 = 2;
    let jobs = Queue.[Job].bounded(16);
    let results = Queue.[Result].new();

    var workers: [+]Thread = [];
    for _ in 0..n_workers {
        workers.push(spawn worker(jobs, results));
    }

    for id in 1..=4 {
        let _ = jobs.put(Job { id: id, limit: id * 10 });
    }
    for _ in 0..n_workers {
        let _ = jobs.put(Job { id: -1, limit: -1 });
    }

    var grand_total: i64 = 0;
    for _ in 0..4 {
        let r = results.get();
        grand_total += r.sum;
    }

    for w in workers {
        let ok = w.wait();
        assert(ok);
    }
    io::println(str("grand_total = ", grand_total));
}
```
**Expected Output:**
```
grand_total = 1550
```

---

## 11. Compiler Error Messages (Top 10 Most Likely Mistakes + 10 Contract Diagnostics) [v-contracts]

### 1. Reference Outliving Its Owning Scope
```text
error[E0101]: reference `view` outlives its root `buf`
 --> app.levy:6:12
  |
3 |     var view: [:]const u8 = "";
  |         ---- `view` lives in outer scope (depth 1)
4 |     if flag {
5 |         var buf: [+]u8 = [];
  |             --- `buf` is owned here (depth 2) and freed at `}`
6 |         view = buf[..];
  |                ^^^^^^^ slice rooted at `buf` cannot be stored into `view`
  |
  = help: declare `buf` in the same or outer scope as `view`, or copy the bytes into `[+]u8`
```

### 2. Shrinking a Grow-Only `[+]T` Array While a View Is Live
```text
error[E0104]: cannot shrink `items` while slice `head` is still live
 --> app.levy:5:5
  |
3 |     let head = items[..2];
  |                ---------- `head` borrows from `items` here
4 |     items.clear();
  |     ^^^^^^^^^^^^^ shrinks `items` while `head` is live
5 |     io::println(head);
  |                 ---- `head` is later used here
  |
  = help: finish using `head` before shrinking `items`, or use `copy(head)` if owned bytes are needed
```

### 3. Storing a Reference into a Grow-Shrink `[+-]T` Array
```text
error[E0107]: cannot store reference into grow-shrink array `stack` inside `Holder`
 --> app.levy:4:25
  |
2 |     var stack: [+-]i32 = [1, 2, 3];
  |         ----- `stack` is a grow-shrink `[+-]i32`
3 |     let top_ref = &stack[2];
  |                   --------- reference rooted at grow-shrink `stack`
4 |     let h = Holder { r: top_ref };
  |                         ^^^^^^^ stored into struct field `Holder.r`
  |
  = note: views into `[+-]T` may only live in local variables/parameters because pops retype stack memory
  = help: change `stack` to grow-only `[+]i32`, or copy the scalar value `*top_ref`
```

### 4. Implicitly Copying a Non-Fixed Value
```text
error[E0201]: cannot implicitly copy non-fixed value `words` of type `[+][]u8`
 --> app.levy:3:16
  |
2 |     var words: [+][]u8 = [];
3 |     let copy_w = words;
  |                  ^^^^^ copying a non-fixed array is O(n) and must be explicit
  |
  = help: write `let copy_w = copy(words);` to clone, or `let r = &words;` to borrow
```

### 5. Taking Mutable `&T` of an Immutable `let` Binding
```text
error[E0205]: cannot take mutable reference `&count` to immutable `let` binding
 --> app.levy:3:9
  |
2 |     let count: i64 = 0;
  |         ----- declared `let` (immutable) here
3 |     inc(&count);
  |         ^^^^^^ mutable borrow `&i64` requires `var`
  |
  = help: change `let count` to `var count`, or accept `&const i64` if `inc` only reads it
```

### 6. Mixed-Width / Mixed-Signedness Arithmetic Without Explicit Cast
```text
error[E0302]: cannot add `u32` and `i32` without an explicit cast
 --> app.levy:4:15
  |
4 |     let z = a + b;
  |             - ^ - `i32`
  |             |
  |             `u32`
  |
  = note: Levy performs arithmetic at exact operand widths and never widens signed/unsigned implicitly
  = help: cast explicitly, e.g., `(a as i64) + (b as i64)` or `a + (b as u32)`
```

### 7. Non-Exhaustive `match`
```text
error[E0401]: non-exhaustive `match`: variant `Shape.Rect { .. }` not covered
 --> app.levy:4:11
  |
4 |     match shape {
  |           ^^^^^ patterns do not cover all cases of `Shape`
5 |         Shape.Dot => 0.0,
6 |         Shape.Circle(r) => 3.14159 * r * r,
  |     }
  |
  = help: add an arm for `Shape.Rect { w, h }` or a catch-all `_ => ...`
```

### 8. Holding a Non-Fixed Local Across a Recursive Call
```text
error[E0503]: non-fixed local `scratch` cannot remain live across recursive call to `walk`
 --> app.levy:6:15
  |
3 | recursive fn walk(n: i64) {
4 |     var scratch: [+]u8 = [];
  |         ------- `scratch` occupies a data stack until `}` of `walk`
5 |     if n > 0 {
6 |         walk(n - 1);
  |         ^^^^^^^^^^^ recursive call back into `walk` while `scratch` is still in scope
  |
  = note: keeping `scratch` alive across recursion would require unbounded data stacks
  = help: scope `scratch` inside `{ var scratch: [+]u8 = []; ... }` before recursing, or pass `&[+]u8` in from a non-recursive caller
```

### 9. Escaping Closure / Function Value Stored in Data
```text
error[E0601]: function value cannot escape into variable `cb`
 --> app.levy:2:14
  |
2 |     let cb = |x: i32| x + 1;
  |              ^^^^^^^^^^^^^^ closure cannot be bound to a variable, stored in data, or returned
  |
  = note: in Levy v1, closures are compile-time-only arguments to generic `[F: fn(...)]` parameters
  = help: pass the closure directly to a generic helper, or replace dynamic dispatch with an `enum` + `match`
```

### 10. Uncaught `bail ... to` or Non-Flat Message Sent to Thread
```text
error[E0702]: `bail ... to parse_doc` has no matching active `parse_doc` frame on call path
 --> parser.levy:14:9
  |
14|         bail Err(ParseErr.Eof) to parse_doc;
  |         ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ `parse_doc` is not active on all paths reaching this `bail`
  |
  = note: called from `main` -> `validate_only` -> `lex_token` (missing `parse_doc`)
  = help: call `lex_token` only within `parse_doc`'s dynamic call tree, or return `T ! ParseErr` with `?`
```

### 11. Impure Function Called in a Contract
```text
error[E0801]: contract expression calls impure function `log_write`
 --> verify.levy:9:18
  |
9 |     ensures log_write("done") > 0
  |             ^^^^^^^^^^^^^^^^^^ not marked `pure` or `spec`
  |
  = note: contracts must be pure; only `pure fn` and `spec fn` calls are allowed (§12.1)
  = help: mark the callee `pure` if it has no side effects, or move the call into the body
```

### 12. `old(...)` Outside a Postcondition
```text
error[E0802]: `old(...)` may only appear in an `ensures` or `ensures_err` clause
 --> verify.levy:5:12
  |
5 |     requires old(n) > 0
  |              ^^^^^^^^ snapshot operator outside a postcondition
  |
  = help: capture the value in a local before the function, or use `requires n > 0`
```

### 13. `result` / `err` Used Outside Its Clause
```text
error[E0805]: `result` is not available in a `requires` clause
 --> verify.levy:4:22
  |
4 |     requires result > 0
  |              ^^^^^^ only bound in `ensures`/`ensures_err`
  |
  = note: `result` is the normal return value; use a parameter in preconditions
  = help: `err` is bound only in `ensures_err`; `result` only in `ensures` (§12.1, [CS-5])
```

### 14. Loop `invariant` Without `decreases`
```text
error[E0803]: loop has `invariant` but no `decreases` clause
 --> verify.levy:8:5
  |
8 |     while i < n
  |     ^^^^^^^^^^^ loop with invariant requires a termination measure
  |
  = help: add `decreases n - i` after the last `invariant` (§12.2)
```

### 15. Refinement Predicate Outside the Decidable Fragment
```text
error[E0804]: refinement predicate is outside the decidable fragment
 --> verify.levy:3:24
  |
3 | type Pos = { x: i32 | is_positive(x) };
  |                        ^^^^^^^^^^^^^^ call is not to a `pure`/`spec` function in the fragment
  |
  = note: allowed: integer arithmetic, comparisons, boolean logic, `len`, `sizeof`, and non-recursive `pure`/`spec` calls (§12.5.1)
  = help: mark the helper `spec fn` and restrict it to the fragment, or move the check into a `requires` clause
```

### 16. `spec fn` Called from Runtime Code
```text
error[E0806]: `spec fn` `is_pos_spec` cannot be called from runtime code
 --> verify.levy:12:9
  |
12 |         if !is_pos_spec(a[i]) {
  |               ^^^^^^^^^^^^^^^ contract-only function
  |
  = note: `spec fn` bodies are erased from the binary; use a `pure fn` for runtime checks (§12.3)
```

### 17. Contracted Function Can Error-Exit Without `ensures_err`
```text
error[E0807]: function with `ensures` can exit with an error but has no `ensures_err`
 --> verify.levy:6:1
  |
6 | fn fetch(id: i64) -> Data ! FetchErr
  | ^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^ returns `Err` and declares `ensures`
7 |     requires id >= 0
8 |     ensures result.len > 0
  |             ---------------------------------- add `ensures_err _ => ...` or a specific error clause
  |
  = note: any `ensures` function that can return `Err`, use `?`, or `bail ... to` must state its error postcondition (§6.2 rule 3)
  = help: add e.g. `ensures_err FetchErr.NotFound => true` or `ensures_err _ => true`
```

### 18. `pure fn` / `spec fn` Attempts Mutation
```text
error[E0808]: `pure fn` cannot mutate through `&T` parameter `buf`
 --> verify.levy:4:5
  |
3 | pure fn fill(buf: &[+]u8, n: i64) {
  |         ---- declared `pure` here
4 |     buf.push(0);
  |     ^^^^^^^^^^^ mutation is not allowed in `pure`/`spec` code
  |
  = help: make `fill` an ordinary `fn`, or keep `pure fn` side-effect free (§12.3)
```

### 19. `decreases` Expression Is Not an Integer
```text
error[E0810]: `decreases` expression must have an integer type, found `bool`
 --> verify.levy:11:9
  |
11 |     decreases done
  |             ^^^^ `done: bool`
  |
  = help: provide a non-negative integer measure, e.g. `decreases n - i` (§12.2)
```

### 20. `ensures_err` Target Does Not Match the Error Type
```text
error[E0811]: `ensures_err MathErr.Overflow` does not match this function's error type
 --> verify.levy:7:5
  |
6 | fn div(a: i64, b: i64) -> i64 ! MathErr
  |                           ------------- returns `i64 ! MathErr`
7 |     ensures_err MathErr.Overflow => result > 0
  |     ^^^^^^^^^^^^^^^^^^^^^^^^^^^^ `MathErr` has no variant `Overflow`
  |
  = help: use an existing variant, the error type `MathErr`, or `_` (§12.1)
```

---

## 12. Function Contracts, Refinement Types, and Verification [v-contracts]

This section is the normative home for the contract/verification feature set. Earlier
sections cross-reference `§12.5` (the decidable fragment and refinement/value-indexed
types) and `§12.6` (contract lowering, exit order, runtime library and blame reporting).

### 12.1 Function Contracts [v-contracts]

A function or method may carry **contract clauses** between its signature and its body:

```ebnf
ContractClause = "requires" , NoStructExpr
               | "ensures" , NoStructExpr
               | "ensures_err" , ErrorContractTarget , "=>" , NoStructExpr ;
ErrorContractTarget = "_" | QualIdent , [ "." , IDENT ] ;
```

- **Multiple clauses** of each kind are allowed. All `requires` clauses combine with
  logical AND; all `ensures` clauses combine with AND; all matching `ensures_err`
  clauses for a given error exit combine with AND. Clause order is source order.
- **`requires P`** — precondition, checked at function entry after argument passing.
- **`ensures P`** — postcondition, checked at the normal exit label (after computing
  `result`, before `defer` blocks and data-stack restores, §12.6).
- **`ensures_err T => P`** — error-exit postcondition, checked on every error exit
  (`Err(...)` return, `?` propagation, or `bail ... to` unwinding past this function)
  whose error value matches target `T`:
  - `_` matches any error exit;
  - `ErrorType` matches any value of that error type;
  - `ErrorType.Variant` matches that specific enum variant.
  If no `ensures_err` target matches an error exit, no error postcondition is checked
  for that exit (but §6.2 rule 3 still requires at least one `ensures_err` whenever a
  function with `ensures` can exit with an error).
- **Special names inside contracts**:
  - `result` (`ensures` only, §11.13/E0805): the function's return value at normal exit.
  - `old(e)` (`ensures` and `ensures_err` only, §11.12/E0802): the value of `e` captured
    at function entry. `old` may not be nested (`old(old(x))` is an error) and `e` may
    not itself contain `result` or `err`.
  - `err` (`ensures_err` only): the error value (same type as the function's error
    union error type / `bail` payload).
  - The function's own parameters, including `self` in methods. In contract clauses a
    parameter `p: &T` used in a value position **denotes its pointee value** (equivalent
    to `*p`); `old(p)` snapshots the pointee value at entry. `*p` is also accepted
    explicitly. This is the only contract-specific deviation from the ordinary
    explicit-dereference rule (§3.9) and is required so contracts can read mutable
    reference parameters at both entry and exit (see conflict C18 in the changelog).
- **Contract expressions are PURE** (`[Compile-Time]`, enforced in every mode):
  - no assignment, compound assignment, `return`, `bail`, `break`, `continue`, `defer`,
    `assert`, or allocation that escapes;
  - no calls except to `pure fn` and `spec fn` declarations (§12.3);
  - no mutation through `&T` parameters or global `var`s (reads are allowed);
  - no `thread`/`spawn`, no FFI calls (unless declared `pure extern fn`), no `?`/`!`
    propagation or force-unwrap that can abort (use `x ?? default` with a pure default,
    or `match`/`if let` which are pure when their arms are pure).
- **`old` snapshot semantics**: the compiler snapshots only the subexpressions actually
  referenced inside `old(...)` (for a growable array `a`, `old(a.len)` snapshots only
  the integer length, not the backing store). Snapshots are taken once, left-to-right,
  after all `requires` and parameter refinement checks pass and before the body runs.
  Because contract expressions are pure and `requires` cannot mutate state, snapshotting
  after preconditions is observationally identical to snapshotting at entry.
- **Reference-parameter example**:
  ```levy
  fn drain(buf: &[+]i32) -> i64
      ensures buf.len == 0
      ensures result == old(buf.len)
  {
      let n = buf.len;
      buf.clear();
      return n;
  }
  ```
- **Contracts are optional**: a function with no contract clauses generates no contract
  checks, no snapshots, and no table entries. Enabling or disabling contract checking
  never alters computed values (contract expressions are pure); it only adds or removes
  abort-on-violation checks (§12.4).
- Contracts are permitted on `fn`, `impl` methods, `extern fn` declarations (only
  `requires`/`ensures`/`ensures_err` on the declaration; checked at call sites for
  `requires`, and for `ensures` only when a Levy body exists), and generic functions.
  They are **not** permitted on `spec fn` bodies (a `spec fn` is itself contract-only
  and must be in the fragment) or on `thread fn` entry points beyond `requires` (a
  worker cannot report contract failure to a parent except via the contained-worker
  mechanism, §7.1).

### 12.2 Loop Contracts, `decreases`, and `assert` [v-contracts]

`while` and `for` loops accept clauses immediately before the loop body:

```ebnf
LoopContract = "invariant" , NoStructExpr | "decreases" , NoStructExpr ;
```

- Multiple `invariant` clauses are allowed and combine by logical AND.
- Each `invariant` is evaluated (in source order) **before every evaluation of the loop
  condition**: once at loop entry and once at each back-edge.
- A `decreases <expr>` expression must have an integer primitive type and must be pure.
  It is evaluated at loop entry and after each iteration body; its value must be `>= 0`
  and strictly smaller than the previous value, otherwise the runtime aborts with a
  `decreases` blame. `decreases` is used by v2 `prove`; in v1 `full` it is a runtime
  check.
- **Rule (E0803)**: any loop that declares at least one `invariant` must also declare
  exactly one `decreases` clause. Omitting it is a compile error in every contract mode
  (including `off`), because it is a well-formedness condition on the source.
- `loop { ... }` does not accept loop contracts in v1 (it has no built-in condition);
  attach contracts to a `while true` loop instead.
- **Statement assertion**: `assert <expr>;` is a statement-level runtime check. The
  expression must be pure and of type `bool`. It is **not gated by `--contracts`**
  (§0.2 C14): it is always checked at runtime in v1, and v2 `prove` additionally tries
  to discharge it statically. Failure reports blame `assert` (kind `LEVY_CONTRACT_ASSERT`).

### 12.3 `pure fn` and `spec fn` [v-contracts]

```ebnf
FnDecl = [ "pub" ] , [ FnModifier ] , [ "pure" | "spec" ] , [ "recursive" ] , "fn" ...
MethodDecl = [ "pub" ] , [ "pure" | "spec" ] , [ "recursive" ] , "fn" ...
```

| Modifier | May be called at runtime? | May be called in contracts/types? | Code emitted |
|---|---|---|---|
| ordinary `fn` | yes | **no** | normal |
| `pure fn` | yes | **yes** | normal (or inlined) |
| `spec fn` | **no** (E0806) | **yes** | no standalone symbol; body inlined into contract checks in `full`; fully erased in `off`/`requires`/`prove` |

- **`pure fn`** must be effect-free: no writes through `&T`/`&const T`, no writes to
  global `var`, no `spawn`/`thread`, no `bail ... to`, no calls to non-pure functions,
  no calls to `spec fn` (spec functions are contract-only), and no allocation that
  escapes (local `[+]T` scratch that does not outlive the call or escape into a return
  value/global/reference is permitted). `pure fn` may read `let`/`const` globals.
  A `pure fn` may have contracts; its contracts are checked normally when it is called
  at runtime.
- **`spec fn`** is usable **only** inside `requires`/`ensures`/`ensures_err`/`invariant`/
  `decreases`, refinement predicates, and other `spec fn` bodies. Its body must be a
  block containing only immutable `let`/`const` bindings and a final expression drawn
  from the **type-level decidable fragment** (§12.5): no loops, no recursion, no
  mutation, no allocation, no jumps, no `assert`, no contracts. `spec fn` may be generic.
- **`spec fn` erasure**: a `spec fn` never gets its own emitted C function. When
  contract checks are active (`full`) the compiler inlines its body into each check
  site; when checks are off the body disappears entirely. A runtime call to a `spec fn`
  is diagnosed by the front end in every mode before erasure (C13, E0806).
- Both `pure` and `spec` are reserved keywords ([v-contracts], C11). Existing user
  identifiers with these names must be renamed.

### 12.4 Contract Build Modes (`off`, `requires`, `full`, `prove`) [v-contracts]

The mode is selected **at compile time** by one flag, never at link time:

| Mode | Flag value | What is checked (v1) | Generated C |
|---|---|---|---|
| **off** | `--contracts=off` | No contract checks, no `old` snapshots, no refinement checks; `assert` still checked; all purity/type/fragment diagnostics still enforced in the front end | `LEVY_CHECK` expands to `((void)0)`; table still emitted for introspection |
| **requires** | `--contracts=requires` | Parameter refinements and `requires` clauses only; no `ensures`/`ensures_err`/`invariant`/`decreases` and no other refinement boundaries. `assert` statements are always kept (C14) | Only precondition/parameter-refinement check sites emitted |
| **full** (debug default; release default is `requires`, author decision) | `--contracts=full` | All `requires`, `ensures`, `ensures_err`, loop `invariant`/`decreases`, quantifiers, and all refinement checks; `assert` | All `LEVY_CHECK` sites and snapshots emitted |
| **prove** | `--contracts=prove` | **v2 only** static verification; v1 compiler rejects this flag with E0809 "contract mode `prove` requires the v2 verifier" | No runtime contract checks (v2); in v1 the flag is an error |

- **Binary recording**: the compiler emits, in the generated C11 translation unit (and
  therefore in the object/executable):
  ```c
  #define LEVY_CONTRACT_MODE LEVY_CONTRACT_MODE_FULL   /* 0/1/2/3 */
  const uint32_t levy_contract_mode = LEVY_CONTRACT_MODE_FULL;
  const char levy_contract_mode_tag[] = "levy:contracts=full";
  ```
  `levy_contract_mode` (`off=0`, `requires=1`, `full=2`, `prove=3`) and
  `levy_contract_mode_tag` are defined in [`levy_contract.h`](levy_contract.h); the
  mode can be inspected with `nm`/`strings` or `levy_get_contract_mode()`.
- **The contract table is always emitted** as a static const array of
  `LevyContract { fn, expr, file, line, kind }` for every check site; `LEVY_CHECK(id,
  cond)` indexes it. In `off` all check sites compile out, but the metadata remains
  (useful for auditing); no expression is evaluated.
- Contract expressions are pure (no side effects, no allocation). Therefore turning
  `--contracts` off never changes computed values or program behavior of a program
  whose contracts hold; for a violating program it changes "abort with diagnostic" to
  "continue". The compiler never uses contract evaluation to define runtime values.

### 12.5 Refinement Types, Value-Indexed Types, and the Decidable Fragment [v-contracts]

#### 12.5.1 Allowed type-level expressions

Refinement predicates (`{ x: T | P }`), fixed-array lengths `[T; N]`, const generic
arguments (`const N`), and `decreases` expressions in types must be drawn from the
following **decidable fragment**:

```ebnf
TExp  = TAtom , { ( "+" | "-" | "*" | "/" | "%" | "<<" | ">>" ) , TAtom } ;
TAtom = INT_LIT | "true" | "false" | "-" , TAtom | "!" , TAtom
      | CONST_IDENT | CONST_GENERIC_NAME | BOUND_VAR | VALUE_PARAM
      | TAtom , "." , "len" | "len" , "(" , TAtom , ")"
      | "sizeof" , "(" , Type , ")"
      | QualIdent , "(" , [ TExp , { "," , TExp } ] , ")"     (* pure/spec fn call *)
      | "(" , TExp , ")" ;
TExp  = ... , { ( "<" | "<=" | ">" | ">=" | "==" | "!="
                | "&&" | "||" ) , ... } ;                   (* boolean layer *)
```

- **Atoms**: integer literals, `true`/`false`, named `const` items (§1.5 GlobalDecl),
  `const` generic parameters, the refinement's bound variable `x`, and value parameters
  that are in scope at the type's declaration point (function parameters for a
  signature type; bound variable only for a refinement predicate).
- **Operators**: exact-width integer arithmetic (`+ - * / % << >>`), unary `-`, boolean
  `!`, comparisons, `&&`, `||`, and parentheses. Arithmetic follows §4.5 exactly
  (two's-complement wrapping in the type-level evaluator; no overflow UB). `/` and `%`
  require a denominator that is either a non-zero literal or a constant expression
  provably non-zero at compile time (otherwise the predicate is outside the fragment,
  E0804).
- **`length-of`**: `a.len` and `len(a)` (on arrays/slices) are available. `sizeof(T)` is
  also a compile-time constant. No other field access, no indexing `a[i]`, no slices,
  no casts, no struct literals, no `old`/`result`/`err`.
- **Calls**: only calls to `pure fn`/`spec fn` declarations whose own bodies are in
  this fragment and are **non-recursive** (directly or mutually). The compiler inlines
  them; recursion in type-level calls is rejected (E0804).
- **Quantifiers** (`forall`/`exists`) are *not* part of the type-level fragment in v1
  (they are part of the general contract language, §12.1). Using one in a refinement
  predicate or array bound is E0804 ("outside the decidable fragment"). Whether to add
  quantifiers to the type fragment in v2 is open question 9 in §13.
- Refinement predicate `P` must have type `bool` and may reference the bound name `x`;
  `type Pos = { x: i32 | x > 0 };` is a named alias for `{ x: i32 | x > 0 }`. Aliases
  are fully expanded at monomorphization; they have no runtime representation.

#### 12.5.2 Value-indexed types

- `[T; N]` requires `N` to be a **compile-time constant** in the fragment above and to
  evaluate to a non-negative integer fitting `usize`.
- `fn f[T, const N: usize](a: [T; N])` introduces compile-time integer parameter `N`,
  substituted at monomorphization. `N` may be inferred from a `[T; N]` argument or
  supplied explicitly as `f.[T, const 4](a)` (§0.2 C10). `N` is immutable and usable in
  any type-level fragment expression and in contracts (e.g. `requires N > 0`).
- **Non-fragment bounds are rejected statically**: `[T; x]` where `x` is a runtime
  `var`, a `[T; n + y]` involving runtime values, or a negative/zero where an array
  requires a positive length, are all E0804 ("array length is not a compile-time
  constant from the decidable fragment").
- The type-level evaluator is a small total expression evaluator (no loops, no
  mutation, no user recursion, no quantifiers, no field access beyond `.len`/`sizeof`).
  This is deliberately **not** a proof language; user-written proofs, tactics, and
  arbitrary computation in types are **explicitly out of scope** in both v1 and v2.

#### 12.5.3 v1 semantics (runtime checks)

- **Accepted programs**: after front-end checking (purity, typing, fragment membership,
  loop/`ensures_err` well-formedness — all in every mode), a program is accepted if it
  type-checks. Refinement predicates are **not** statically proven in v1.
- **Rejected programs (compile time)**: any predicate outside the fragment; any type
  error in a predicate; any `spec`/`pure` violation; a refinement whose predicate is
  not `bool`; an array bound that is not a compile-time non-negative integer; any
  `ensures_err`/`decreases` rule violation. These are rejected in **all** modes.
- **Runtime behavior**: in `full` mode, refinement predicates are checked at the sites
  listed in §3.12 (parameter entry, binding/assignment destination, return boundary,
  struct field). Failure aborts with blame `refinement` via
  `levy_contract_fail(id)` and the message format in §12.6. In `requires` mode only
  parameter entry refinements are checked; in `off` none are checked.
- **Acceptance statement**: v1 `full` accepts every well-formed program; a program that
  violates a refinement/contract at runtime is still "accepted" at compile time and
  fails **dynamically**. v1 has no static proof mode (`--contracts=prove` is rejected,
  §12.4).

#### 12.5.4 v2 semantics (SMT discharge)

- **`prove` mode**: each obligation is negated and sent to an SMT solver after
  translating `TExp` into SMT-LIB integer/boolean arithmetic. A program is **accepted**
  iff (a) it passes front-end well-formedness and (b) the solver returns `unsat` for
  every negated obligation (including loop invariant induction obligations and
  termination measures). It is **rejected** if any obligation is `sat` (a concrete
  counterexample is printed) or `unknown`/timeout (rejected with a verifier
  diagnostic). No runtime contract checks are emitted for proven obligations.
- **`full`/`requires`/`off` in v2** keep v1 runtime semantics; `prove` is the only mode
  that changes acceptance.
- **Fragment limits**: solver reasoning is limited to the fragment in §12.5.1; calls to
  `pure fn` outside the fragment are treated as opaque/uninterpreted and cannot be
  proven (the obligation is rejected rather than guessed). Quantifiers are translated
  only when they range over a bounded constant interval; symbolic bounds are rejected in
  v2 `prove` until a future quantifier instantiation strategy is added (open question
  §13.9).
- **Out of scope for v2**: user proofs, tactics, induction beyond loop invariant
  induction, type-level recursion, real-number/floating-point reasoning, string
  reasoning, pointer/permission reasoning, and concurrency.

### 12.6 Contract Runtime Library, Blame Reporting, and Exit Order [v-contracts]

The runtime API is declared in [`levy_contract.h`](levy_contract.h) (implementation in
`levy_contract.c`, linked with `levy_rt.h`; no other runtime change is required).

#### 12.6.1 API summary

| Item | Meaning |
|---|---|
| `typedef enum { LEVY_CONTRACT_REQUIRES, ... } LevyContractKind` | Kinds `REQUIRES`, `ENSURES`, `ENSURES_ERR`, `INVARIANT`, `DECREASES`, `REFINEMENT`, `ASSERT` |
| `typedef struct { const char *fn; const char *expr; const char *file; uint32_t line; LevyContractKind kind; } LevyContract;` | Compiler-generated table entry |
| `extern const LevyContract levy_contracts[]; extern const size_t levy_contracts_len;` | Table emitted by the compiler for every check site |
| `LEVY_CHECK(id, cond)` | Cold-check macro; compiles to `((void)0)` in `off`; otherwise calls `levy_contract_fail(id)` when `!cond` |
| `void levy_contract_fail(uint32_t id)` | `_Noreturn`, cold: resolves `levy_contracts[id]`, blames by kind, calls the active handler |
| `void levy_set_violation_handler(fn, void *user_data)` | Installs a per-thread handler; `NULL` restores default (stderr message + abort) |
| `levy_violation_handler_fn levy_get_violation_handler(void **user_data)` | Reads the calling thread's handler |
| `extern const uint32_t levy_contract_mode; extern const char levy_contract_mode_tag[];` | Binary-recorded mode (`off=0`, `requires=1`, `full=2`, `prove=3`) and tag |
| `levy_snap_{i64,u64,f64,bool,len,bytes,...}` | Snapshot helpers used only for `old(...)` referenced subexpressions |

`LEVY_CHECK(id, cond)` **must not evaluate `cond`** when the mode is `off` (the macro is
`((void)0)`), and must not introduce side effects. The failure function is `_Noreturn` so
the compiler can place checks on the cold path without affecting hot-path scheduling.

#### 12.6.2 Blame rules and failure message format

The blame string is derived solely from `LevyContractKind`:

| Check kind | Blame | Whose obligation failed |
|---|---|---|
| `REQUIRES` | `caller` | The caller supplied arguments that violate the precondition |
| `ENSURES` | `callee` | The function itself failed its postcondition |
| `ENSURES_ERR` | `callee` | The function itself failed its error-exit postcondition |
| `INVARIANT` | `loop` (reported in the enclosing function) | The loop's invariant did not hold |
| `DECREASES` | `loop` | The loop's measure did not decrease / went negative |
| `REFINEMENT` | `refinement` | A value did not satisfy its refined type at the boundary |
| `ASSERT` | `assert` | The explicit `assert` statement failed |

The exact default failure output (one line for the header, one line per field, LF line
endings) is:

```text
levy: contract violation (mode=full)
  blame: caller
  check: requires
  function: deposit
  expr: amount > 0
  location: bank.levy:4
```

`mode` is the mode tag value `off|requires|full|prove` (in practice `requires` or
`full` at runtime), `check` is the lowercase kind, `function` is the enclosing Levy
function name, `expr` is the stored source text, and `location` is `file:line` (1-based).
The default handler writes this to `stderr` and calls `abort()`. A contained worker
captures it and terminates only that worker (§7.1). Custom handlers receive
`(const LevyContract *c, const char *blame, void *user_data)` and may log/collect and
then abort or exit; they must not return to the failing site.

#### 12.6.3 Exact exit order (normal return, `?`, and `bail ... to`)

Postconditions **must** be evaluated at the function's exit label while `result` and
mutable `&T`/`&const T` parameters are still alive, **before** any data-stack mark is
restored and before any `defer` block runs:

1. **Normal return** (`return e;`, falling off the tail expression, `Ok(e)`):
   1. materialise the return value `result`;
   2. evaluate `ensures` clauses in source order (and parameter refinements? parameter
      refinements were checked at entry; the return value is checked against a refined
      return type here) with `LEVY_CHECK`;
   3. run active `defer` blocks in LIFO order;
   4. restore data-stack watermarks (`levy_stack_restore`) for every stack assigned to
      this frame;
   5. return the value to the caller.
2. **Error return from `return Err(e)` or `?` propagation**:
   1. materialise the error value into the result union;
   2. evaluate every matching `ensures_err` clause in source order (with `err` bound);
   3. run active `defer` blocks in LIFO order;
   4. restore data-stack watermarks;
   5. return the `T ! E` (or `T?`) error result to the caller.
3. **`bail expr to target` unwinding**:
   1. in the **bailing frame**, write `expr` to `ctx->err_slot` and set
      `ctx->err_target = TARGET_ID`;
   2. evaluate the bailing function's matching `ensures_err` clauses (if it has any;
      it must have at least one if it also has `ensures`, §6.2 rule 3);
   3. run the bailing frame's active `defer` blocks in LIFO order, then restore its
      stacks, then return to its caller;
   4. in each **intermediate frame** (observing `ctx->err_target != 0`): skip `ensures`,
      evaluate its matching `ensures_err` clauses (if present), run its `defer`s LIFO,
      restore its stacks, and propagate;
   5. in the **target frame** (observing `ctx->err_target == TARGET_ID`): clear
      `ctx->err_target`, read the caught value into `result` (or the error binding),
      evaluate the target's normal `ensures` if the caught value is used as a normal
      return and its `ensures_err` otherwise, then run its `defer`s LIFO and restore
      its stacks, and continue after the catching call.

If a contract check fails, the failure is a hard runtime abort (`levy_contract_fail` is
`_Noreturn`): **no `defer` runs and no stack restore is performed** for that abort (the
process/worker ends). This is intentional: contracts are observations, not recoverable
errors.

#### 12.6.4 `old(...)` snapshots

The compiler walks each `ensures`/`ensures_err` clause, collects the subexpressions
inside `old(...)`, and emits one snapshot local per distinct referenced expression after
the `requires` checks pass. Examples:

- `old(a.len)` → one `int64_t __old_a_len = levy_snap_len(a.len);` (no array copy).
- `old(*p)` / `old(p)` where `p: &T` → one local copy of the pointee value
  (`T __old_p; levy_snap_bytes(&__old_p, p, sizeof(T));`).
- `old(x + y)` → one snapshot per distinct referenced subexpression (or the whole
  expression if it is cheap and pure).

Snapshot locals are declared in the function's frame and are **not** placed on a data
stack, so they survive until after the postcondition check; the compiler must keep them
alive until step 1.2/2.2 above completes.

#### 12.6.5 Complete generated-C example

See **§9.12** for the complete compiler output for `push_scaled` (it combines
`requires`, parameter refinement, `old(...)`, loop `invariant` + `decreases`, `ensures`,
`ensures_err`, `defer`, and stack restoration in the exact order above). The generated
C there includes the contract table and the `LEVY_CONTRACT_MODE` declaration.

### 12.7 Worked Contract Programs [v-contracts]

All programs below use only current Levy surface syntax. Unless noted, debug builds
compile with the default `--contracts=full` (release builds default to `requires`).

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

---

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

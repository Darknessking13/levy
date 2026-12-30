/*
 * levy_contract.h — Levy contract & refinement runtime interface.
 *
 * Portable C11 runtime support for Levy function contracts (`requires`,
 * `ensures`, `ensures_err`), loop contracts (`invariant`, `decreases`),
 * and runtime-checked refinement types (`{ x: T | P }`).
 *
 * Compile-time contract modes (selected via compiler flag `--contracts=...`,
 * NOT at link time):
 *   0 = LEVY_CONTRACT_MODE_OFF       : all LEVY_CHECK(id, cond) compile to no-ops
 *   1 = LEVY_CONTRACT_MODE_REQUIRES  : preconditions & parameter refinements only
 *   2 = LEVY_CONTRACT_MODE_FULL      : all clauses, invariants, quantifiers, refinements
 *   3 = LEVY_CONTRACT_MODE_PROVE     : reserved for v2 static SMT verifier
 *
 * Statement-level `assert` is a core check and is NOT gated by these modes
 * (LEVY_SPEC §0.2 C14); the compiler emits it in every mode.
 *
 * Default violation message format (LEVY_SPEC §12.6.2):
 *   levy: contract violation (mode=full)
 *     blame: caller
 *     check: requires
 *     function: deposit
 *     expr: amount > 0
 *     location: bank.levy:4
 */

#ifndef LEVY_CONTRACT_H
#define LEVY_CONTRACT_H

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#include <string.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* Contract build modes (recorded directly in the compiled binary)     */
/* ------------------------------------------------------------------ */

#define LEVY_CONTRACT_MODE_OFF       0u
#define LEVY_CONTRACT_MODE_REQUIRES  1u
#define LEVY_CONTRACT_MODE_FULL      2u
#define LEVY_CONTRACT_MODE_PROVE     3u

#ifndef LEVY_CONTRACT_MODE
#define LEVY_CONTRACT_MODE LEVY_CONTRACT_MODE_FULL
#endif

/* Emitted into the program's C11 translation unit by the compiler so
 * diagnostics, profilers, and binary inspection tools can verify the active
 * compile-time contract mode. */
extern const uint32_t levy_contract_mode;
extern const char levy_contract_mode_tag[]; /* e.g., "levy:contracts=full" */

/* Query the binary's recorded contract mode at runtime. */
static inline uint32_t levy_get_contract_mode(void) {
    return levy_contract_mode;
}

/* ------------------------------------------------------------------ */
/* Compiler-generated contract metadata table                         */
/* ------------------------------------------------------------------ */

typedef enum {
    LEVY_CONTRACT_REQUIRES    = 0, /* precondition: blames caller */
    LEVY_CONTRACT_ENSURES     = 1, /* postcondition: blames function (callee) */
    LEVY_CONTRACT_ENSURES_ERR = 2, /* error-exit postcondition: blames function (callee) */
    LEVY_CONTRACT_INVARIANT   = 3, /* loop invariant: blames loop / function */
    LEVY_CONTRACT_DECREASES   = 4, /* termination measure: blames loop / function */
    LEVY_CONTRACT_REFINEMENT  = 5, /* refinement predicate `{ x: T | P }`: blames producer */
    LEVY_CONTRACT_ASSERT      = 6  /* explicit statement-level assertion */
} LevyContractKind;

/* One entry per contract check site emitted by the Levy compiler. */
typedef struct {
    const char *fn;        /* enclosing Levy function name */
    const char *expr;      /* source text of failed contract predicate */
    const char *file;      /* source file path */
    uint32_t line;         /* 1-based source line number */
    LevyContractKind kind; /* contract clause category (determines blame) */
} LevyContract;

/* The blame string is derived solely from the check kind (LEVY_SPEC §12.6.2). */
static inline const char *levy_contract_blame(LevyContractKind kind) {
    switch (kind) {
        case LEVY_CONTRACT_REQUIRES:    return "caller";
        case LEVY_CONTRACT_ENSURES:     return "callee";
        case LEVY_CONTRACT_ENSURES_ERR: return "callee";
        case LEVY_CONTRACT_INVARIANT:   return "loop";
        case LEVY_CONTRACT_DECREASES:   return "loop";
        case LEVY_CONTRACT_REFINEMENT:  return "refinement";
        case LEVY_CONTRACT_ASSERT:      return "assert";
        default:                        return "contract";
    }
}

/* Human-readable lowercase check name used in the default diagnostic. */
static inline const char *levy_contract_kind_name(LevyContractKind kind) {
    switch (kind) {
        case LEVY_CONTRACT_REQUIRES:    return "requires";
        case LEVY_CONTRACT_ENSURES:     return "ensures";
        case LEVY_CONTRACT_ENSURES_ERR: return "ensures_err";
        case LEVY_CONTRACT_INVARIANT:   return "invariant";
        case LEVY_CONTRACT_DECREASES:   return "decreases";
        case LEVY_CONTRACT_REFINEMENT:  return "refinement";
        case LEVY_CONTRACT_ASSERT:      return "assert";
        default:                        return "contract";
    }
}

/* Compiler-generated static table indexed by contract check `id`. */
extern const LevyContract levy_contracts[];
extern const size_t levy_contracts_len;

/* ------------------------------------------------------------------ */
/* Configurable violation handler (per-thread override)               */
/* ------------------------------------------------------------------ */

/* Callback invoked on contract violation. `blame` is `"caller"`, `"callee"`,
 * `"loop"`, or `"refinement"`. A handler must abort/exit or not return to the
 * failing check site. */
typedef void (*levy_violation_handler_fn)(const LevyContract *contract,
                                          const char *blame,
                                          void *user_data);

/* Installs a per-thread violation handler for the calling thread. Passing NULL
 * restores the default handler (prints formatted diagnostic to stderr and aborts). */
void levy_set_violation_handler(levy_violation_handler_fn handler, void *user_data);

/* Retrieves the current thread's violation handler (NULL if using default). */
levy_violation_handler_fn levy_get_violation_handler(void **out_user_data);

/* ------------------------------------------------------------------ */
/* Cold failure path & LEVY_CHECK(id, cond) macro                     */
/* ------------------------------------------------------------------ */

#if defined(__GNUC__) || defined(__clang__)
#define LEVY_CONTRACT_COLD __attribute__((cold))
#define LEVY_CONTRACT_UNLIKELY(x) __builtin_expect(!!(x), 0)
#else
#define LEVY_CONTRACT_COLD
#define LEVY_CONTRACT_UNLIKELY(x) (x)
#endif

/* Cold, non-returning failure entrypoint invoked when LEVY_CHECK fails.
 * Resolves `&levy_contracts[id]`, computes blame string from `kind`, invokes
 * the calling thread's violation handler (or default stderr + abort), and never
 * returns. */
LEVY_CONTRACT_COLD _Noreturn void levy_contract_fail(uint32_t id);

/* Evaluates `cond` only when contract checking is active for the build mode;
 * compiles to `((void)0)` when disabled (`LEVY_CONTRACT_MODE_OFF`).
 * Note: for `LEVY_CONTRACT_MODE_REQUIRES`, the compiler only emits LEVY_CHECK
 * calls for preconditions and parameter refinements, omitting postconditions. */
#if LEVY_CONTRACT_MODE != LEVY_CONTRACT_MODE_OFF
#define LEVY_CHECK(id, cond) \
    do { \
        if (LEVY_CONTRACT_UNLIKELY(!(cond))) { \
            levy_contract_fail((uint32_t)(id)); \
        } \
    } while (0)
#else
#define LEVY_CHECK(id, cond) ((void)0)
#endif

/* ------------------------------------------------------------------ */
/* Snapshot helpers for `old(...)` expressions                        */
/* ------------------------------------------------------------------ */

/* The compiler emits snapshots strictly for subexpressions referenced inside
 * `old(...)` (e.g., capturing `arr.len` as an `int64_t` rather than copying
 * the backing array). These inline helpers preserve strict-aliasing safety. */

static inline int32_t  levy_snap_i32(int32_t v)   { return v; }
static inline uint32_t levy_snap_u32(uint32_t v)  { return v; }
static inline int64_t  levy_snap_i64(int64_t v)   { return v; }
static inline uint64_t levy_snap_u64(uint64_t v)  { return v; }
static inline size_t   levy_snap_usize(size_t v)  { return v; }
static inline float    levy_snap_f32(float v)     { return v; }
static inline double   levy_snap_f64(double v)    { return v; }
static inline bool     levy_snap_bool(bool v)     { return v; }
static inline int64_t  levy_snap_len(int64_t len) { return len; }

/* Snapshot a pointee value for `old(p)` / `old(*p)` where p: &T. */
static inline void levy_snap_bytes(void *dst, const void *src, size_t nbytes) {
    memcpy(dst, src, nbytes);
}
/* Alias with a name that reads better in generated code. */
static inline void levy_snap_read(void *dst, const void *src, size_t nbytes) {
    memcpy(dst, src, nbytes);
}

#ifdef __cplusplus
}
#endif

#endif /* LEVY_CONTRACT_H */

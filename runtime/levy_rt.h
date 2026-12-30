/*
 * levy_rt.h — Levy runtime core.
 *
 * The Levy compiler generates one C11 translation unit per program (and one per
 * thread_fn). This header declares the runtime interface that generated code
 * links against. Everything here must be portable C11: no undefined behavior,
 * no strict-aliasing traps (we use memcpy to load/store unaligned data), no
 * reliance on evaluation order beyond what the standard guarantees.
 *
 * Memory model: a program owns N data stacks. Each stack is a large virtual
 * address-space reservation with a bump pointer; pages are committed on touch.
 * The compiler computes N at compile time and emits it as a literal. The
 * runtime never allocates from a general heap except for thread queues.
 *
 * See RUNTIME_DESIGN.md for the full design and rationale.
 */

#ifndef LEVY_RT_H
#define LEVY_RT_H

#include <stddef.h>
#include <stdint.h>
#include <stdbool.h>
#include <stdarg.h>
#include <string.h>
#include <stdatomic.h>

#ifdef __cplusplus
extern "C" {
#endif

/* ------------------------------------------------------------------ */
/* Data stacks                                                         */
/* ------------------------------------------------------------------ */

/* A data stack is a large reservation + a bump pointer. Growth never moves
 * data, so references and slices into a stack stay valid for the life of the
 * data beneath them. The compiler assigns stack indices statically; the
 * runtime just carries the control blocks. */
typedef struct {
    unsigned char *top;  /* next free byte; grows upward toward the guard page */
    unsigned char *base; /* first byte of the reservation */
    size_t reserved;     /* size of the reservation in bytes */
    size_t mapped_len;   /* POSIX mmap length including guard page; 0 = malloc */
} levy_stack;

/* Program instance ("context"). The compiler emits exactly one of these per
 * program instance (global for main; per worker for thread programs). */
typedef struct {
    size_t n_stacks; /* number of data stacks, N; compile-time constant */
    levy_stack *stacks; /* control blocks; worker programs index via their base */
    size_t stack_reserve; /* bytes reserved per stack */
    void *globals;   /* program globals struct, one per instance */
    void *thread_arg; /* per-worker argument copy */
    size_t thread_arg_size;
    void *thread_globals_blob; /* non-fixed Flat globals snapshot (M14) */
    size_t thread_globals_blob_size;
    /* Multi-frame error return discriminant (LEVY_SPEC §0.2 C1, §6.2).
     * 0 = normal; otherwise the compile-time ID of the target frame of an
     * in-flight `bail ... to`. err_slot points at the target frame's storage
     * for the caught error value while a bail is in flight. */
    int err_target;
    void *err_slot;
    /* Linked stack of active target frames for recursive/nested `bail`. */
    struct levy_bail_frame *bail_frames;
} levy_ctx;

/* Reserve the address space for all N stacks of a context. Returns true on
 * success. Exhausted address space is fatal at startup. */
bool levy_ctx_init(levy_ctx *ctx, size_t n_stacks, size_t reserve_bytes);

/* Free a context: release reservations and queue storage. Workers still
 * running when main returns are killed by the OS at process exit. */
void levy_ctx_destroy(levy_ctx *ctx);

/* Commit a page of address space (Windows) or change its protection (POSIX)
 * so the guard-page fault handler can let allocation proceed. Internal. */
bool levy_stack_commit(levy_stack *s, size_t offset);

/* Abort helper for exhausted/small data stacks. */
void levy_stack_overflow_abort(const char *file, int line);
/* Abort/capture helper used by contract failures and assertion checks. */
_Noreturn void levy_abort_with_message(const char *msg);
/* Returns false when not inside a contained worker; otherwise captures the
 * message and longjmps to the worker's boundary (never returns). */
bool levy_try_contained_abort(const char *msg);
void levy_runtime_abort_text(const char *msg, const char *file, int line);
bool levy_stack_ensure(levy_ctx *ctx, size_t i);

/* Rewind stack `i` of `ctx` to `top`. Scope exit restores the watermark saved
 * at scope entry; this is the only "free" operation the language has. */
static inline void levy_stack_restore(levy_ctx *ctx, size_t i, unsigned char *top) {
    if (levy_stack_ensure(ctx, i)) ctx->stacks[i].top = top;
}

/* Align `size` up to a multiple of `align` (a power of two). Used before each
 * bump so a stack never returns misaligned storage for the next value. */
static inline size_t levy_align_up(size_t size, size_t align) {
    return (size + (align - 1)) & ~(align - 1);
}

unsigned char *levy_stack_top(levy_ctx *ctx, size_t i);
void *levy_stack_alloc(levy_ctx *ctx, size_t i, size_t size,
                       const char *file, int line);

/* Dynamic arrays (`[]T`, `[..]T`, `[+]T`, `[+-]T`).  Header layout is a
 * 32-byte packed aggregate: { void *data @0; int64_t len @8; int64_t cap @16;
 * int64_t stack_id @24 }.  Element storage is bump-allocated on the data stack
 * named by stack_id.  `mode`: 0 frozen, 1 grow, 2 grow-shrink, 3 bounded
 * runtime capacity. */
void levy_capacity_abort(const char *file, int line);
void levy_pop_empty_abort(const char *file, int line);
void levy_dyn_init(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                   int64_t cap, int mode, int64_t stack_id,
                   const char *file, int line);
void *levy_dyn_push(levy_ctx *ctx, unsigned char *hdr, const void *val,
                    size_t elem_size, int mode, const char *file, int line);
void levy_dyn_append(levy_ctx *ctx, unsigned char *hdr, const void *src,
                     int64_t src_len, size_t elem_size, int mode,
                     const char *file, int line);
/* Append `src_len` raw u8 bytes to a growable `[+]u8` header in one reserve. */
void levy_dyn_append_bytes(levy_ctx *ctx, unsigned char *hdr, const void *src,
                           int64_t src_len, const char *file, int line);
void levy_dyn_pop(levy_ctx *ctx, unsigned char *hdr, void *out,
                  size_t elem_size, int mode, const char *file, int line);
void levy_dyn_shrink(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                     int mode, int64_t new_len, const char *file, int line);
void levy_dyn_clear(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                    int mode);
int64_t levy_array_index_of(const unsigned char *data, int64_t len,
                            size_t elem_size, const void *ptr);
void levy_dyn_clone(levy_ctx *ctx, unsigned char *dst, int64_t dst_stack,
                    const unsigned char *src, size_t elem_size, int mode,
                    const char *file, int line);
void levy_dyn_reserve(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                      int64_t new_cap, int mode, const char *file, int line);

/* ------------------------------------------------------------------ */
/* Generational pools and handles (M13)                                */
/* ------------------------------------------------------------------ */

/* `Pool[T]` header layout is 40 packed bytes:
 * { void *base @0; int64_t len @8; uint32_t free_head @16; uint64_t pool_id
 *   @24; int64_t stack_idx @32 }. Slots live on the pool's data stack; each
 * slot has `gen` at offset 0 and the element payload at offset 4, with slot
 * stride `4 + max(elem_size, 4)`. `T@` is a 16-byte handle
 * `{ uint64_t pool_id @0; uint32_t index @8; uint32_t gen @12 }`. */
void levy_pool_init(unsigned char *pool, int64_t stack_id);
void levy_pool_alloc(levy_ctx *ctx, unsigned char *pool,
                     unsigned char *out_handle, const void *val,
                     size_t elem_size, const char *file, int line);
void *levy_pool_get(const unsigned char *pool, const unsigned char *handle,
                    size_t elem_size);
bool levy_pool_valid(const unsigned char *pool, const unsigned char *handle,
                     size_t elem_size);
void *levy_pool_index_checked(unsigned char *pool, const unsigned char *handle,
                              size_t elem_size, const char *file, int line);
bool levy_pool_free(unsigned char *pool, const unsigned char *handle,
                    size_t elem_size, bool abort_on_fail,
                    const char *file, int line);
void levy_pool_clear(unsigned char *pool, size_t elem_size);

/* ------------------------------------------------------------------ */
/* Slices                                                              */
/* ------------------------------------------------------------------ */

/* A slice is { data, element count }. ABI-stable with C's { void*, int64_t }.
 * For the C crossing rule, slice fields cross as their members. */
typedef struct {
    void *data;
    int64_t len; /* element count, never bytes */
} levy_slice;

/* ------------------------------------------------------------------ */
/* Runtime diagnostics                                                 */
/* ------------------------------------------------------------------ */

/* Abort the program (or, for a contained worker, end only that worker) with a
 * message. Does not return. msg is a Levy u8 slice. */
void levy_runtime_abort(levy_slice msg, const char *file, int line);

/* The bounds-check failure path. Generated code calls this instead of
 * duplicate inline checks; keeps the fast path a single compare. */
void levy_bounds_abort(const char *file, int line);

/* Overflow check hook, only compiled into debug builds. */
#if defined(LEVY_DEBUG)
#define LEVY_DBG_CHECK(cond) do { if (!(cond)) levy_bounds_abort(__FILE__, __LINE__); } while (0)
#else
#define LEVY_DBG_CHECK(cond) ((void)0)
#endif

/* ------------------------------------------------------------------ */
/* Long-distance error return: `bail ... to f`                         */
/* ------------------------------------------------------------------ */

/* Explicit discriminant propagation replaces the previous setjmp/longjmp
 * implementation (LEVY_SPEC §0.2 C1). Generated code uses ctx->err_target
 * (0 = none, otherwise the target frame ID) and ctx->err_slot (storage for
 * the caught value). Intermediate frames observe err_target != 0, run their
 * `defer` blocks in LIFO order and restore their stack watermarks. */
#define LEVY_ERR_NONE 0

typedef struct levy_bail_frame {
    int target_id;
    void *slot;
    size_t slot_size;
    struct levy_bail_frame *prev;
} levy_bail_frame;

static inline void levy_bail_push(levy_ctx *ctx, levy_bail_frame *f,
                                  int target_id, void *slot, size_t slot_size) {
    f->target_id = target_id;
    f->slot = slot;
    f->slot_size = slot_size;
    f->prev = ctx->bail_frames;
    ctx->bail_frames = f;
}

static inline void levy_bail_pop(levy_ctx *ctx) {
    if (ctx->bail_frames != NULL) ctx->bail_frames = ctx->bail_frames->prev;
}

void levy_bail_missing_abort(int target);

static inline void levy_err_bail(levy_ctx *ctx, int target,
                                 const void *val, size_t nbytes) {
    levy_bail_frame *f = ctx->bail_frames;
    while (f != NULL && f->target_id != target) f = f->prev;
    if (f == NULL) {
        levy_bail_missing_abort(target);
        return;
    }
    if (f->slot != NULL && val != NULL && nbytes > 0 && f->slot_size >= nbytes) {
        memcpy(f->slot, val, nbytes);
    }
    ctx->err_slot = f->slot;
    ctx->err_target = target;
}

/* ------------------------------------------------------------------ */
/* Threads and typed queues                                            */
/* ------------------------------------------------------------------ */

typedef int64_t levy_thread_id;

/* Spawn a worker. `fnptr` points at a per-thread-program entry generated by
 * the compiler; `stacks` is a fresh reservation of the worker program's N'
 * stacks; `arg` is a flat value copied in. Returns a unique, never-reused id,
 * or -1 on failure. */
levy_thread_id levy_thread_spawn(void (*fnptr)(levy_ctx *), void *arg, size_t arg_size);

/* Same, but an abort inside the worker ends only that worker; its message is
 * captured instead of printed. */
levy_thread_id levy_thread_spawn_contained(void (*fnptr)(levy_ctx *), void *arg, size_t arg_size);

/* Full spawn entry used by generated code: supplies the worker's stack count,
 * a flat argument copy, a snapshot of the spawning context's globals, and an
 * array of queue handles transferred to the worker (retained until the worker
 * exits, even on a contained abort). */
typedef struct levy_queue levy_queue;
typedef struct levy_qhandle {
    levy_queue *q;
    int kind; /* 0 = unified Queue, 1 = Sender, 2 = Receiver */
} levy_qhandle;

levy_thread_id levy_thread_spawn_full(void (*fnptr)(levy_ctx *), size_t n_stacks,
                                      const void *arg, size_t arg_size,
                                      const void *globals, size_t globals_size,
                                      const levy_qhandle *handles, size_t n_handles,
                                      bool contained);
/* Extended spawn used by generated code: `globals_blob` is an optional packed
 * snapshot of the worker's non-fixed Flat mutable globals. */
levy_thread_id levy_thread_spawn_full_ex(void (*fnptr)(levy_ctx *), size_t n_stacks,
                                         const void *arg, size_t arg_size,
                                         const void *globals, size_t globals_size,
                                         const void *globals_blob, size_t globals_blob_size,
                                         const levy_qhandle *handles, size_t n_handles,
                                         bool contained);

/* Block until worker `id` has ended and its storage is released. Returns true
 * for a normal exit, false for a contained worker that aborted. */
bool levy_thread_wait(levy_thread_id id);

/* Like levy_thread_wait, but appends the abort message to `msg_out` (a Levy
 * u8[>..]&) if this is the first wait that takes it. */
bool levy_thread_wait_msg(levy_thread_id id, void *msg_out);
/* Generated-code variant with the waiting context for stack-allocated growth. */
bool levy_thread_wait_msg_ex(levy_thread_id id, levy_ctx *ctx, void *msg_out);

void levy_thread_sleep_ms(int64_t ms);
int64_t levy_thread_hardware_threads(void);

/* A typed queue. The compiler uses one heap-allocated control block per queue;
 * the public handle is a pointer to this struct. `kind` is tracked by the
 * retain/release helpers rather than in the header. */
typedef struct levy_queue {
    _Atomic size_t rc;
    _Atomic size_t sender_refs;
    _Atomic size_t receiver_refs;
    size_t elem_size;
    size_t limit;    /* 0 = unbounded */
    void *impl;      /* heap-allocated mutex/condvar/ring buffer */
} levy_queue;

/* Create a queue with one unified handle (both sender and receiver role). */
levy_queue *levy_q_new(size_t elem_size, int64_t cap, const char *file, int line);
/* Create a queue whose ownership starts as a split (Sender, Receiver) pair. */
levy_queue *levy_q_new_split(size_t elem_size, int64_t cap, const char *file, int line);

/* Reference-count helpers. kind: 0 = unified Queue, 1 = Sender, 2 = Receiver. */
void levy_q_retain_kind(levy_queue *q, int kind);
void levy_q_release_kind(levy_queue *q, int kind);
static inline void levy_q_retain(levy_queue *q) { levy_q_retain_kind(q, 0); }
static inline void levy_q_release(levy_queue *q) { levy_q_release_kind(q, 0); }
void levy_q_close(levy_queue *q);

/* Put one element into `q` by copying from `item`. Never blocks: returns false
 * (and queues nothing) when the queue is full. */
bool levy_qput(levy_queue *q, const void *item);

/* Block until an element is available, then copy it into `item`. */
void levy_qget(levy_queue *q, void *item);

/* Non-blocking receive. Returns true and fills `item` if a value was queued. */
bool levy_qpoll(levy_queue *q, void *item);

/* Timeout receive, waiting at most `ms` milliseconds (0 = no wait). */
bool levy_qget_timeout(levy_queue *q, void *item, int64_t ms);

/* Variable-size message variants used for serialized non-fixed Flat values.
 * `levy_qput_bytes` copies `len` bytes into a freshly allocated queue entry.
 * The receive helpers transfer ownership of a malloc'd byte buffer to the
 * caller (free it after unpacking). */
bool levy_qput_bytes(levy_queue *q, const void *data, size_t len);
bool levy_qpoll_bytes(levy_queue *q, void **out_ptr, size_t *out_len);
void levy_qget_bytes(levy_queue *q, void **out_ptr, size_t *out_len);
bool levy_qget_timeout_bytes(levy_queue *q, void **out_ptr, size_t *out_len,
                             int64_t ms);

/* Set q's capacity to `n` elements. A levy never shrinks below the elements
 * it already holds. */
void levy_qlimit(levy_queue *q, size_t n);
int64_t levy_qlen(levy_queue *q);

/* ------------------------------------------------------------------ */
/* Minimal std-library runtime primitives (M16)                        */
/* ------------------------------------------------------------------ */

/* Raw byte I/O status codes: 0 = ok, 1 = NotFound, 2 = PermissionDenied,
 * 3 = IoFailure/InvalidUtf8. The Levy std::io wrappers map these to IoErr. */
int64_t levy_io_read_file(levy_ctx *ctx, levy_slice path, unsigned char *hdr,
                          const char *file, int line);
int64_t levy_io_write_file(levy_ctx *ctx, levy_slice path, levy_slice data,
                           const char *file, int line);
int64_t levy_io_append_file(levy_ctx *ctx, levy_slice path, levy_slice data,
                            const char *file, int line);
int64_t levy_io_read_line(levy_ctx *ctx, unsigned char *hdr,
                          const char *file, int line);
/* Parses a strict decimal float. Status: 0 ok, 1 Empty, 2 InvalidDigit, 3 Overflow. */
int64_t levy_str_parse_f64(levy_slice s, double *out, const char *file, int line);
/* Logical CPU count (>= 1). */
int64_t levy_hardware_threads(void);
/* Suspend the calling OS thread for at least `ms` milliseconds. */
void levy_sleep_ms(int64_t ms);

/* ------------------------------------------------------------------ */
/* Global initialization                                               */
/* ------------------------------------------------------------------ */

/* Runs global initializers in declaration order. Generated by the compiler as
 * a static-list trampoline. Called before levy_main. */
void levy_run_global_ctors(levy_ctx *ctx);

/* Generated entry: the Levy `main`. The C `main` wrapper (also generated)
 * builds the ctx, calls this, then destroys the ctx. */
extern int levy_main(levy_ctx *ctx, int argc, char **argv);

/* ------------------------------------------------------------------ */
/* Small utilities used by generated code                              */
/* ------------------------------------------------------------------ */

/* Unaligned loads/stores. The language is deliberately unaligned-friendly
 * (packed structs); memcpy is the only portable, strict-aliasing-safe way. */
static inline uint16_t levy_load16(const void *p) { uint16_t v; memcpy(&v, p, 2); return v; }
static inline uint32_t levy_load32(const void *p) { uint32_t v; memcpy(&v, p, 4); return v; }
static inline uint64_t levy_load64(const void *p) { uint64_t v; memcpy(&v, p, 8); return v; }
static inline void levy_store16(void *p, uint16_t v) { memcpy(p, &v, 2); }
static inline void levy_store32(void *p, uint32_t v) { memcpy(p, &v, 4); }
static inline void levy_store64(void *p, uint64_t v) { memcpy(p, &v, 8); }

/* Move `n` bytes without aliasing problems; used for slice copies. */
static inline void levy_memmove(void *d, const void *s, size_t n) { memmove(d, s, n); }

#ifdef __cplusplus
}
#endif

#endif /* LEVY_RT_H */

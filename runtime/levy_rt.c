/* levy_rt.c — portable C11 runtime for Levy generated programs.
 * Undefined behavior is avoided; unimplemented concurrency APIs are safe,
 * link-complete stubs that return failure rather than crashing. */
#if !defined(_DEFAULT_SOURCE)
#define _DEFAULT_SOURCE
#endif
#if !defined(_GNU_SOURCE)
#define _GNU_SOURCE
#endif
#include "levy_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <errno.h>
#include <time.h>
#if defined(__unix__) || defined(__APPLE__)
#include <sys/mman.h>
#include <unistd.h>
#define LEVY_HAVE_MMAP 1
#else
#define LEVY_HAVE_MMAP 0
#endif

static size_t levy_page_size(void) {
#if LEVY_HAVE_MMAP
    long ps = sysconf(_SC_PAGESIZE);
    if (ps > 0) return (size_t)ps;
#endif
    return 4096u;
}

static unsigned char *levy_stack_memory_new(size_t cap, size_t *mapped_len) {
    *mapped_len = 0;
#if LEVY_HAVE_MMAP
    size_t page = levy_page_size();
    size_t body = levy_align_up(cap == 0 ? 1 : cap, page);
    size_t total = body + page;
    void *p = mmap(NULL, total, PROT_READ | PROT_WRITE,
                   MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (p != MAP_FAILED) {
        unsigned char *base = (unsigned char *)p;
        if (mprotect(base + body, page, PROT_NONE) == 0) {
            *mapped_len = total;
            return base;
        }
        munmap(p, total);
    }
#endif
    return (unsigned char *)malloc(cap == 0 ? 1 : cap);
}

static void levy_stack_memory_free(levy_stack *s) {
    if (!s || !s->base) return;
#if LEVY_HAVE_MMAP
    if (s->mapped_len != 0) {
        munmap(s->base, s->mapped_len);
        s->base = NULL;
        s->top = NULL;
        s->reserved = 0;
        s->mapped_len = 0;
        return;
    }
#endif
    free(s->base);
    s->base = NULL;
    s->top = NULL;
    s->reserved = 0;
    s->mapped_len = 0;
}

bool levy_ctx_init(levy_ctx *ctx, size_t n_stacks, size_t reserve_bytes) {
    if (!ctx) return false;
    ctx->n_stacks = n_stacks;
    ctx->stack_reserve = reserve_bytes == 0 ? (16u * 1024u * 1024u) : reserve_bytes;
    ctx->err_target = LEVY_ERR_NONE;
    ctx->err_slot = NULL;
    ctx->bail_frames = NULL;
    ctx->globals = NULL;
    if (n_stacks == 0) {
        ctx->stacks = NULL;
        return true;
    }
    ctx->stacks = (levy_stack *)calloc(n_stacks, sizeof(levy_stack));
    if (!ctx->stacks) return false;
    for (size_t i = 0; i < n_stacks; i++) {
        size_t cap = ctx->stack_reserve;
        size_t mapped_len = 0;
        unsigned char *base = levy_stack_memory_new(cap, &mapped_len);
        if (!base) {
            for (size_t j = 0; j < i; j++) levy_stack_memory_free(&ctx->stacks[j]);
            free(ctx->stacks);
            ctx->stacks = NULL;
            return false;
        }
        ctx->stacks[i].base = base;
        ctx->stacks[i].top = base;
        ctx->stacks[i].reserved = cap;
        ctx->stacks[i].mapped_len = mapped_len;
    }
    return true;
}

bool levy_stack_ensure(levy_ctx *ctx, size_t i) {
    if (!ctx) return false;
    if (i >= ctx->n_stacks) {
        size_t old = ctx->n_stacks;
        size_t next = i + 1;
        levy_stack *ns = (levy_stack *)realloc(ctx->stacks, next * sizeof(levy_stack));
        if (!ns) return false;
        ctx->stacks = ns;
        memset(ctx->stacks + old, 0, (next - old) * sizeof(levy_stack));
        ctx->n_stacks = next;
    }
    levy_stack *s = &ctx->stacks[i];
    if (s->base == NULL) {
        size_t cap = ctx->stack_reserve == 0 ? (16u * 1024u * 1024u) : ctx->stack_reserve;
        size_t mapped_len = 0;
        s->base = levy_stack_memory_new(cap, &mapped_len);
        if (!s->base) return false;
        s->top = s->base;
        s->reserved = cap;
        s->mapped_len = mapped_len;
    }
    return true;
}

void levy_stack_overflow_abort(const char *file, int line) {
    static const unsigned char msg[] = "data stack overflow";
    levy_slice s;
    s.data = (void *)msg;
    s.len = (int64_t)(sizeof(msg) - 1);
    levy_runtime_abort(s, file, line);
}

unsigned char *levy_stack_top(levy_ctx *ctx, size_t i) {
    if (!levy_stack_ensure(ctx, i)) return NULL;
    return ctx->stacks[i].top;
}

void *levy_stack_alloc(levy_ctx *ctx, size_t i, size_t size,
                       const char *file, int line) {
    if (!levy_stack_ensure(ctx, i)) levy_stack_overflow_abort(file, line);
    levy_stack *s = &ctx->stacks[i];
    size_t need = levy_align_up(size, 1);
    size_t used = (size_t)(s->top - s->base);
    if (need > s->reserved || used > s->reserved - need) {
        levy_stack_overflow_abort(file, line);
    }
    void *p = s->top;
    s->top += need;
    return p;
}


/* ------------------------------------------------------------------ */
/* Dynamic arrays                                                      */
/* ------------------------------------------------------------------ */

#define LEVY_DYN_GROW 1
#define LEVY_DYN_GROWSHRINK 2
#define LEVY_DYN_BOUNDED 3

static inline void levy_dyn_set_data(unsigned char *h, void *p) { levy_store64(h + 0, (uint64_t)(uintptr_t)p); }
static inline void *levy_dyn_data(const unsigned char *h) { return (void *)(uintptr_t)levy_load64(h + 0); }
static inline void levy_dyn_set_len(unsigned char *h, int64_t v) { levy_store64(h + 8, (uint64_t)v); }
static inline int64_t levy_dyn_len(const unsigned char *h) { return (int64_t)levy_load64(h + 8); }
static inline void levy_dyn_set_cap(unsigned char *h, int64_t v) { levy_store64(h + 16, (uint64_t)v); }
static inline int64_t levy_dyn_cap(const unsigned char *h) { return (int64_t)levy_load64(h + 16); }
static inline void levy_dyn_set_stack(unsigned char *h, int64_t v) { levy_store64(h + 24, (uint64_t)v); }
static inline int64_t levy_dyn_stack(const unsigned char *h) { return (int64_t)levy_load64(h + 24); }

void levy_capacity_abort(const char *file, int line) {
    static const unsigned char msg[] = "array capacity overflow";
    levy_slice s; s.data = (void *)msg; s.len = (int64_t)(sizeof(msg) - 1);
    levy_runtime_abort(s, file, line);
}

void levy_pop_empty_abort(const char *file, int line) {
    static const unsigned char msg[] = "pop from empty array";
    levy_slice s; s.data = (void *)msg; s.len = (int64_t)(sizeof(msg) - 1);
    levy_runtime_abort(s, file, line);
}

void levy_dyn_init(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                   int64_t cap, int mode, int64_t stack_id,
                   const char *file, int line) {
    (void)mode;
    levy_dyn_set_data(hdr, NULL);
    levy_dyn_set_len(hdr, 0);
    levy_dyn_set_cap(hdr, cap);
    levy_dyn_set_stack(hdr, stack_id);
    if (cap > 0 && elem_size > 0) {
        if (stack_id < 0) levy_stack_overflow_abort(file, line);
        void *p = levy_stack_alloc(ctx, (size_t)stack_id, (size_t)cap * elem_size, file, line);
        levy_dyn_set_data(hdr, p);
    }
}

void *levy_dyn_push(levy_ctx *ctx, unsigned char *hdr, const void *val,
                    size_t elem_size, int mode, const char *file, int line) {
    int64_t len = levy_dyn_len(hdr);
    int64_t cap = levy_dyn_cap(hdr);
    unsigned char *data = (unsigned char *)levy_dyn_data(hdr);
    int64_t stack_id = levy_dyn_stack(hdr);
    unsigned char *slot;
    if (mode == LEVY_DYN_BOUNDED || mode == 0) {
        if (len >= cap) levy_capacity_abort(file, line);
        slot = data + (size_t)len * elem_size;
        levy_dyn_set_len(hdr, len + 1);
    } else {
        if (len >= cap) {
            if (stack_id < 0) levy_stack_overflow_abort(file, line);
            if (!levy_stack_ensure(ctx, (size_t)stack_id)) levy_stack_overflow_abort(file, line);
            levy_stack *st = &ctx->stacks[(size_t)stack_id];
            if (data == NULL) {
                slot = (unsigned char *)levy_stack_alloc(ctx, (size_t)stack_id, elem_size, file, line);
                levy_dyn_set_data(hdr, slot);
            } else if (data + (size_t)cap * elem_size == st->top) {
                slot = (unsigned char *)levy_stack_alloc(ctx, (size_t)stack_id, elem_size, file, line);
            } else {
                /* Nested resizable value sharing a stack: grow a fresh
                 * contiguous block and copy the old elements. */
                size_t nbytes = (size_t)(cap + 1) * elem_size;
                unsigned char *nd = (unsigned char *)levy_stack_alloc(ctx, (size_t)stack_id, nbytes, file, line);
                if (cap > 0 && elem_size > 0) memcpy(nd, data, (size_t)cap * elem_size);
                levy_dyn_set_data(hdr, nd);
                data = nd;
                slot = nd + (size_t)cap * elem_size;
            }
            data = (unsigned char *)levy_dyn_data(hdr);
            levy_dyn_set_cap(hdr, cap + 1);
        } else {
            slot = data + (size_t)len * elem_size;
        }
        levy_dyn_set_len(hdr, len + 1);
    }
    if (elem_size > 0 && val != NULL) memcpy(slot, val, elem_size);
    return slot;
}

void levy_dyn_append(levy_ctx *ctx, unsigned char *hdr, const void *src,
                     int64_t src_len, size_t elem_size, int mode,
                     const char *file, int line) {
    int64_t len = levy_dyn_len(hdr);
    int64_t cap = levy_dyn_cap(hdr);
    if ((mode == LEVY_DYN_BOUNDED || mode == 0) && src_len > 0 && len > cap - src_len) {
        levy_capacity_abort(file, line);
    }
    const unsigned char *sp = (const unsigned char *)src;
    for (int64_t i = 0; i < src_len; i++) {
        levy_dyn_push(ctx, hdr, sp + (size_t)i * elem_size, elem_size, mode, file, line);
    }
}

void levy_dyn_append_bytes(levy_ctx *ctx, unsigned char *hdr, const void *src,
                           int64_t src_len, const char *file, int line) {
    if (!hdr || src_len <= 0 || src == NULL) return;
    int64_t len = levy_dyn_len(hdr);
    if (src_len > INT64_MAX - len) levy_capacity_abort(file, line);
    int64_t new_len = len + src_len;
    levy_dyn_reserve(ctx, hdr, 1u, new_len, LEVY_DYN_GROW, file, line);
    unsigned char *data = (unsigned char *)levy_dyn_data(hdr);
    if (!data) levy_capacity_abort(file, line);
    memcpy(data + (size_t)len, src, (size_t)src_len);
    levy_dyn_set_len(hdr, new_len);
}

void levy_dyn_pop(levy_ctx *ctx, unsigned char *hdr, void *out,
                  size_t elem_size, int mode, const char *file, int line) {
    int64_t len = levy_dyn_len(hdr);
    if (len <= 0) levy_pop_empty_abort(file, line);
    unsigned char *data = (unsigned char *)levy_dyn_data(hdr);
    int64_t nlen = len - 1;
    if (out != NULL && elem_size > 0) memcpy(out, data + (size_t)nlen * elem_size, elem_size);
    levy_dyn_set_len(hdr, nlen);
    if (mode == LEVY_DYN_GROW || mode == LEVY_DYN_GROWSHRINK) {
        int64_t stack_id = levy_dyn_stack(hdr);
        int64_t cap = levy_dyn_cap(hdr);
        if (stack_id >= 0 && levy_stack_ensure(ctx, (size_t)stack_id)) {
            levy_stack *st = &ctx->stacks[(size_t)stack_id];
            if (data != NULL && data + (size_t)cap * elem_size == st->top) {
                levy_stack_restore(ctx, (size_t)stack_id, data + (size_t)nlen * elem_size);
                levy_dyn_set_cap(hdr, nlen);
            }
        }
    }
}

void levy_dyn_shrink(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                     int mode, int64_t new_len, const char *file, int line) {
    int64_t len = levy_dyn_len(hdr);
    if (new_len < 0 || new_len > len) levy_bounds_abort(file, line);
    levy_dyn_set_len(hdr, new_len);
    if (mode == LEVY_DYN_GROW || mode == LEVY_DYN_GROWSHRINK) {
        int64_t stack_id = levy_dyn_stack(hdr);
        unsigned char *data = (unsigned char *)levy_dyn_data(hdr);
        if (stack_id >= 0 && levy_stack_ensure(ctx, (size_t)stack_id)) {
            levy_stack *st = &ctx->stacks[(size_t)stack_id];
            int64_t cap = levy_dyn_cap(hdr);
            if (data != NULL && data + (size_t)cap * elem_size == st->top) {
                levy_stack_restore(ctx, (size_t)stack_id, data + (size_t)new_len * elem_size);
                levy_dyn_set_cap(hdr, new_len);
            }
        }
    }
}

int64_t levy_array_index_of(const unsigned char *data, int64_t len,
                            size_t elem_size, const void *ptr) {
    if (!data || !ptr || elem_size == 0 || len <= 0) return -1;
    const unsigned char *p = (const unsigned char *)ptr;
    if (p < data) return -1;
    size_t off = (size_t)(p - data);
    if (off % elem_size != 0) return -1;
    int64_t idx = (int64_t)(off / elem_size);
    if (idx < 0 || idx >= len) return -1;
    return idx;
}

void levy_dyn_clear(levy_ctx *ctx, unsigned char *hdr, size_t elem_size, int mode) {
    levy_dyn_shrink(ctx, hdr, elem_size, mode, 0, "<generated>", 0);
}

void levy_dyn_reserve(levy_ctx *ctx, unsigned char *hdr, size_t elem_size,
                      int64_t new_cap, int mode, const char *file, int line) {
    if (new_cap < 0) levy_capacity_abort(file, line);
    int64_t cap = levy_dyn_cap(hdr);
    if (new_cap <= cap) return;
    if (mode != LEVY_DYN_GROW && mode != LEVY_DYN_GROWSHRINK) return;
    int64_t stack_id = levy_dyn_stack(hdr);
    if (stack_id < 0) levy_stack_overflow_abort(file, line);
    if (!levy_stack_ensure(ctx, (size_t)stack_id)) levy_stack_overflow_abort(file, line);
    levy_stack *st = &ctx->stacks[(size_t)stack_id];
    unsigned char *data = (unsigned char *)levy_dyn_data(hdr);
    if (data == NULL) {
        void *p = levy_stack_alloc(ctx, (size_t)stack_id,
                                   (size_t)new_cap * elem_size, file, line);
        levy_dyn_set_data(hdr, p);
    } else if (data + (size_t)cap * elem_size == st->top) {
        size_t extra = (size_t)(new_cap - cap) * elem_size;
        (void)levy_stack_alloc(ctx, (size_t)stack_id, extra, file, line);
    } else {
        /* Not contiguous at the stack top: relocate the live elements into a
         * fresh contiguous block sized for the new capacity. */
        unsigned char *nd = (unsigned char *)levy_stack_alloc(
            ctx, (size_t)stack_id, (size_t)new_cap * elem_size, file, line);
        int64_t len = levy_dyn_len(hdr);
        if (len > 0 && elem_size > 0) memcpy(nd, data, (size_t)len * elem_size);
        levy_dyn_set_data(hdr, nd);
    }
    levy_dyn_set_cap(hdr, new_cap);
}

void levy_dyn_clone(levy_ctx *ctx, unsigned char *dst, int64_t dst_stack,
                    const unsigned char *src, size_t elem_size, int mode,
                    const char *file, int line) {
    int64_t slen = levy_dyn_len(src);
    const unsigned char *sdata = (const unsigned char *)levy_dyn_data(src);
    levy_dyn_init(ctx, dst, elem_size, slen, mode, dst_stack, file, line);
    unsigned char *ddata = (unsigned char *)levy_dyn_data(dst);
    if (slen > 0 && elem_size > 0 && sdata != NULL && ddata != NULL) {
        memcpy(ddata, sdata, (size_t)slen * elem_size);
    }
    levy_dyn_set_len(dst, slen);
}

void levy_ctx_destroy(levy_ctx *ctx) {
    if (!ctx) return;
    if (ctx->stacks) {
        for (size_t i = 0; i < ctx->n_stacks; i++) {
            levy_stack_memory_free(&ctx->stacks[i]);
        }
        free(ctx->stacks);
    }
    ctx->stacks = NULL;
    ctx->n_stacks = 0;
}

bool levy_stack_commit(levy_stack *s, size_t offset) {
    if (!s) return false;
    return offset <= s->reserved;
}

void levy_runtime_abort(levy_slice msg, const char *file, int line) {
    const char *f = file ? file : "<unknown>";
    const long long ln = (long long)line;
    fputs("levy runtime error at ", stderr);
    fputs(f, stderr);
    fprintf(stderr, ":%lld: ", ln);
    if (msg.data && msg.len > 0) {
        size_t n = (size_t)msg.len;
        if (n > 4096u) n = 4096u;
        (void)fwrite(msg.data, 1, n, stderr);
    } else {
        fputs("abort", stderr);
    }
    fputc('\n', stderr);
    fflush(stderr);
    exit(1);
}

void levy_bounds_abort(const char *file, int line) {
    static const unsigned char msg[] = "out-of-bounds access";
    levy_slice s;
    s.data = (void *)msg;
    s.len = (int64_t)(sizeof(msg) - 1);
    levy_runtime_abort(s, file, line);
}

/* ------------------------------------------------------------------ */
/* Thread / queue stubs (full semantics land in M14).                  */
/* ------------------------------------------------------------------ */

levy_thread_id levy_thread_spawn(void (*fnptr)(levy_ctx *), void *arg, size_t arg_size) {
    (void)fnptr; (void)arg; (void)arg_size;
    return -1;
}

levy_thread_id levy_thread_spawn_contained(void (*fnptr)(levy_ctx *), void *arg, size_t arg_size) {
    (void)fnptr; (void)arg; (void)arg_size;
    return -1;
}

bool levy_thread_wait(levy_thread_id id) {
    (void)id;
    return false;
}

bool levy_thread_wait_msg(levy_thread_id id, void *msg_out) {
    (void)id; (void)msg_out;
    return false;
}

bool levy_qput(levy_queue *q, const void *item) {
    if (!q || !item || q->elem_size == 0) return false;
    if (q->cap != 0 && q->count >= q->cap) return false;
    if (q->data == NULL || (q->cap != 0 && q->count >= q->cap)) {
        size_t new_cap = q->cap == 0 ? (q->count == 0 ? 16u : q->count * 2u) : q->cap;
        if (new_cap < 16u) new_cap = 16u;
        unsigned char *nd = (unsigned char *)realloc(q->data, new_cap * q->elem_size);
        if (!nd) return false;
        q->data = nd;
        q->cap = new_cap;
    }
    size_t idx = q->count == 0 ? 0u : (q->tail + 1u) % q->cap;
    if (q->count == 0) idx = 0;
    memcpy(q->data + idx * q->elem_size, item, q->elem_size);
    q->tail = idx;
    if (q->count == 0) q->head = idx;
    q->count++;
    return true;
}

bool levy_qpoll(levy_queue *q, void *item) {
    if (!q || !item || !q->data || q->count == 0 || q->elem_size == 0) return false;
    memcpy(item, q->data + q->head * q->elem_size, q->elem_size);
    if (q->count > 0) {
        q->count--;
        if (q->count > 0) q->head = (q->head + 1u) % q->cap;
    }
    return true;
}

void levy_qget(levy_queue *q, void *item) {
    if (!q || !item) return;
    while (!levy_qpoll(q, item)) {
        /* No blocking wait in M5 stub; clear destination and return. */
        memset(item, 0, q->elem_size);
        return;
    }
}

bool levy_qget_timeout(levy_queue *q, void *item, int64_t ms) {
    (void)ms;
    return levy_qpoll(q, item);
}

void levy_qlimit(levy_queue *q, size_t n) {
    if (!q) return;
    if (n != 0 && n < q->count) n = q->count;
    q->cap = n;
}

void levy_run_global_ctors(levy_ctx *ctx) {
    (void)ctx;
}


void levy_bail_missing_abort(int target) {
    fprintf(stderr, "levy runtime error: uncaught bail target %d\n", target);
    abort();
}

/* ------------------------------------------------------------------ */
/* Minimal std-library runtime primitives (M16)                        */
/* ------------------------------------------------------------------ */

static int64_t levy_io_status_from_errno(int e) {
    if (e == ENOENT) return 1;
    if (e == EACCES || e == EPERM) return 2;
    return 3;
}

static char *levy_slice_to_cstr(levy_slice s) {
    if (s.len < 0) return NULL;
    size_t n = (size_t)s.len;
    char *buf = (char *)malloc(n + 1u);
    if (!buf) return NULL;
    if (n > 0 && s.data != NULL) memcpy(buf, s.data, n);
    buf[n] = '\0';
    return buf;
}

int64_t levy_io_read_file(levy_ctx *ctx, levy_slice path, unsigned char *hdr,
                          const char *file, int line) {
    if (!hdr) return 3;
    char *p = levy_slice_to_cstr(path);
    if (!p) return 3;
    FILE *f = fopen(p, "rb");
    if (!f) {
        int64_t st = levy_io_status_from_errno(errno);
        free(p);
        return st;
    }
    free(p);
    unsigned char chunk[4096];
    for (;;) {
        size_t got = fread(chunk, 1, sizeof chunk, f);
        if (got > 0) levy_dyn_append_bytes(ctx, hdr, chunk, (int64_t)got, file, line);
        if (got < sizeof chunk) {
            if (ferror(f)) {
                (void)fclose(f);
                return 3;
            }
            break;
        }
    }
    if (fclose(f) != 0) return 3;
    return 0;
}

int64_t levy_io_write_file(levy_ctx *ctx, levy_slice path, levy_slice data,
                           const char *file, int line) {
    (void)ctx; (void)file; (void)line;
    char *p = levy_slice_to_cstr(path);
    if (!p) return 3;
    FILE *f = fopen(p, "wb");
    if (!f) {
        int64_t st = levy_io_status_from_errno(errno);
        free(p);
        return st;
    }
    free(p);
    if (data.len > 0 && data.data != NULL) {
        size_t n = (size_t)data.len;
        if (fwrite(data.data, 1, n, f) != n) {
            (void)fclose(f);
            return 3;
        }
    }
    if (fclose(f) != 0) return 3;
    return 0;
}

int64_t levy_io_append_file(levy_ctx *ctx, levy_slice path, levy_slice data,
                            const char *file, int line) {
    (void)ctx; (void)file; (void)line;
    char *p = levy_slice_to_cstr(path);
    if (!p) return 3;
    FILE *f = fopen(p, "ab");
    if (!f) {
        int64_t st = levy_io_status_from_errno(errno);
        free(p);
        return st;
    }
    free(p);
    if (data.len > 0 && data.data != NULL) {
        size_t n = (size_t)data.len;
        if (fwrite(data.data, 1, n, f) != n) {
            (void)fclose(f);
            return 3;
        }
    }
    if (fclose(f) != 0) return 3;
    return 0;
}

int64_t levy_io_read_line(levy_ctx *ctx, unsigned char *hdr,
                          const char *file, int line) {
    if (!hdr) return 3;
    int c = fgetc(stdin);
    if (c == EOF) {
        if (ferror(stdin)) return 3;
        return 0;
    }
    while (c != EOF && c != '\n') {
        unsigned char b = (unsigned char)c;
        levy_dyn_append_bytes(ctx, hdr, &b, 1, file, line);
        c = fgetc(stdin);
    }
    if (c == EOF && ferror(stdin)) return 3;
    return 0;
}

int64_t levy_str_parse_f64(levy_slice s, double *out, const char *file, int line) {
    (void)file; (void)line;
    if (!out) return 2;
    if (s.len <= 0) return 1;
    if (s.data == NULL) return 2;
    const unsigned char *d = (const unsigned char *)s.data;
    size_t n = (size_t)s.len;
    size_t i = 0;
    if (i < n && (d[i] == '+' || d[i] == '-')) i++;
    size_t mant_digits = 0;
    while (i < n && d[i] >= '0' && d[i] <= '9') { i++; mant_digits++; }
    if (i < n && d[i] == '.') {
        i++;
        while (i < n && d[i] >= '0' && d[i] <= '9') { i++; mant_digits++; }
    }
    if (mant_digits == 0) return 2;
    if (i < n && (d[i] == 'e' || d[i] == 'E')) {
        i++;
        if (i < n && (d[i] == '+' || d[i] == '-')) i++;
        size_t exp_digits = 0;
        while (i < n && d[i] >= '0' && d[i] <= '9') { i++; exp_digits++; }
        if (exp_digits == 0) return 2;
    }
    if (i != n) return 2;
    char *buf = levy_slice_to_cstr(s);
    if (!buf) return 3;
    errno = 0;
    char *end = NULL;
    double v = strtod(buf, &end);
    int e = errno;
    int ok = (end == buf + n);
    free(buf);
    if (!ok) return 2;
    if (e == ERANGE) return 3;
    *out = v;
    return 0;
}

int64_t levy_hardware_threads(void) {
#if defined(__unix__) || defined(__APPLE__)
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    if (n > 0) return (int64_t)n;
#endif
    return 1;
}

void levy_sleep_ms(int64_t ms) {
    if (ms <= 0) return;
#if defined(__unix__) || defined(__APPLE__)
    struct timespec req;
    req.tv_sec = (time_t)(ms / 1000);
    req.tv_nsec = (long)((ms % 1000) * 1000000);
    while (nanosleep(&req, &req) != 0 && errno == EINTR) {}
#else
    (void)ms;
#endif
}

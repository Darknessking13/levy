/* levy_rt.c — portable C11 runtime for Levy generated programs.
 * Undefined behavior is avoided; queues use a mutex/condvar ring buffer and
 * threads use a pthreads/Windows backend with per-worker levy_ctx instances. */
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
#include <setjmp.h>
#include <errno.h>
#include <ctype.h>
#if defined(_WIN32)
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <pthread.h>
#include <time.h>
#endif
#if defined(_MSC_VER)
#define LEVY_TLS __declspec(thread)
#else
#define LEVY_TLS _Thread_local
#endif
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
    ctx->thread_arg = NULL;
    ctx->thread_arg_size = 0;
    ctx->thread_globals_blob = NULL;
    ctx->thread_globals_blob_size = 0;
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

/* ------------------------------------------------------------------ */
/* Generational pools and handles (M13)                                */
/* ------------------------------------------------------------------ */

static uint64_t levy_next_pool_id = 0;

static inline size_t levy_pool_slot_size(size_t elem_size) {
    size_t body = elem_size < 4u ? 4u : elem_size;
    return 4u + body;
}

static inline void *levy_pool_base(const unsigned char *p) {
    return (void *)(uintptr_t)levy_load64(p + 0);
}
static inline void levy_pool_set_base(unsigned char *p, void *b) {
    levy_store64(p + 0, (uint64_t)(uintptr_t)b);
}
static inline int64_t levy_pool_len(const unsigned char *p) {
    return (int64_t)levy_load64(p + 8);
}
static inline void levy_pool_set_len(unsigned char *p, int64_t v) {
    levy_store64(p + 8, (uint64_t)v);
}
static inline uint32_t levy_pool_free_head(const unsigned char *p) {
    return levy_load32(p + 16);
}
static inline void levy_pool_set_free_head(unsigned char *p, uint32_t v) {
    levy_store32(p + 16, v);
}
static inline uint64_t levy_pool_id(const unsigned char *p) {
    return levy_load64(p + 24);
}
static inline void levy_pool_set_id(unsigned char *p, uint64_t v) {
    levy_store64(p + 24, v);
}
static inline int64_t levy_pool_stack_id(const unsigned char *p) {
    return (int64_t)levy_load64(p + 32);
}
static inline void levy_pool_set_stack_id(unsigned char *p, int64_t v) {
    levy_store64(p + 32, (uint64_t)v);
}

static void levy_pool_stale_abort(const char *file, int line) {
    static const unsigned char msg[] = "stale or mismatched pool handle";
    levy_slice s;
    s.data = (void *)msg;
    s.len = (int64_t)(sizeof(msg) - 1);
    levy_runtime_abort(s, file, line);
}

void levy_pool_init(unsigned char *pool, int64_t stack_id) {
    levy_next_pool_id++;
    if (levy_next_pool_id == 0) levy_next_pool_id++;
    levy_pool_set_base(pool, NULL);
    levy_pool_set_len(pool, 0);
    levy_pool_set_free_head(pool, UINT32_MAX);
    levy_pool_set_id(pool, levy_next_pool_id);
    levy_pool_set_stack_id(pool, stack_id);
}

static bool levy_pool_slot_for(const unsigned char *pool,
                               const unsigned char *handle,
                               size_t elem_size,
                               unsigned char **out_slot) {
    if (!pool || !handle) return false;
    uint64_t h_pool = levy_load64(handle + 0);
    uint32_t h_index = levy_load32(handle + 8);
    uint32_t h_gen = levy_load32(handle + 12);
    if (h_gen == 0u || (h_gen & 1u) == 0u) return false;
    if (h_pool == 0u || h_pool != levy_pool_id(pool)) return false;
    int64_t len = levy_pool_len(pool);
    if (len < 0 || (uint64_t)h_index >= (uint64_t)len) return false;
    unsigned char *base = (unsigned char *)levy_pool_base(pool);
    if (!base) return false;
    size_t stride = levy_pool_slot_size(elem_size);
    unsigned char *slot = base + (size_t)h_index * stride;
    if (levy_load32(slot + 0) != h_gen) return false;
    if (out_slot) *out_slot = slot;
    return true;
}

void levy_pool_alloc(levy_ctx *ctx, unsigned char *pool,
                     unsigned char *out_handle, const void *val,
                     size_t elem_size, const char *file, int line) {
    size_t stride = levy_pool_slot_size(elem_size);
    uint64_t pool_id = levy_pool_id(pool);
    unsigned char *slot = NULL;
    uint32_t idx = 0;
    uint32_t new_gen = 0;
    uint32_t free_head = levy_pool_free_head(pool);
    if (free_head != UINT32_MAX) {
        int64_t len = levy_pool_len(pool);
        unsigned char *base = (unsigned char *)levy_pool_base(pool);
        if (!base || (int64_t)free_head >= len) levy_pool_stale_abort(file, line);
        idx = free_head;
        slot = base + (size_t)idx * stride;
        uint32_t old_gen = levy_load32(slot + 0);
        if (old_gen == 0u || (old_gen & 1u) != 0u || old_gen >= 0xFFFFFFFEu) {
            levy_pool_stale_abort(file, line);
        }
        uint32_t next_free = levy_load32(slot + 4);
        levy_pool_set_free_head(pool, next_free);
        new_gen = old_gen + 1u;
        levy_store32(slot + 0, new_gen);
    } else {
        int64_t len = levy_pool_len(pool);
        if (len < 0 || len >= (int64_t)UINT32_MAX) levy_capacity_abort(file, line);
        int64_t stack_id = levy_pool_stack_id(pool);
        if (stack_id < 0) levy_stack_overflow_abort(file, line);
        if (!levy_stack_ensure(ctx, (size_t)stack_id)) levy_stack_overflow_abort(file, line);
        levy_stack *st = &ctx->stacks[(size_t)stack_id];
        unsigned char *base = (unsigned char *)levy_pool_base(pool);
        unsigned char *nd = base;
        if (base == NULL) {
            nd = (unsigned char *)levy_stack_alloc(ctx, (size_t)stack_id, stride, file, line);
            levy_pool_set_base(pool, nd);
        } else if (base + (size_t)len * stride == st->top) {
            (void)levy_stack_alloc(ctx, (size_t)stack_id, stride, file, line);
            nd = base;
        } else {
            size_t total = (size_t)(len + 1) * stride;
            nd = (unsigned char *)levy_stack_alloc(ctx, (size_t)stack_id, total, file, line);
            if (len > 0) memcpy(nd, base, (size_t)len * stride);
            levy_pool_set_base(pool, nd);
        }
        slot = nd + (size_t)len * stride;
        idx = (uint32_t)len;
        new_gen = 1u;
        levy_store32(slot + 0, new_gen);
        levy_pool_set_len(pool, len + 1);
    }
    if (elem_size > 0 && val != NULL) memcpy(slot + 4, val, elem_size);
    levy_store64(out_handle + 0, pool_id);
    levy_store32(out_handle + 8, idx);
    levy_store32(out_handle + 12, new_gen);
}

void *levy_pool_get(const unsigned char *pool, const unsigned char *handle,
                    size_t elem_size) {
    unsigned char *slot = NULL;
    if (!levy_pool_slot_for(pool, handle, elem_size, &slot)) return NULL;
    return (void *)(slot + 4);
}

bool levy_pool_valid(const unsigned char *pool, const unsigned char *handle,
                     size_t elem_size) {
    return levy_pool_slot_for(pool, handle, elem_size, NULL);
}

void *levy_pool_index_checked(unsigned char *pool, const unsigned char *handle,
                              size_t elem_size, const char *file, int line) {
    unsigned char *slot = NULL;
    if (!levy_pool_slot_for(pool, handle, elem_size, &slot)) {
        levy_pool_stale_abort(file, line);
    }
    return (void *)(slot + 4);
}

bool levy_pool_free(unsigned char *pool, const unsigned char *handle,
                    size_t elem_size, bool abort_on_fail,
                    const char *file, int line) {
    unsigned char *slot = NULL;
    if (!levy_pool_slot_for(pool, handle, elem_size, &slot)) {
        if (abort_on_fail) levy_pool_stale_abort(file, line);
        return false;
    }
    uint32_t old_gen = levy_load32(slot + 0);
    uint32_t new_gen = old_gen + 1u;
    if (new_gen == 0u) new_gen = 0xFFFFFFFEu;
    levy_store32(slot + 0, new_gen);
    if (new_gen >= 0xFFFFFFFEu) return true;
    uint32_t free_head = levy_pool_free_head(pool);
    levy_store32(slot + 4, free_head);
    levy_pool_set_free_head(pool, (uint32_t)((const unsigned char *)slot - (const unsigned char *)levy_pool_base(pool)) / levy_pool_slot_size(elem_size));
    return true;
}

void levy_pool_clear(unsigned char *pool, size_t elem_size) {
    levy_pool_set_free_head(pool, UINT32_MAX);
    int64_t len = levy_pool_len(pool);
    unsigned char *base = (unsigned char *)levy_pool_base(pool);
    if (!base || len <= 0) return;
    size_t stride = levy_pool_slot_size(elem_size);
    uint32_t head = UINT32_MAX;
    for (int64_t i = len; i > 0; i--) {
        uint32_t idx = (uint32_t)(i - 1);
        unsigned char *slot = base + (size_t)idx * stride;
        uint32_t gen = levy_load32(slot + 0);
        if ((gen & 1u) != 0u) {
            if (gen >= 0xFFFFFFFEu) continue;
            gen += 1u;
            levy_store32(slot + 0, gen);
        }
        if (gen >= 0xFFFFFFFEu) continue;
        levy_store32(slot + 4, head);
        head = idx;
    }
    levy_pool_set_free_head(pool, head);
}

void levy_ctx_destroy(levy_ctx *ctx) {
    if (!ctx) return;
    if (ctx->stacks) {
        for (size_t i = 0; i < ctx->n_stacks; i++) {
            levy_stack_memory_free(&ctx->stacks[i]);
        }
        free(ctx->stacks);
    }
    free(ctx->globals);
    free(ctx->thread_arg);
    free(ctx->thread_globals_blob);
    ctx->globals = NULL;
    ctx->thread_arg = NULL;
    ctx->thread_arg_size = 0;
    ctx->thread_globals_blob = NULL;
    ctx->thread_globals_blob_size = 0;
    ctx->stacks = NULL;
    ctx->n_stacks = 0;
}

bool levy_stack_commit(levy_stack *s, size_t offset) {
    if (!s) return false;
    return offset <= s->reserved;
}

#define LEVY_ABORT_MSG_MAX 4096
typedef struct {
    int active;
    jmp_buf env;
    char msg[LEVY_ABORT_MSG_MAX];
} levy_contained_tls;

static LEVY_TLS levy_contained_tls *levy_tls_contained = NULL;
static LEVY_TLS int64_t levy_tls_current_id = 0;

bool levy_try_contained_abort(const char *msg) {
    levy_contained_tls *tls = levy_tls_contained;
    if (tls != NULL && tls->active) {
        const char *src = msg ? msg : "aborted";
        size_t n = strlen(src);
        if (n >= sizeof(tls->msg)) n = sizeof(tls->msg) - 1u;
        memcpy(tls->msg, src, n);
        tls->msg[n] = '\0';
        longjmp(tls->env, 1);
    }
    return false;
}

void levy_runtime_abort(levy_slice msg, const char *file, int line) {
    const char *f = file ? file : "<unknown>";
    const long long ln = (long long)line;
    char buf[LEVY_ABORT_MSG_MAX];
    int n = snprintf(buf, sizeof buf, "levy runtime error at %s:%lld: ", f, ln);
    if (n < 0) n = 0;
    size_t pos = (size_t)n < sizeof buf ? (size_t)n : sizeof buf - 1u;
    if (msg.data && msg.len > 0) {
        size_t m = (size_t)msg.len;
        size_t avail = sizeof(buf) - 1u - pos;
        if (m > avail) m = avail;
        memcpy(buf + pos, msg.data, m);
        pos += m;
    } else {
        const char *fallback = "abort";
        size_t m = strlen(fallback);
        size_t avail = sizeof(buf) - 1u - pos;
        if (m > avail) m = avail;
        memcpy(buf + pos, fallback, m);
        pos += m;
    }
    buf[pos] = '\0';
    (void)levy_try_contained_abort(buf);
    fputs(buf, stderr);
    fputc('\n', stderr);
    fflush(stderr);
    exit(1);
}

void levy_abort_with_message(const char *msg) {
    const char *src = msg ? msg : "aborted";
    (void)levy_try_contained_abort(src);
    fputs("levy runtime error: ", stderr);
    fputs(src, stderr);
    fputc('\n', stderr);
    fflush(stderr);
    exit(1);
}

void levy_runtime_abort_text(const char *msg, const char *file, int line) {
    const char *f = file ? file : "<unknown>";
    const long long ln = (long long)line;
    char buf[LEVY_ABORT_MSG_MAX];
    int n = snprintf(buf, sizeof buf, "levy runtime error at %s:%lld: %s", f, ln, msg ? msg : "aborted");
    (void)n;
    (void)levy_try_contained_abort(buf);
    fputs(buf, stderr);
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
/* Threads and typed queues (M14)                                      */
/* ------------------------------------------------------------------ */

#if defined(_WIN32)
typedef SRWLOCK levy_mutex_t;
typedef CONDITION_VARIABLE levy_cond_t;
static void levy_mu_init(levy_mutex_t *m) { InitializeSRWLock(m); }
static void levy_mu_destroy(levy_mutex_t *m) { (void)m; }
static void levy_mu_lock(levy_mutex_t *m) { AcquireSRWLockExclusive(m); }
static void levy_mu_unlock(levy_mutex_t *m) { ReleaseSRWLockExclusive(m); }
static void levy_cv_init(levy_cond_t *c) { InitializeConditionVariable(c); }
static void levy_cv_destroy(levy_cond_t *c) { (void)c; }
static void levy_cv_wait(levy_cond_t *c, levy_mutex_t *m) { (void)SleepConditionVariableSRW(c, m, INFINITE, 0); }
static bool levy_cv_timedwait(levy_cond_t *c, levy_mutex_t *m, int64_t ms) {
    DWORD w = ms > 0x7fffffffLL ? 0x7fffffffUL : (DWORD)(ms < 0 ? 0 : ms);
    return SleepConditionVariableSRW(c, m, w, 0) != 0;
}
static void levy_cv_signal(levy_cond_t *c) { WakeConditionVariable(c); }
static void levy_cv_broadcast(levy_cond_t *c) { WakeAllConditionVariable(c); }
typedef CRITICAL_SECTION levy_qreg_mu_t;
static void levy_qreg_init(levy_qreg_mu_t *m) { InitializeCriticalSection(m); }
static void levy_qreg_destroy(levy_qreg_mu_t *m) { DeleteCriticalSection(m); }
static void levy_qreg_lock(levy_qreg_mu_t *m) { EnterCriticalSection(m); }
static void levy_qreg_unlock(levy_qreg_mu_t *m) { LeaveCriticalSection(m); }
#else
typedef pthread_mutex_t levy_mutex_t;
typedef pthread_cond_t levy_cond_t;
static void levy_mu_init(levy_mutex_t *m) { (void)pthread_mutex_init(m, NULL); }
static void levy_mu_destroy(levy_mutex_t *m) { (void)pthread_mutex_destroy(m); }
static void levy_mu_lock(levy_mutex_t *m) { (void)pthread_mutex_lock(m); }
static void levy_mu_unlock(levy_mutex_t *m) { (void)pthread_mutex_unlock(m); }
static void levy_cv_init(levy_cond_t *c) { (void)pthread_cond_init(c, NULL); }
static void levy_cv_destroy(levy_cond_t *c) { (void)pthread_cond_destroy(c); }
static void levy_cv_wait(levy_cond_t *c, levy_mutex_t *m) { (void)pthread_cond_wait(c, m); }
static bool levy_cv_timedwait(levy_cond_t *c, levy_mutex_t *m, int64_t ms) {
    if (ms <= 0) return true;
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) return false;
    int64_t add_ns = ms * 1000000LL;
    ts.tv_sec += (time_t)(add_ns / 1000000000LL);
    ts.tv_nsec += (long)(add_ns % 1000000000LL);
    if (ts.tv_nsec >= 1000000000L) {
        ts.tv_sec += 1;
        ts.tv_nsec -= 1000000000L;
    }
    int rc = pthread_cond_timedwait(c, m, &ts);
    return rc == 0 || rc == ETIMEDOUT;
}
static void levy_cv_signal(levy_cond_t *c) { (void)pthread_cond_signal(c); }
static void levy_cv_broadcast(levy_cond_t *c) { (void)pthread_cond_broadcast(c); }
typedef pthread_mutex_t levy_qreg_mu_t;
static void levy_qreg_init(levy_qreg_mu_t *m) { (void)pthread_mutex_init(m, NULL); }
static void levy_qreg_destroy(levy_qreg_mu_t *m) { (void)pthread_mutex_destroy(m); }
static void levy_qreg_lock(levy_qreg_mu_t *m) { (void)pthread_mutex_lock(m); }
static void levy_qreg_unlock(levy_qreg_mu_t *m) { (void)pthread_mutex_unlock(m); }
#endif

/* --- Queue control block ------------------------------------------ */

typedef struct levy_qentry {
    unsigned char *data;
    size_t len;
} levy_qentry;

typedef struct levy_q_impl {
    levy_mutex_t mu;
    levy_cond_t not_empty;
    levy_cond_t not_full;
    levy_qentry *entries;
    size_t head;
    size_t count;
    size_t cap;
    size_t limit; /* 0 = unbounded */
    bool closed;
} levy_q_impl;

typedef struct levy_q_reg {
    levy_queue *q;
    struct levy_q_reg *next;
} levy_q_reg;

static levy_qreg_mu_t levy_qreg_mu;
static bool levy_qreg_mu_ready = false;
static levy_q_reg *levy_qreg_head = NULL;
static bool levy_cleanup_registered = false;
static levy_qreg_mu_t levy_threads_mu;
static bool levy_threads_mu_ready = false;
static bool levy_atexit_once_flag = false;

static void levy_global_cleanup(void);

static void levy_ensure_atexit(void) {
    if (!levy_atexit_once_flag) {
        levy_atexit_once_flag = true;
        (void)atexit(levy_global_cleanup);
    }
}

static void levy_ensure_qreg(void) {
    if (!levy_qreg_mu_ready) {
        levy_qreg_init(&levy_qreg_mu);
        levy_qreg_mu_ready = true;
    }
    levy_ensure_atexit();
}

static void levy_ensure_threads_mu(void) {
    if (!levy_threads_mu_ready) {
        levy_qreg_init(&levy_threads_mu);
        levy_threads_mu_ready = true;
    }
    levy_ensure_atexit();
}

static int64_t levy_now_ms(void) {
#if defined(_WIN32)
    return (int64_t)GetTickCount64();
#else
    struct timespec ts;
    if (clock_gettime(CLOCK_REALTIME, &ts) != 0) return 0;
    return (int64_t)ts.tv_sec * 1000LL + (int64_t)(ts.tv_nsec / 1000000L);
#endif
}

static void levy_q_free_now(levy_queue *q) {
    if (!q) return;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (im) {
        levy_mu_lock(&im->mu);
        for (size_t i = 0; i < im->count; i++) {
            size_t slot = (im->head + i) % (im->cap == 0 ? 1u : im->cap);
            free(im->entries[slot].data);
        }
        free(im->entries);
        levy_mu_unlock(&im->mu);
        levy_mu_destroy(&im->mu);
        levy_cv_destroy(&im->not_empty);
        levy_cv_destroy(&im->not_full);
        free(im);
    }
    free(q);
}

static levy_queue *levy_q_alloc(size_t elem_size, int64_t cap, bool split) {
    if (cap == 0 || cap < -1) levy_abort_with_message("queue capacity must be positive");
    levy_ensure_qreg();
    levy_queue *q = (levy_queue *)calloc(1, sizeof(levy_queue));
    levy_q_impl *im = (levy_q_impl *)calloc(1, sizeof(levy_q_impl));
    levy_q_reg *reg = (levy_q_reg *)calloc(1, sizeof(levy_q_reg));
    if (!q || !im || !reg) {
        free(q); free(im); free(reg);
        levy_abort_with_message("out of memory creating queue");
    }
    levy_mu_init(&im->mu);
    levy_cv_init(&im->not_empty);
    levy_cv_init(&im->not_full);
    im->limit = cap > 0 ? (size_t)cap : 0u;
    atomic_init(&q->rc, split ? 2u : 1u);
    atomic_init(&q->sender_refs, 1u);
    atomic_init(&q->receiver_refs, 1u);
    q->elem_size = elem_size == 0 ? 1u : elem_size;
    q->limit = im->limit;
    q->impl = im;
    reg->q = q;
    levy_qreg_lock(&levy_qreg_mu);
    reg->next = levy_qreg_head;
    levy_qreg_head = reg;
    levy_qreg_unlock(&levy_qreg_mu);
    return q;
}

levy_queue *levy_q_new(size_t elem_size, int64_t cap, const char *file, int line) {
    (void)file; (void)line;
    return levy_q_alloc(elem_size, cap, false);
}

levy_queue *levy_q_new_split(size_t elem_size, int64_t cap, const char *file, int line) {
    (void)file; (void)line;
    return levy_q_alloc(elem_size, cap, true);
}

void levy_q_retain_kind(levy_queue *q, int kind) {
    if (!q) return;
    atomic_fetch_add_explicit(&q->rc, 1u, memory_order_relaxed);
    if (kind == 0) {
        atomic_fetch_add_explicit(&q->sender_refs, 1u, memory_order_relaxed);
        atomic_fetch_add_explicit(&q->receiver_refs, 1u, memory_order_relaxed);
    } else if (kind == 1) {
        atomic_fetch_add_explicit(&q->sender_refs, 1u, memory_order_relaxed);
    } else {
        atomic_fetch_add_explicit(&q->receiver_refs, 1u, memory_order_relaxed);
    }
}

void levy_q_close(levy_queue *q) {
    if (!q) return;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return;
    levy_mu_lock(&im->mu);
    im->closed = true;
    levy_cv_broadcast(&im->not_empty);
    levy_cv_broadcast(&im->not_full);
    levy_mu_unlock(&im->mu);
}

void levy_q_release_kind(levy_queue *q, int kind) {
    if (!q) return;
    bool sender_gone = false;
    if (kind == 0) {
        size_t s = atomic_load_explicit(&q->sender_refs, memory_order_relaxed);
        if (s > 0 && atomic_fetch_sub_explicit(&q->sender_refs, 1u, memory_order_acq_rel) == 1u) sender_gone = true;
        size_t r = atomic_load_explicit(&q->receiver_refs, memory_order_relaxed);
        if (r > 0) atomic_fetch_sub_explicit(&q->receiver_refs, 1u, memory_order_acq_rel);
    } else if (kind == 1) {
        size_t s = atomic_load_explicit(&q->sender_refs, memory_order_relaxed);
        if (s > 0 && atomic_fetch_sub_explicit(&q->sender_refs, 1u, memory_order_acq_rel) == 1u) sender_gone = true;
    } else {
        size_t r = atomic_load_explicit(&q->receiver_refs, memory_order_relaxed);
        if (r > 0) atomic_fetch_sub_explicit(&q->receiver_refs, 1u, memory_order_acq_rel);
    }
    if (sender_gone) levy_q_close(q);
    size_t prev = atomic_fetch_sub_explicit(&q->rc, 1u, memory_order_acq_rel);
    if (prev == 1u) {
        levy_qreg_lock(&levy_qreg_mu);
        levy_q_reg **pp = &levy_qreg_head;
        while (*pp) {
            if ((*pp)->q == q) {
                levy_q_reg *dead = *pp;
                *pp = dead->next;
                free(dead);
                break;
            }
            pp = &(*pp)->next;
        }
        levy_qreg_unlock(&levy_qreg_mu);
        levy_q_free_now(q);
    }
}

static bool levy_q_enqueue_locked(levy_q_impl *im, const void *data, size_t len) {
    if (im->closed || (im->limit != 0 && im->count >= im->limit)) return false;
    if (im->count == im->cap) {
        size_t newcap = im->cap == 0 ? 16u : im->cap * 2u;
        if (newcap < im->count + 1u) newcap = im->count + 1u;
        if (im->limit != 0 && newcap > im->limit && im->limit > im->count) newcap = im->limit;
        levy_qentry *ne = (levy_qentry *)calloc(newcap, sizeof(levy_qentry));
        if (!ne) levy_abort_with_message("out of memory growing queue");
        for (size_t i = 0; i < im->count; i++) {
            ne[i] = im->entries[(im->head + i) % im->cap];
        }
        free(im->entries);
        im->entries = ne;
        im->head = 0;
        im->cap = newcap;
    }
    unsigned char *copy = (unsigned char *)malloc(len == 0 ? 1u : len);
    if (!copy) levy_abort_with_message("out of memory queueing item");
    if (len > 0 && data != NULL) memcpy(copy, data, len);
    size_t slot = (im->head + im->count) % im->cap;
    im->entries[slot].data = copy;
    im->entries[slot].len = len;
    im->count++;
    levy_cv_signal(&im->not_empty);
    return true;
}

static bool levy_q_dequeue_locked(levy_q_impl *im, void *item, size_t es,
                                  void **out_ptr, size_t *out_len) {
    if (im->count == 0) return false;
    levy_qentry e = im->entries[im->head];
    im->entries[im->head].data = NULL;
    im->entries[im->head].len = 0;
    im->head = (im->head + 1u) % im->cap;
    im->count--;
    levy_cv_signal(&im->not_full);
    if (out_ptr != NULL) {
        *out_ptr = (void *)e.data;
        if (out_len != NULL) *out_len = e.len;
    } else {
        if (item != NULL && es > 0) {
            size_t n = e.len < es ? e.len : es;
            memcpy(item, e.data, n);
        }
        free(e.data);
    }
    return true;
}

bool levy_qput(levy_queue *q, const void *item) {
    if (!q || !item) return false;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return false;
    levy_mu_lock(&im->mu);
    bool ok = levy_q_enqueue_locked(im, item, q->elem_size);
    levy_mu_unlock(&im->mu);
    return ok;
}

bool levy_qput_bytes(levy_queue *q, const void *data, size_t len) {
    if (!q) return false;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return false;
    levy_mu_lock(&im->mu);
    bool ok = levy_q_enqueue_locked(im, data, len);
    levy_mu_unlock(&im->mu);
    return ok;
}

bool levy_qpoll(levy_queue *q, void *item) {
    if (!q || !item) return false;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return false;
    levy_mu_lock(&im->mu);
    bool ok = levy_q_dequeue_locked(im, item, q->elem_size, NULL, NULL);
    levy_mu_unlock(&im->mu);
    return ok;
}

bool levy_qpoll_bytes(levy_queue *q, void **out_ptr, size_t *out_len) {
    if (!q || !out_ptr) return false;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return false;
    levy_mu_lock(&im->mu);
    bool ok = levy_q_dequeue_locked(im, NULL, 0, out_ptr, out_len);
    levy_mu_unlock(&im->mu);
    return ok;
}

void levy_qget(levy_queue *q, void *item) {
    if (!q || !item) return;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return;
    levy_mu_lock(&im->mu);
    while (im->count == 0 && !im->closed) {
        levy_cv_wait(&im->not_empty, &im->mu);
    }
    if (im->count == 0) {
        levy_mu_unlock(&im->mu);
        levy_abort_with_message("queue closed while waiting for an item");
        return;
    }
    (void)levy_q_dequeue_locked(im, item, q->elem_size, NULL, NULL);
    levy_mu_unlock(&im->mu);
}

void levy_qget_bytes(levy_queue *q, void **out_ptr, size_t *out_len) {
    if (!q || !out_ptr) return;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return;
    levy_mu_lock(&im->mu);
    while (im->count == 0 && !im->closed) {
        levy_cv_wait(&im->not_empty, &im->mu);
    }
    if (im->count == 0) {
        levy_mu_unlock(&im->mu);
        levy_abort_with_message("queue closed while waiting for an item");
        return;
    }
    (void)levy_q_dequeue_locked(im, NULL, 0, out_ptr, out_len);
    levy_mu_unlock(&im->mu);
}

static bool levy_q_wait_timeout_locked(levy_q_impl *im, int64_t ms) {
    if (im->count > 0 || im->closed) return true;
    if (ms <= 0) return false;
    int64_t deadline = levy_now_ms() + ms;
    while (im->count == 0 && !im->closed) {
        int64_t now = levy_now_ms();
        if (now >= deadline) break;
        int64_t remain = deadline - now;
        (void)levy_cv_timedwait(&im->not_empty, &im->mu, remain);
    }
    return im->count > 0;
}

bool levy_qget_timeout(levy_queue *q, void *item, int64_t ms) {
    if (!q || !item) return false;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return false;
    levy_mu_lock(&im->mu);
    (void)levy_q_wait_timeout_locked(im, ms);
    bool ok = levy_q_dequeue_locked(im, item, q->elem_size, NULL, NULL);
    levy_mu_unlock(&im->mu);
    return ok;
}

bool levy_qget_timeout_bytes(levy_queue *q, void **out_ptr, size_t *out_len, int64_t ms) {
    if (!q || !out_ptr) return false;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return false;
    levy_mu_lock(&im->mu);
    (void)levy_q_wait_timeout_locked(im, ms);
    bool ok = levy_q_dequeue_locked(im, NULL, 0, out_ptr, out_len);
    levy_mu_unlock(&im->mu);
    return ok;
}

void levy_qlimit(levy_queue *q, size_t n) {
    if (!q) return;
    if (n == 0) levy_abort_with_message("queue limit must be positive");
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return;
    levy_mu_lock(&im->mu);
    im->limit = n;
    q->limit = n;
    levy_cv_broadcast(&im->not_full);
    levy_mu_unlock(&im->mu);
}

int64_t levy_qlen(levy_queue *q) {
    if (!q) return 0;
    levy_q_impl *im = (levy_q_impl *)q->impl;
    if (!im) return 0;
    levy_mu_lock(&im->mu);
    int64_t n = (int64_t)im->count;
    levy_mu_unlock(&im->mu);
    return n;
}

/* --- Thread runtime ----------------------------------------------- */

typedef struct levy_thread_record {
    levy_thread_id id;
    bool contained;
    bool aborted;
    bool done;
    bool joined;
    bool msg_taken;
    char *abort_msg;
    struct levy_thread_record *next;
#if defined(_WIN32)
    HANDLE thread;
#else
    pthread_t thread;
#endif
} levy_thread_record;

typedef struct levy_thread_start {
    levy_thread_record *rec;
    void (*fnptr)(levy_ctx *);
    size_t n_stacks;
    void *arg;
    size_t arg_size;
    void *globals;
    size_t globals_size;
    void *globals_blob;
    size_t globals_blob_size;
    levy_qhandle *handles;
    size_t n_handles;
    bool contained;
} levy_thread_start;

static levy_thread_record *levy_threads_head = NULL;
static levy_thread_id levy_next_thread_id = 1;

static void levy_thread_run_worker(levy_thread_start *st) {
    levy_thread_record *rec = st->rec;
    levy_tls_current_id = rec->id;
    levy_ctx ctx;
    bool inited = levy_ctx_init(&ctx, st->n_stacks == 0 ? 1u : st->n_stacks, 0);
    if (!inited) {
        rec->aborted = true;
        {
            static const char init_msg[] = "failed to initialize worker context";
            rec->abort_msg = (char *)malloc(sizeof(init_msg));
            if (rec->abort_msg) memcpy(rec->abort_msg, init_msg, sizeof(init_msg));
        }
    } else {
        ctx.globals = st->globals;
        st->globals = NULL;
        ctx.thread_arg = st->arg;
        ctx.thread_arg_size = st->arg_size;
        st->arg = NULL;
        ctx.thread_globals_blob = st->globals_blob;
        ctx.thread_globals_blob_size = st->globals_blob_size;
        st->globals_blob = NULL;
        st->globals_blob_size = 0u;
        if (st->contained) {
            levy_contained_tls tls;
            memset(&tls, 0, sizeof tls);
            tls.active = 1;
            levy_tls_contained = &tls;
            if (setjmp(tls.env) == 0) {
                st->fnptr(&ctx);
            } else {
                rec->aborted = true;
                size_t ml = strlen(tls.msg);
                rec->abort_msg = (char *)malloc(ml + 1u);
                if (rec->abort_msg) memcpy(rec->abort_msg, tls.msg, ml + 1u);
            }
            levy_tls_contained = NULL;
        } else {
            st->fnptr(&ctx);
        }
        levy_ctx_destroy(&ctx);
    }
    for (size_t i = 0; i < st->n_handles; i++) {
        levy_q_release_kind(st->handles[i].q, st->handles[i].kind);
    }
    free(st->handles);
    free(st->arg);
    free(st->globals);
    free(st->globals_blob);
    free(st);
    rec->done = true;
    levy_tls_current_id = 0;
}

#if defined(_WIN32)
static DWORD WINAPI levy_thread_win_entry(LPVOID p) {
    levy_thread_run_worker((levy_thread_start *)p);
    return 0u;
}
#else
static void *levy_thread_posix_entry(void *p) {
    levy_thread_run_worker((levy_thread_start *)p);
    return NULL;
}
#endif

levy_thread_id levy_thread_spawn_full_ex(void (*fnptr)(levy_ctx *), size_t n_stacks,
                                         const void *arg, size_t arg_size,
                                         const void *globals, size_t globals_size,
                                         const void *globals_blob, size_t globals_blob_size,
                                         const levy_qhandle *handles, size_t n_handles,
                                         bool contained) {
    if (!fnptr) return -1;
    levy_ensure_threads_mu();
    levy_thread_record *rec = (levy_thread_record *)calloc(1, sizeof(levy_thread_record));
    levy_thread_start *st = (levy_thread_start *)calloc(1, sizeof(levy_thread_start));
    if (!rec || !st) {
        free(rec); free(st);
        return -1;
    }
    if (arg_size > 0 && arg != NULL) {
        st->arg = malloc(arg_size);
        if (!st->arg) { free(rec); free(st); return -1; }
        memcpy(st->arg, arg, arg_size);
    }
    st->arg_size = arg_size;
    if (globals_size > 0 && globals != NULL) {
        st->globals = malloc(globals_size);
        if (!st->globals) { free(st->arg); free(rec); free(st); return -1; }
        memcpy(st->globals, globals, globals_size);
    }
    if (globals_blob_size > 0 && globals_blob != NULL) {
        st->globals_blob = malloc(globals_blob_size);
        if (!st->globals_blob) { free(st->globals); free(st->arg); free(rec); free(st); return -1; }
        memcpy(st->globals_blob, globals_blob, globals_blob_size);
        st->globals_blob_size = globals_blob_size;
    }
    if (n_handles > 0 && handles != NULL) {
        st->handles = (levy_qhandle *)calloc(n_handles, sizeof(levy_qhandle));
        if (!st->handles) { free(st->globals_blob); free(st->globals); free(st->arg); free(rec); free(st); return -1; }
        for (size_t i = 0; i < n_handles; i++) {
            st->handles[i] = handles[i];
            /* Unified Queue handles remain owned by the parent and are
             * retained for the worker. Split Sender/Receiver endpoints are
             * moved into spawn, so the worker takes over the caller's
             * reference without an extra retain. */
            if (handles[i].kind == 0) {
                levy_q_retain_kind(handles[i].q, 0);
            }
        }
        st->n_handles = n_handles;
    }
    st->rec = rec;
    st->fnptr = fnptr;
    st->n_stacks = n_stacks;
    st->contained = contained;
    levy_qreg_lock(&levy_threads_mu);
    rec->id = levy_next_thread_id++;
    rec->contained = contained;
    rec->next = levy_threads_head;
    levy_threads_head = rec;
    levy_qreg_unlock(&levy_threads_mu);
    bool ok = true;
#if defined(_WIN32)
    rec->thread = CreateThread(NULL, 0, levy_thread_win_entry, st, 0, NULL);
    if (rec->thread == NULL) ok = false;
#else
    if (pthread_create(&rec->thread, NULL, levy_thread_posix_entry, st) != 0) ok = false;
#endif
    if (!ok) {
        levy_qreg_lock(&levy_threads_mu);
        levy_thread_record **pp = &levy_threads_head;
        while (*pp) {
            if (*pp == rec) { *pp = rec->next; break; }
            pp = &(*pp)->next;
        }
        levy_qreg_unlock(&levy_threads_mu);
        for (size_t i = 0; i < st->n_handles; i++) {
            levy_q_release_kind(st->handles[i].q, st->handles[i].kind);
        }
        free(st->handles);
        free(st->arg);
        free(st->globals);
        free(st->globals_blob);
        free(st);
        free(rec);
        return -1;
    }
    return rec->id;
}

levy_thread_id levy_thread_spawn_full(void (*fnptr)(levy_ctx *), size_t n_stacks,
                                      const void *arg, size_t arg_size,
                                      const void *globals, size_t globals_size,
                                      const levy_qhandle *handles, size_t n_handles,
                                      bool contained) {
    return levy_thread_spawn_full_ex(fnptr, n_stacks, arg, arg_size, globals, globals_size,
                                     NULL, 0u, handles, n_handles, contained);
}

levy_thread_id levy_thread_spawn(void (*fnptr)(levy_ctx *), void *arg, size_t arg_size) {
    return levy_thread_spawn_full(fnptr, 1u, arg, arg_size, NULL, 0u, NULL, 0u, false);
}

levy_thread_id levy_thread_spawn_contained(void (*fnptr)(levy_ctx *), void *arg, size_t arg_size) {
    return levy_thread_spawn_full(fnptr, 1u, arg, arg_size, NULL, 0u, NULL, 0u, true);
}

static levy_thread_record *levy_find_thread(levy_thread_id id) {
    levy_thread_record *found = NULL;
    levy_ensure_threads_mu();
    levy_qreg_lock(&levy_threads_mu);
    for (levy_thread_record *r = levy_threads_head; r != NULL; r = r->next) {
        if (r->id == id) { found = r; break; }
    }
    levy_qreg_unlock(&levy_threads_mu);
    return found;
}

static bool levy_thread_wait_common(levy_thread_id id, levy_ctx *ctx, void *msg_out) {
    if (levy_tls_current_id != 0 && levy_tls_current_id == id) {
        levy_abort_with_message("cannot wait on the current thread");
    }
    levy_thread_record *rec = levy_find_thread(id);
    if (!rec) levy_abort_with_message("cannot wait on invalid thread id");
    bool do_join = false;
    levy_qreg_lock(&levy_threads_mu);
    if (!rec->joined) {
        rec->joined = true;
        do_join = true;
    }
    levy_qreg_unlock(&levy_threads_mu);
    if (do_join) {
#if defined(_WIN32)
        (void)WaitForSingleObject(rec->thread, INFINITE);
        (void)CloseHandle(rec->thread);
        rec->thread = NULL;
#else
        (void)pthread_join(rec->thread, NULL);
#endif
    }
    bool ok = !rec->aborted;
    if (!ok && msg_out != NULL && ctx != NULL) {
        levy_qreg_lock(&levy_threads_mu);
        bool take = !rec->msg_taken;
        if (take) rec->msg_taken = true;
        levy_qreg_unlock(&levy_threads_mu);
        if (take && rec->abort_msg != NULL) {
            size_t n = strlen(rec->abort_msg);
            levy_dyn_append(ctx, (unsigned char *)msg_out, rec->abort_msg, (int64_t)n,
                            1u, 2, "<thread>", 0);
        }
    }
    return ok;
}

bool levy_thread_wait(levy_thread_id id) {
    return levy_thread_wait_common(id, NULL, NULL);
}

bool levy_thread_wait_msg(levy_thread_id id, void *msg_out) {
    return levy_thread_wait_common(id, NULL, msg_out);
}

bool levy_thread_wait_msg_ex(levy_thread_id id, levy_ctx *ctx, void *msg_out) {
    return levy_thread_wait_common(id, ctx, msg_out);
}

void levy_thread_sleep_ms(int64_t ms) {
    if (ms <= 0) return;
#if defined(_WIN32)
    DWORD w = ms > 0x7fffffffLL ? 0x7fffffffUL : (DWORD)ms;
    Sleep(w);
#else
    struct timespec req;
    req.tv_sec = (time_t)(ms / 1000);
    req.tv_nsec = (long)((ms % 1000) * 1000000LL);
    while (nanosleep(&req, &req) != 0 && errno == EINTR) {}
#endif
}

int64_t levy_thread_hardware_threads(void) {
#if defined(_WIN32)
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    return (int64_t)(si.dwNumberOfProcessors == 0 ? 1 : si.dwNumberOfProcessors);
#else
    long n = sysconf(_SC_NPROCESSORS_ONLN);
    return (int64_t)(n > 0 ? n : 1);
#endif
}

static void levy_global_cleanup(void) {
    (void)levy_qreg_destroy;
    if (levy_threads_mu_ready) {
        levy_qreg_lock(&levy_threads_mu);
        levy_thread_record *r = levy_threads_head;
        while (r) {
            levy_thread_record *next = r->next;
            if (r->joined) {
                free(r->abort_msg);
                free(r);
            }
            r = next;
        }
        levy_threads_head = NULL;
        levy_qreg_unlock(&levy_threads_mu);
    }
    if (levy_qreg_mu_ready) {
        levy_qreg_lock(&levy_qreg_mu);
        while (levy_qreg_head) {
            levy_q_reg *reg = levy_qreg_head;
            levy_qreg_head = reg->next;
            levy_queue *q = reg->q;
            free(reg);
            levy_q_free_now(q);
        }
        levy_qreg_unlock(&levy_qreg_mu);
    }
    (void)levy_cleanup_registered;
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

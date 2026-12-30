/* levy_rt.c — portable C11 runtime for Levy generated programs (M5 subset).
 * Undefined behavior is avoided; unimplemented concurrency APIs are safe,
 * link-complete stubs that return failure rather than crashing. */
#include "levy_rt.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

bool levy_ctx_init(levy_ctx *ctx, size_t n_stacks, size_t reserve_bytes) {
    if (!ctx) return false;
    ctx->n_stacks = n_stacks;
    ctx->err_target = LEVY_ERR_NONE;
    ctx->err_slot = NULL;
    ctx->globals = NULL;
    if (n_stacks == 0) {
        ctx->stacks = NULL;
        return true;
    }
    ctx->stacks = (levy_stack *)calloc(n_stacks, sizeof(levy_stack));
    if (!ctx->stacks) return false;
    for (size_t i = 0; i < n_stacks; i++) {
        size_t cap = reserve_bytes == 0 ? 65536u : reserve_bytes;
        unsigned char *base = (unsigned char *)malloc(cap);
        if (!base) {
            for (size_t j = 0; j < i; j++) free(ctx->stacks[j].base);
            free(ctx->stacks);
            ctx->stacks = NULL;
            return false;
        }
        ctx->stacks[i].base = base;
        ctx->stacks[i].top = base;
        ctx->stacks[i].reserved = cap;
    }
    return true;
}

void levy_ctx_destroy(levy_ctx *ctx) {
    if (!ctx) return;
    if (ctx->stacks) {
        for (size_t i = 0; i < ctx->n_stacks; i++) {
            free(ctx->stacks[i].base);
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


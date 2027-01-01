#include "bench.h"
#include <assert.h>
#include <stdlib.h>

typedef struct { int64_t x, y; } Particle;
typedef struct { Particle value; uint32_t generation, next; } Slot;
typedef struct { Slot *slots; uint32_t len, cap, head; } Pool;
typedef struct { const Pool *owner; uint32_t index, generation; } Handle;

/* Keep pool operations out of line: only one slot is live in this workload. */
static __attribute__((noinline)) Handle alloc_slot(Pool *p, Particle value) {
    uint32_t i = p->head;
    if (i == UINT32_MAX) {
        if (p->len == p->cap) {
            p->cap = p->cap ? 2 * p->cap : 4;
            p->slots = realloc(p->slots, p->cap * sizeof(Slot));
            if (!p->slots) abort();
        }
        i = p->len++;
        p->slots[i].generation = 0;
    } else {
        p->head = p->slots[i].next;
    }
    Slot *s = &p->slots[i];
    assert(s->generation % 2 == 0);
    s->value = value;
    return (Handle){p, i, ++s->generation};
}

static __attribute__((noinline)) Slot *get(Pool *p, Handle h) {
    assert(h.owner == p && h.index < p->len);
    Slot *s = &p->slots[h.index];
    assert(s->generation == h.generation && h.generation % 2 == 1);
    return s;
}

static __attribute__((noinline)) void free_slot(Pool *p, Handle h) {
    Slot *s = get(p, h);
    ++s->generation;
    s->next = p->head;
    p->head = h.index;
}

int64_t levy_bench(int64_t n, int64_t seed) {
    Pool p = {.head = UINT32_MAX};
    int64_t sum = 0;
    for (int64_t i = 0; i < n; ++i) {
        Handle h = alloc_slot(&p, (Particle){i, seed});
        get(&p, h)->value.x += seed;
        sum += get(&p, h)->value.x * get(&p, h)->value.y;
        free_slot(&p, h);
    }
    free(p.slots);
    return sum;
}

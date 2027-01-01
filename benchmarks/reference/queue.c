#include "bench.h"
#include <pthread.h>
#include <stdlib.h>

typedef struct {
    pthread_mutex_t mutex;
    pthread_cond_t ready;
    int64_t *items;
    size_t cap, head, count;
    int64_t n, seed;
} Queue;

static void check(int status) {
    if (status != 0) abort();
}

static void *produce(void *arg) {
    Queue *q = arg;
    for (int64_t i = 0; i < q->n; ++i) {
        check(pthread_mutex_lock(&q->mutex));
        if (q->count == q->cap) {
            size_t cap = q->cap ? 2 * q->cap : 16;
            int64_t *items = malloc(cap * sizeof(*items));
            if (!items) abort();
            for (size_t j = 0; j < q->count; ++j)
                items[j] = q->items[(q->head + j) % q->cap];
            free(q->items);
            q->items = items;
            q->cap = cap;
            q->head = 0;
        }
        q->items[(q->head + q->count) % q->cap] = i + q->seed;
        ++q->count;
        check(pthread_cond_signal(&q->ready));
        check(pthread_mutex_unlock(&q->mutex));
    }
    return NULL;
}

int64_t levy_bench(int64_t n, int64_t seed) {
    Queue q = {.n = n, .seed = seed};
    check(pthread_mutex_init(&q.mutex, NULL));
    check(pthread_cond_init(&q.ready, NULL));
    pthread_t worker;
    check(pthread_create(&worker, NULL, produce, &q));
    int64_t sum = 0;
    for (int64_t i = 0; i < n; ++i) {
        check(pthread_mutex_lock(&q.mutex));
        while (!q.count) check(pthread_cond_wait(&q.ready, &q.mutex));
        int64_t value = q.items[q.head];
        q.head = (q.head + 1) % q.cap;
        --q.count;
        check(pthread_mutex_unlock(&q.mutex));
        sum += value * (i + 1);
    }
    check(pthread_join(worker, NULL));
    check(pthread_cond_destroy(&q.ready));
    check(pthread_mutex_destroy(&q.mutex));
    free(q.items);
    return sum;
}

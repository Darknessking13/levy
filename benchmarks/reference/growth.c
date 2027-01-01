#include "bench.h"
#include <stdlib.h>

int64_t levy_bench(int64_t n, int64_t seed) {
    int64_t *xs = NULL;
    size_t len = 0, cap = 0;
    for (int64_t i = 0; i < n; ++i) {
        if (len == cap) {
            cap = cap ? cap * 2 : 4;
            xs = realloc(xs, cap * sizeof(*xs));
            if (!xs) abort();
        }
        xs[len++] = (i + seed) % 997;
    }
    int64_t sum = 0;
    while (len) {
        int64_t v = xs[--len];
        sum += v * ((int64_t)len + 1);
    }
    free(xs);
    return sum;
}

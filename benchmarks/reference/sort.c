#include "bench.h"
#include <stdlib.h>

/* Max-heap sort, as in std/arr.levy. */
static void sift(int64_t *xs, int64_t root, int64_t size) {
    while (2 * root + 1 < size) {
        int64_t child = 2 * root + 1;
        int64_t pick = xs[root] < xs[child] ? child : root;
        if (child + 1 < size && xs[pick] < xs[child + 1]) pick = child + 1;
        if (pick == root) break;
        int64_t tmp = xs[root];
        xs[root] = xs[pick];
        xs[pick] = tmp;
        root = pick;
    }
}

int64_t levy_bench(int64_t n, int64_t seed) {
    int64_t *xs = malloc((size_t)n * sizeof(*xs));
    if (!xs) abort();
    int64_t x = seed;
    for (int64_t i = 0; i < n; ++i) {
        x = x * 48271 % 2147483647;
        xs[i] = x % 100000;
    }
    for (int64_t start = n / 2 - 1; start >= 0; --start) sift(xs, start, n);
    for (int64_t end = n - 1; end > 0; --end) {
        int64_t tmp = xs[0];
        xs[0] = xs[end];
        xs[end] = tmp;
        sift(xs, 0, end);
    }
    int64_t sum = 0;
    for (int64_t i = 0; i < n; ++i) sum += xs[i] * (i + 1);
    free(xs);
    return sum;
}

#include "bench.h"

static int64_t update(int64_t *bins, int64_t width, int64_t n, int64_t x) {
    for (int64_t i = 0; i < n; ++i) {
        x = x * 48271 % 2147483647;
        bins[x % width] += x;
    }
    int64_t sum = 0;
    for (int64_t i = 0; i < width; ++i) sum += bins[i] * (i + 1);
    return sum;
}

int64_t levy_bench(int64_t n, int64_t seed) {
    int64_t bins[4096] = {0};
    return update(bins, 4096, n, seed);
}

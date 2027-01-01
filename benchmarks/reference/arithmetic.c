#include "bench.h"

static int64_t step(int64_t x) {
    return x * 48271 % 2147483647;
}

int64_t levy_bench(int64_t n, int64_t seed) {
    int64_t state = seed;
    for (int64_t i = 0; i < n; ++i) state = step(state);
    return state;
}

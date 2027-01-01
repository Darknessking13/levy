#include "bench.h"
#include <assert.h>

/* CONTRACTS: 0 = off, 1 = requires, 2 = full. */
static int64_t step(int64_t x) {
    if (CONTRACTS >= 1) {
        assert(x > 0 && x < 2147483647);
        assert(x % 2147483647 != 0);
    }
    int64_t result = x * 48271 % 2147483647;
    if (CONTRACTS == 2) {
        assert(result != x);
        assert(result > 0 && result < 2147483647);
    }
    return result;
}

int64_t levy_bench(int64_t n, int64_t seed) {
    int64_t state = seed;
    if (CONTRACTS == 2) assert(state > 0 && state < 2147483647);
    for (int64_t i = 0; i < n; ++i) {
        state = step(state);
        if (CONTRACTS == 2) assert(state > 0 && state < 2147483647);
    }
    return state;
}

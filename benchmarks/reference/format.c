#include "bench.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>

int64_t levy_bench(int64_t n, int64_t seed) {
    char *buf = NULL;
    size_t len = 0, cap = 0;
    for (int64_t i = 0; i < n; ++i) {
        /* Room for the prefix, a signed decimal i64, ';' and the terminator. */
        if (cap - len < 25) {
            cap = cap ? cap * 2 : 32;
            buf = realloc(buf, cap);
            if (!buf) abort();
        }
        int count = snprintf(buf + len, cap - len, "id=%" PRId64 ";", i + seed);
        if (count < 0 || (size_t)count >= cap - len) abort();
        len += (size_t)count;
    }
    int64_t sum = 0;
    for (size_t i = 0; i < len; ++i) sum += buf[i] * ((int64_t)i + 1);
    free(buf);
    return sum;
}

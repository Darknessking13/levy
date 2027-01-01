#include "bench.h"
#include <stdbool.h>

typedef struct { bool present; int64_t value; } Optional;
typedef enum { OK, MISSING, ODD } Status;
typedef struct { Status status; int64_t value; } Result;

static Optional lookup(int64_t x) {
    return (Optional){x % 5 != 0, x};
}

static Result even(int64_t x) {
    Optional v = lookup(x);
    if (!v.present) return (Result){MISSING, 0};
    if (v.value % 2) return (Result){ODD, 0};
    return (Result){OK, v.value};
}

static Result twice(int64_t x) {
    Result r = even(x);
    if (r.status != OK) return r;
    return (Result){OK, r.value * 2};
}

int64_t levy_bench(int64_t n, int64_t seed) {
    int64_t sum = 0;
    for (int64_t i = 0; i < n; ++i) {
        Result r = twice(i + seed);
        switch (r.status) {
            case OK: sum += r.value; break;
            case MISSING: sum -= 1; break;
            case ODD: sum -= 2; break;
        }
    }
    return sum;
}

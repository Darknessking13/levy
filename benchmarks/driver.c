/* Compile separately from generated C so the optimizer can't see the inputs. */
#define _POSIX_C_SOURCE 200809L
#include "bench.h"
#include <inttypes.h>
#include <stdio.h>
#include <stdlib.h>
#include <time.h>

static int64_t now_ns(void) {
    struct timespec t;
    if (clock_gettime(CLOCK_MONOTONIC, &t) != 0) {
        perror("clock_gettime");
        exit(1);
    }
    return (int64_t)t.tv_sec * INT64_C(1000000000) + t.tv_nsec;
}

int main(int argc, char **argv) {
    if (argc != 3) return 2;
    int64_t n = strtoll(argv[1], NULL, 10);
    int64_t seed = strtoll(argv[2], NULL, 10);
    levy_init(argc, argv);
    int64_t start = now_ns();
    int64_t checksum = levy_bench(n, seed);
    int64_t elapsed = now_ns() - start;
    levy_exit();
    printf("%" PRId64 " %" PRId64 "\n", elapsed, checksum);
    return 0;
}

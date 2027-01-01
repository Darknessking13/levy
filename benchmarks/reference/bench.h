/* Adapt the two standalone implementations to the unchanged Levy timing host. */
#include <stdint.h>

static inline void levy_init(int argc, char **argv) { (void)argc; (void)argv; }
static inline void levy_exit(void) {}
int64_t levy_bench(int64_t n, int64_t seed);

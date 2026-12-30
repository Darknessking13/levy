#include "out.h"
#include <stdio.h>

int main(int argc, char **argv) {
    levy_init(argc, argv);
    printf("%d\n", levy_add(2, 3));
    CPoint p = { 7, -5, 9 };
    CPoint q = levy_shift(p, 3);
    printf("%u %d %lld\n", (unsigned)q.tag, q.x, (long long)q.y);
    int32_t xs[3] = { 1, 2, 3 };
    printf("%lld\n", (long long)levy_sum(xs, 3));
    int32_t two[2] = { 4, 5 };
    printf("%d\n", levy_scale(two, 2));
    printf("%d\n", levy_flip(false) ? 1 : 0);
    printf("%d\n", levy_record(true, 3, 4));
    levy_array_i32_2 pair = levy_make_pair();
    printf("%d %d\n", pair.data[0], pair.data[1]);
    printf("%d\n", (levy_is_null(NULL) && !levy_is_null(&two)) ? 1 : 0);
    int32_t v = 77;
    printf("%d\n", levy_deref(&v));
    levy_slice s = levy_slice_id(xs, 3);
    printf("%lld %d\n", (long long)s.len, ((int32_t *)s.data)[2]);
    levy_exit();
    return 0;
}

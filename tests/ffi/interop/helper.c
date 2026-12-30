#include "out.h"

CPoint c_point_shift(CPoint p, int32_t dx) {
    p.x += dx;
    return p;
}

int64_t c_sum(const int32_t *xs, int64_t len) {
    int64_t total = 0;
    for (int64_t i = 0; i < len; i++) total += xs[i];
    return total;
}

int32_t c_arr_sum(const int32_t *xs) {
    return xs[0] + xs[1];
}

bool c_bool_flip(bool b) {
    return !b;
}

int32_t c_record_sum(CRecord r) {
    int32_t total = r.flags ? 1 : 0;
    total += r.values[0] + r.values[1];
    for (int64_t i = 0; i < r.view.len; i++) {
        total += ((const int32_t *)r.view.data)[i];
    }
    return total;
}

levy_array_i32_2 c_make_pair(void) {
    levy_array_i32_2 r;
    r.data[0] = 13;
    r.data[1] = 21;
    return r;
}

bool c_is_null(void *p) {
    return p == NULL;
}

int32_t c_touch(const int32_t *p) {
    return *p;
}

#define LEVY_CONTRACT_MODE LEVY_CONTRACT_MODE_FULL
#include "levy_rt.h"
#include "levy_contract.h"
void levy_contract_fail(uint32_t id);
int main(void) {
    levy_ctx ctx = {0};
    int v = 3;
    levy_err_bail(&ctx, 1, &v, sizeof(v));
    int64_t n = levy_snap_len(4);
    (void)levy_contract_blame(LEVY_CONTRACT_REQUIRES);
    double x = 1.0, y = 2.0;
    (void)levy_load16(&x);
    return (int)(n + (int64_t)ctx.err_target + (int64_t)x + (int64_t)y);
}

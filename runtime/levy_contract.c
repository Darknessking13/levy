/* levy_contract.c — contract runtime support (portable C11). */
#include "levy_contract.h"
#include "levy_rt.h"
#include <stdio.h>
#include <stdlib.h>

static _Thread_local levy_violation_handler_fn levy_handler = NULL;
static _Thread_local void *levy_handler_user = NULL;

void levy_set_violation_handler(levy_violation_handler_fn handler, void *user_data) {
    levy_handler = handler;
    levy_handler_user = user_data;
}

levy_violation_handler_fn levy_get_violation_handler(void **out_user_data) {
    if (out_user_data) *out_user_data = levy_handler_user;
    return levy_handler;
}

_Noreturn void levy_contract_fail(uint32_t id) {
    const LevyContract *c = NULL;
    if (id < levy_contracts_len) {
        c = &levy_contracts[id];
    }
    if (c && levy_handler) {
        const char *blame = levy_contract_blame(c->kind);
        levy_handler(c, blame, levy_handler_user);
    }
    const char *mode_name = "off";
    switch (levy_contract_mode) {
        case LEVY_CONTRACT_MODE_OFF:      mode_name = "off"; break;
        case LEVY_CONTRACT_MODE_REQUIRES: mode_name = "requires"; break;
        case LEVY_CONTRACT_MODE_FULL:     mode_name = "full"; break;
        case LEVY_CONTRACT_MODE_PROVE:    mode_name = "prove"; break;
        default: break;
    }
    char buf[4096];
    int pos = 0;
    int n = snprintf(buf, sizeof buf, "levy: contract violation (mode=%s)\n", mode_name);
    if (n > 0) pos = n;
    if (c && pos < (int)sizeof buf) {
        n = snprintf(buf + pos, sizeof buf - (size_t)pos,
                     "  blame: %s\n  check: %s\n  function: %s\n  expr: %s\n  location: %s:%u\n",
                     levy_contract_blame(c->kind),
                     levy_contract_kind_name(c->kind),
                     c->fn ? c->fn : "?",
                     c->expr ? c->expr : "?",
                     c->file ? c->file : "?",
                     (unsigned)c->line);
        if (n > 0) pos += n;
    }
    if (pos > (int)sizeof buf - 1) pos = (int)sizeof buf - 1;
    if (pos > 0 && buf[pos - 1] == '\n') buf[pos - 1] = '\0';
    (void)levy_try_contained_abort(buf);
    fputs(buf, stderr);
    fputc('\n', stderr);
    fflush(stdout);
    fflush(stderr);
    abort();
}

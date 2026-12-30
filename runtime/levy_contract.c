/* levy_contract.c — contract runtime support (portable C11). */
#include "levy_contract.h"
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
    fputs("levy: contract violation (mode=", stderr);
    fputs(mode_name, stderr);
    fputs(")\n", stderr);
    if (c) {
        const char *blame = levy_contract_blame(c->kind);
        fputs("  blame: ", stderr);
        fputs(blame, stderr);
        fputs("\n  check: ", stderr);
        fputs(levy_contract_kind_name(c->kind), stderr);
        fputs("\n  function: ", stderr);
        fputs(c->fn ? c->fn : "?", stderr);
        fputs("\n  expr: ", stderr);
        fputs(c->expr ? c->expr : "?", stderr);
        fputs("\n  location: ", stderr);
        fputs(c->file ? c->file : "?", stderr);
        fprintf(stderr, ":%u\n", (unsigned)c->line);
    }
    fflush(stdout);
    fflush(stderr);
    abort();
}

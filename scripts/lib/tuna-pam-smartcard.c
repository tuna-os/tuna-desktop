/*
 * tuna-pam-smartcard: an emulated pam_sss for scripts/tuna-lock-auth-proof
 * (#366, ADR 0008 item 5).
 *
 * The packaged `tuna-lock-smartcard` stack is
 * `auth required pam_sss.so require_cert_auth` plus login's account stack.
 * There is no sssd, reader or card on CI, so this module has pam_sss's
 * conversation alone (src/sss_client/pam_sss.c): with a card in, one
 * hidden PIN question naming its token; without one, PAM_AUTHINFO_UNAVAIL
 * and no question. The "card" is the file named by `card=`, holding its
 * PIN; scripts/lib/tuna-smartcard-mock.py reports the same file as
 * gsd-smartcard's token. It verifies no certificate and proves nothing
 * about sssd or hardware.
 *
 * Build: cc -shared -fPIC -o tuna-pam-smartcard.so tuna-pam-smartcard.c -lpam
 * Use:   auth required /path/tuna-pam-smartcard.so card=/path/card
 */
#define PAM_SM_AUTH
#include <security/pam_modules.h>
#include <security/pam_ext.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#define PIN_QUESTION "Enter PIN for Emulated Card:"

static void wipe(char *text) {
    volatile char *p = text;
    while (*p)
        *p++ = 0;
}

PAM_EXTERN int pam_sm_authenticate(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags;
    const char *path = NULL;
    for (int i = 0; i < argc; ++i)
        if (strncmp(argv[i], "card=", 5) == 0)
            path = argv[i] + 5;
    if (path == NULL)
        return PAM_SERVICE_ERR;
    FILE *card = fopen(path, "re");
    if (card == NULL)
        return PAM_AUTHINFO_UNAVAIL;
    char pin[64] = "";
    size_t got = fread(pin, 1, sizeof(pin) - 1, card);
    fclose(card);
    if (got == 0)
        return PAM_AUTHINFO_UNAVAIL;

    char *answer = NULL;
    int result = pam_prompt(pamh, PAM_PROMPT_ECHO_OFF, &answer, "%s", PIN_QUESTION);
    if (result == PAM_SUCCESS)
        result = answer != NULL && strcmp(answer, pin) == 0 ? PAM_SUCCESS : PAM_AUTH_ERR;
    else
        result = PAM_CONV_ERR;
    if (answer != NULL) {
        wipe(answer);
        free(answer);
    }
    wipe(pin);
    return result;
}

PAM_EXTERN int pam_sm_setcred(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv;
    return PAM_SUCCESS;
}

/*
 * tuna-pam-smartcard: a controlled pam_sss stand-in for scripts/tuna-lock-auth-proof.
 *
 * The lock screen's smartcard unlock runs on `tuna-lock-smartcard` (#366),
 * whose packaged stack uses `pam_sss.so require_cert_auth` plus login's
 * account stack. Neither pam_sss nor physical smartcard hardware exists on CI,
 * so this module models the PAM boundary cleanly:
 *
 *   - without the `present=PATH` flag file: sends a PAM_TEXT_INFO prompt
 *     asking to insert the smart card and returns PAM_AUTHINFO_UNAVAIL;
 *   - with the card present: asks hidden `PIN for PIV_II: `
 *     (PAM_PROMPT_ECHO_OFF) and verifies it in length-independent time against
 *     `pin=VALUE` (PAM_SUCCESS on match, PAM_AUTH_ERR otherwise);
 *   - account hook: returns PAM_ACCT_EXPIRED while `expired=PATH` exists.
 *
 * No system account, PKCS#11 token or password database is touched. Every PAM
 * response buffer is wiped before free.
 *
 * Build: cc -shared -fPIC -o tuna-pam-smartcard.so tuna-pam-smartcard.c -lpam
 * Use:   auth    required /path/tuna-pam-smartcard.so pin=2468 present=/path/card-present
 *        account required /path/tuna-pam-smartcard.so expired=/path/card-expired
 */
#define PAM_SM_AUTH
#define PAM_SM_ACCOUNT
#include <security/pam_modules.h>
#include <security/pam_appl.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

#define CARD_INFO "Please insert smart card"
#define CARD_QUESTION "PIN for PIV_II: "

static const char *arg_value(int argc, const char **argv, const char *prefix) {
    size_t len = strlen(prefix);
    for (int i = 0; i < argc; ++i)
        if (strncmp(argv[i], prefix, len) == 0)
            return argv[i] + len;
    return NULL;
}

static void wipe_response(struct pam_response *responses, int count) {
    if (responses == NULL)
        return;
    for (int i = 0; i < count; ++i) {
        if (responses[i].resp != NULL) {
            volatile char *p = responses[i].resp;
            size_t len = strlen(responses[i].resp);
            for (size_t j = 0; j < len; ++j)
                p[j] = 0;
            free(responses[i].resp);
            responses[i].resp = NULL;
        }
    }
    free(responses);
}

static int converse(pam_handle_t *pamh, int style, const char *text,
                    struct pam_response **answer) {
    const struct pam_conv *conv = NULL;
    struct pam_message message = { style, text };
    const struct pam_message *messages[1] = { &message };
    struct pam_response *responses = NULL;
    *answer = NULL;
    if (pam_get_item(pamh, PAM_CONV, (const void **)&conv) != PAM_SUCCESS ||
        conv == NULL || conv->conv == NULL)
        return PAM_CONV_ERR;
    int result = conv->conv(1, messages, &responses, conv->appdata_ptr);
    if (result != PAM_SUCCESS) {
        wipe_response(responses, 1);
        return PAM_CONV_ERR;
    }
    *answer = responses;
    return PAM_SUCCESS;
}

/* Length-independent comparison: no early exit on first mismatch. */
static int same_pin(const char *given, const char *expected) {
    size_t given_len = strlen(given), expected_len = strlen(expected);
    unsigned char diff = given_len != expected_len;
    for (size_t i = 0; i < given_len; ++i)
        diff |= (unsigned char)given[i] ^ (unsigned char)expected[i % (expected_len ? expected_len : 1)];
    return diff == 0;
}

PAM_EXTERN int pam_sm_authenticate(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)flags;
    const char *pin = arg_value(argc, argv, "pin=");
    const char *present = arg_value(argc, argv, "present=");
    if (pin == NULL || *pin == '\0')
        return PAM_SERVICE_ERR;

    struct pam_response *answer = NULL;
    if (present != NULL && access(present, F_OK) != 0) {
        if (converse(pamh, PAM_TEXT_INFO, CARD_INFO, &answer) != PAM_SUCCESS)
            return PAM_CONV_ERR;
        wipe_response(answer, 1);
        return PAM_AUTHINFO_UNAVAIL;
    }

    if (converse(pamh, PAM_PROMPT_ECHO_OFF, CARD_QUESTION, &answer) != PAM_SUCCESS)
        return PAM_CONV_ERR;
    int result = PAM_AUTH_ERR;
    if (answer != NULL && answer[0].resp != NULL && same_pin(answer[0].resp, pin))
        result = PAM_SUCCESS;
    wipe_response(answer, 1);
    return result;
}

PAM_EXTERN int pam_sm_setcred(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags; (void)argc; (void)argv;
    return PAM_SUCCESS;
}

PAM_EXTERN int pam_sm_acct_mgmt(pam_handle_t *pamh, int flags, int argc, const char **argv) {
    (void)pamh; (void)flags;
    const char *expired = arg_value(argc, argv, "expired=");
    if (expired != NULL && *expired != '\0' && access(expired, F_OK) == 0)
        return PAM_ACCT_EXPIRED;
    return PAM_SUCCESS;
}

/* Preloaded into the runtime proofs: pam_start() reads its services from
 * $TUNA_AUTH_OWNER_ROOT/services instead of /etc/pam.d.
 *
 * libpam_wrapper does the same, but every process that loads it first claims
 * one of 62 shared /tmp/pam.X directories, and the claim is not atomic: a
 * process that loses it exits before main. When that was the private PAM
 * helper, the attempt was refused before its module ran and the proof waited
 * for a marker that never came (#2305). This claims nothing. */
#include <limits.h>
#include <security/pam_appl.h>
#include <stdio.h>
#include <stdlib.h>

int pam_start(const char *service, const char *user, const struct pam_conv *conv,
              pam_handle_t **pamh) {
    const char *root = getenv("TUNA_AUTH_OWNER_ROOT");
    char confdir[PATH_MAX];
    if (root == NULL) return PAM_SYSTEM_ERR;
    int length = snprintf(confdir, sizeof(confdir), "%s/services", root);
    if (length < 0 || (size_t)length >= sizeof(confdir)) return PAM_SYSTEM_ERR;
    return pam_start_confdir(service, user, conv, confdir, pamh);
}

#define _POSIX_C_SOURCE 200809L
#include <signal.h>
#include <string.h>

/* Set SIGCHLD disposition to SIG_IGN with SA_NOCLDWAIT so short-lived
 * fire-and-forget helper children (eips, lipc-set-prop, lipc-send-event)
 * are automatically reaped by the kernel and never linger as <defunct>
 * zombies under Kanki's PID.
 */
int kanki_ignore_sigchld(void) {
    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = SIG_IGN;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_NOCLDWAIT | SA_RESTART;
    return sigaction(SIGCHLD, &sa, NULL);
}

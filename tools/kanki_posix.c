#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <string.h>
#include <unistd.h>

static volatile sig_atomic_t g_sig_write_fd = -1;
static int g_sig_read_fd = -1;

static int set_cloexec_nonblock(int fd) {
    int fd_flags = fcntl(fd, F_GETFD);
    if (fd_flags < 0 || fcntl(fd, F_SETFD, fd_flags | FD_CLOEXEC) < 0) {
        return -1;
    }
    int fl_flags = fcntl(fd, F_GETFL);
    if (fl_flags < 0 || fcntl(fd, F_SETFL, fl_flags | O_NONBLOCK) < 0) {
        return -1;
    }
    return 0;
}

static void kanki_signal_handler(int signo) {
    int saved_errno = errno;
    int fd = (int)g_sig_write_fd;
    if (fd >= 0) {
        unsigned char b = (unsigned char)(signo & 0xFF);
        if (write(fd, &b, 1) < 0) {
            /* Async-signal-safe best effort; EAGAIN means pipe already has pending byte. */
        }
    }
    errno = saved_errno;
}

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

/* Create an O_CLOEXEC | O_NONBLOCK self-pipe and register async-signal-safe
 * handlers for SIGTERM, SIGINT, and SIGHUP. Returns the read-end FD (>= 0)
 * suitable for GLib g_io_channel_unix_new + g_io_add_watch, or -1 on error.
 */
int kanki_signal_pipe_init(void) {
    if (g_sig_read_fd >= 0) {
        return g_sig_read_fd;
    }

    int fds[2];
    if (pipe(fds) < 0) {
        return -1;
    }
    if (set_cloexec_nonblock(fds[0]) < 0 || set_cloexec_nonblock(fds[1]) < 0) {
        (void)close(fds[0]);
        (void)close(fds[1]);
        return -1;
    }

    g_sig_write_fd = fds[1];
    g_sig_read_fd = fds[0];

    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = kanki_signal_handler;
    sigemptyset(&sa.sa_mask);
    sa.sa_flags = SA_RESTART;

    if (sigaction(SIGTERM, &sa, NULL) < 0 ||
        sigaction(SIGINT, &sa, NULL) < 0 ||
        sigaction(SIGHUP, &sa, NULL) < 0) {
        g_sig_write_fd = -1;
        g_sig_read_fd = -1;
        (void)close(fds[0]);
        (void)close(fds[1]);
        return -1;
    }

    return g_sig_read_fd;
}

/* Drain all pending signal bytes from the non-blocking read FD.
 * Returns the last signal number (> 0), 0 if none pending, or -1 on error.
 */
int kanki_signal_pipe_drain(int fd) {
    if (fd < 0) {
        return -1;
    }
    int last_sig = 0;
    unsigned char buf[16];
    for (;;) {
        ssize_t n = read(fd, buf, sizeof(buf));
        if (n > 0) {
            last_sig = (int)buf[n - 1];
            continue;
        }
        if (n == 0) {
            break;
        }
        if (errno == EINTR) {
            continue;
        }
        if (errno == EAGAIN
#if defined(EWOULDBLOCK) && (EWOULDBLOCK != EAGAIN)
            || errno == EWOULDBLOCK
#endif
        ) {
            break;
        }
        return -1;
    }
    return last_sig;
}

/* Restore default dispositions for SIGTERM/SIGINT/SIGHUP and close the pipe. */
void kanki_signal_pipe_close(void) {
    int wfd = (int)g_sig_write_fd;
    int rfd = g_sig_read_fd;
    g_sig_write_fd = -1;
    g_sig_read_fd = -1;

    struct sigaction sa;
    memset(&sa, 0, sizeof(sa));
    sa.sa_handler = SIG_DFL;
    sigemptyset(&sa.sa_mask);
    (void)sigaction(SIGTERM, &sa, NULL);
    (void)sigaction(SIGINT, &sa, NULL);
    (void)sigaction(SIGHUP, &sa, NULL);

    if (wfd >= 0) {
        (void)close(wfd);
    }
    if (rfd >= 0) {
        (void)close(rfd);
    }
}

int kanki_raise_signal(int signo) {
    return raise(signo);
}

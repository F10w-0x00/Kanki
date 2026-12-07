#define _POSIX_C_SOURCE 200809L
#include <errno.h>
#include <fcntl.h>
#include <signal.h>
#include <stdint.h>
#include <string.h>
#include <unistd.h>
#ifdef __linux__
#include <linux/fb.h>
#include <sys/ioctl.h>
#endif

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

#ifdef __linux__
struct kanki_mxcfb_rect {
    uint32_t top;
    uint32_t left;
    uint32_t width;
    uint32_t height;
};

struct kanki_mxcfb_alt_buffer_data {
    uint32_t phys_addr;
    uint32_t width;
    uint32_t height;
    struct kanki_mxcfb_rect alt_update_region;
};

/* Lab126 Kindle Wario (KPW3 / i.MX6SL / Linux 3.0.35-lab126) MXCFB_SEND_UPDATE (72 bytes) */
struct kanki_mxcfb_update_data_kindle {
    struct kanki_mxcfb_rect update_region;
    uint32_t waveform_mode;
    uint32_t update_mode;
    uint32_t update_marker;
    uint32_t hist_bw_waveform_mode;
    uint32_t hist_gray_waveform_mode;
    int32_t temp;
    uint32_t flags;
    struct kanki_mxcfb_alt_buffer_data alt_buffer_data;
};

/* Standard Freescale i.MX50/i.MX6 MXCFB_SEND_UPDATE fallback (64 bytes) */
struct kanki_mxcfb_update_data_std {
    struct kanki_mxcfb_rect update_region;
    uint32_t waveform_mode;
    uint32_t update_mode;
    uint32_t update_marker;
    int32_t temp;
    uint32_t flags;
    struct kanki_mxcfb_alt_buffer_data alt_buffer_data;
};

#define KANKI_MXCFB_SEND_UPDATE_KINDLE _IOW('F', 0x2E, struct kanki_mxcfb_update_data_kindle)
#define KANKI_MXCFB_SEND_UPDATE_STD    _IOW('F', 0x2E, struct kanki_mxcfb_update_data_std)
#define KANKI_TEMP_USE_AMBIENT         0x1000
#define KANKI_WAVEFORM_DU              1U
#define KANKI_WAVEFORM_GC16_FAST       3U
#endif

/* Direct /dev/fb0 MXCFB_SEND_UPDATE ioctl for Kindle PW3 EPDC refreshes.
 * Passing w == 0 || h == 0 refreshes the full framebuffer reported by FBIOGET_VSCREENINFO.
 * Returns 0 on success, or -1 if /dev/fb0 or MXCFB is unavailable (caller falls back to eips).
 */
int kanki_mxcfb_send_update(
    uint32_t x,
    uint32_t y,
    uint32_t w,
    uint32_t h,
    uint32_t waveform,
    uint32_t update_mode,
    uint32_t marker
) {
#ifdef __linux__
    int fd = open("/dev/fb0", O_RDWR | O_CLOEXEC);
    if (fd < 0) {
        return -1;
    }

    struct fb_var_screeninfo vinfo;
    memset(&vinfo, 0, sizeof(vinfo));
    if (ioctl(fd, FBIOGET_VSCREENINFO, &vinfo) == 0 && vinfo.xres > 0 && vinfo.yres > 0) {
        if (w == 0 || h == 0) {
            x = 0;
            y = 0;
            w = vinfo.xres;
            h = vinfo.yres;
        } else {
            if (x >= vinfo.xres || y >= vinfo.yres) {
                (void)close(fd);
                return -1;
            }
            if (w > vinfo.xres - x) {
                w = vinfo.xres - x;
            }
            if (h > vinfo.yres - y) {
                h = vinfo.yres - y;
            }
        }
    }
    if (w == 0 || h == 0) {
        (void)close(fd);
        return -1;
    }

    struct kanki_mxcfb_update_data_kindle upd;
    memset(&upd, 0, sizeof(upd));
    upd.update_region.top = y;
    upd.update_region.left = x;
    upd.update_region.width = w;
    upd.update_region.height = h;
    upd.waveform_mode = waveform;
    upd.update_mode = update_mode;
    upd.update_marker = marker;
    upd.hist_bw_waveform_mode = KANKI_WAVEFORM_DU;
    upd.hist_gray_waveform_mode = KANKI_WAVEFORM_GC16_FAST;
    upd.temp = KANKI_TEMP_USE_AMBIENT;
    upd.flags = 0;

    int rc = ioctl(fd, KANKI_MXCFB_SEND_UPDATE_KINDLE, &upd);
    if (rc < 0 && (errno == EINVAL || errno == ENOTTY)) {
        struct kanki_mxcfb_update_data_std std_upd;
        memset(&std_upd, 0, sizeof(std_upd));
        std_upd.update_region = upd.update_region;
        std_upd.waveform_mode = waveform;
        std_upd.update_mode = update_mode;
        std_upd.update_marker = marker;
        std_upd.temp = KANKI_TEMP_USE_AMBIENT;
        std_upd.flags = 0;
        rc = ioctl(fd, KANKI_MXCFB_SEND_UPDATE_STD, &std_upd);
    }

    (void)close(fd);
    return rc == 0 ? 0 : -1;
#else
    (void)x;
    (void)y;
    (void)w;
    (void)h;
    (void)waveform;
    (void)update_mode;
    (void)marker;
    return -1;
#endif
}

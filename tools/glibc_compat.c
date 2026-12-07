#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <pthread.h>
#include <stdarg.h>
#include <stddef.h>
#include <sys/syscall.h>
#include <sys/types.h>
#include <unistd.h>

// 1. Math functions wrapped to use double-precision GLIBC_2.4 routines in libm
double exp(double);
double log(double);
double pow(double, double);
double exp2(double);

float __wrap_expf(float x) {
    return (float)exp((double)x);
}

float __wrap_logf(float x) {
    return (float)log((double)x);
}

float __wrap_powf(float x, float y) {
    return (float)pow((double)x, (double)y);
}

float __wrap_exp2f(float x) {
    return (float)exp2((double)x);
}

// 2. Wrap fcntl and fcntl64 to use direct kernel syscalls
// avoiding glibc 2.28 symbol version bump, without UB on 2-arg commands.
static int fcntl_takes_arg(int cmd) {
    switch (cmd) {
        case F_GETFD:
        case F_GETFL:
        case F_GETOWN:
#ifdef F_GETSIG
        case F_GETSIG:
#endif
#ifdef F_GETLEASE
        case F_GETLEASE:
#endif
#ifdef F_GETPIPE_SZ
        case F_GETPIPE_SZ:
#endif
#ifdef F_GET_SEALS
        case F_GET_SEALS:
#endif
            return 0;
        default:
            return 1;
    }
}

int __wrap_fcntl(int fd, int cmd, ...) {
    long arg = 0;
    if (fcntl_takes_arg(cmd)) {
        va_list va;
        va_start(va, cmd);
        arg = va_arg(va, long);
        va_end(va);
    }
#if defined(__NR_fcntl64)
    return (int)syscall(__NR_fcntl64, fd, cmd, arg);
#else
    return (int)syscall(__NR_fcntl, fd, cmd, arg);
#endif
}

int __wrap_fcntl64(int fd, int cmd, ...) {
    long arg = 0;
    if (fcntl_takes_arg(cmd)) {
        va_list va;
        va_start(va, cmd);
        arg = va_arg(va, long);
        va_end(va);
    }
#if defined(F_GETLK64) && defined(F_SETLK64) && defined(F_SETLKW64) && (F_GETLK64 != F_GETLK)
    if (cmd == F_GETLK) {
        cmd = F_GETLK64;
    } else if (cmd == F_SETLK) {
        cmd = F_SETLK64;
    } else if (cmd == F_SETLKW) {
        cmd = F_SETLKW64;
    }
#endif
#if defined(__NR_fcntl64)
    return (int)syscall(__NR_fcntl64, fd, cmd, arg);
#else
    return (int)syscall(__NR_fcntl, fd, cmd, arg);
#endif
}

// 3. Wrap copy_file_range (introduced in GLIBC 2.27, kernel 4.5)
// Kindle OS 5.14 kernel 3.0.35 does not support this syscall.
// Returning ENOSYS prompts Rust std::io::copy to fall back to regular read/write loop.
loff_t __wrap_copy_file_range(
    int fd_in,
    loff_t *off_in,
    int fd_out,
    loff_t *off_out,
    size_t len,
    unsigned int flags
) {
    (void)fd_in;
    (void)off_in;
    (void)fd_out;
    (void)off_out;
    (void)len;
    (void)flags;
    errno = ENOSYS;
    return -1;
}

// 4. Provide local getrandom & getentropy implementation
// Kindle OS 5.14 kernel is Linux 3.0.35, which lacks SYS_getrandom syscall.
// Cache a single process-wide O_CLOEXEC /dev/urandom FD guarded by a mutex so
// getrandom() avoids per-call open/close churn and transient EMFILE aborts.
static pthread_mutex_t g_urandom_mu = PTHREAD_MUTEX_INITIALIZER;
static int g_urandom_fd = -1;

static int ensure_urandom_fd_locked(void) {
    if (g_urandom_fd < 0) {
        int fd;
        do {
            fd = open("/dev/urandom", O_RDONLY | O_CLOEXEC);
        } while (fd < 0 && errno == EINTR);
        if (fd < 0) {
            return -1;
        }
        g_urandom_fd = fd;
    }
    return g_urandom_fd;
}

ssize_t getrandom(void *buf, size_t buflen, unsigned int flags) {
    (void)flags;
    if (buflen == 0) {
        return 0;
    }
    if (buf == NULL) {
        errno = EFAULT;
        return -1;
    }

    pthread_mutex_lock(&g_urandom_mu);
    int fd = ensure_urandom_fd_locked();
    if (fd < 0) {
        int saved_errno = errno;
        pthread_mutex_unlock(&g_urandom_mu);
        errno = saved_errno;
        return -1;
    }

    size_t total = 0;
    int retried_ebadf = 0;
    while (total < buflen) {
        ssize_t n = read(fd, (char *)buf + total, buflen - total);
        if (n < 0) {
            if (errno == EINTR) {
                continue;
            }
            if (errno == EBADF && !retried_ebadf) {
                retried_ebadf = 1;
                g_urandom_fd = -1;
                fd = ensure_urandom_fd_locked();
                if (fd >= 0) {
                    continue;
                }
            }
            int saved_errno = errno;
            pthread_mutex_unlock(&g_urandom_mu);
            errno = saved_errno;
            return -1;
        }
        if (n == 0) {
            pthread_mutex_unlock(&g_urandom_mu);
            errno = EIO;
            return -1;
        }
        total += (size_t)n;
    }
    pthread_mutex_unlock(&g_urandom_mu);
    return (ssize_t)total;
}

int getentropy(void *buffer, size_t length) {
    if (length > 256U) {
        errno = EIO;
        return -1;
    }
    return getrandom(buffer, length, 0) == (ssize_t)length ? 0 : -1;
}

// 5. Fallback stubs for kernel 4.x+ syscalls not present in Linux 3.0.35
int statx(int dirfd, const char *pathname, int flags, unsigned int mask, void *statxbuf) {
    (void)dirfd;
    (void)pathname;
    (void)flags;
    (void)mask;
    (void)statxbuf;
    errno = ENOSYS;
    return -1;
}

int renameat2(
    int olddirfd,
    const char *oldpath,
    int newdirfd,
    const char *newpath,
    unsigned int flags
) {
    (void)olddirfd;
    (void)oldpath;
    (void)newdirfd;
    (void)newpath;
    (void)flags;
    errno = ENOSYS;
    return -1;
}

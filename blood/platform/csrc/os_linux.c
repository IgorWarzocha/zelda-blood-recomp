#define _GNU_SOURCE

#include <dlfcn.h>
#include <errno.h>
#include <fcntl.h>
#include <linux/futex.h>
#include <sched.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#include <sys/mman.h>
#include <sys/prctl.h>
#include <sys/syscall.h>
#include <time.h>
#include <unistd.h>

static int32_t zplat_neg_errno(void) {
    int e = errno;
    return e > 0 ? -(int32_t)e : -EIO;
}

uint64_t zplat_mmap(
    uint64_t addr_hint,
    uint64_t len,
    int32_t prot,
    int32_t flags,
    int32_t fd,
    int64_t offset,
    int32_t *out_errno
) {
    void *p = mmap(
        (void *)(uintptr_t)addr_hint,
        (size_t)len,
        prot,
        flags,
        fd,
        (off_t)offset
    );
    if (p == MAP_FAILED) {
        if (out_errno != NULL) {
            int e = errno;
            *out_errno = e > 0 ? (int32_t)e : EIO;
        }
        return 0;
    }
    if (out_errno != NULL) {
        *out_errno = 0;
    }
    return (uint64_t)(uintptr_t)p;
}

int32_t zplat_munmap(uint64_t addr, uint64_t len) {
    if (munmap((void *)(uintptr_t)addr, (size_t)len) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

int32_t zplat_mprotect(uint64_t addr, uint64_t len, int32_t prot) {
    if (mprotect((void *)(uintptr_t)addr, (size_t)len, prot) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

uint64_t zplat_mremap(
    uint64_t old_addr,
    uint64_t old_len,
    uint64_t new_len,
    int32_t flags,
    uint64_t new_addr,
    int32_t *out_errno
) {
    void *p;
    if ((flags & MREMAP_FIXED) != 0) {
        p = mremap(
            (void *)(uintptr_t)old_addr,
            (size_t)old_len,
            (size_t)new_len,
            flags,
            (void *)(uintptr_t)new_addr
        );
    } else {
        p = mremap(
            (void *)(uintptr_t)old_addr,
            (size_t)old_len,
            (size_t)new_len,
            flags
        );
    }
    if (p == MAP_FAILED) {
        if (out_errno != NULL) {
            int e = errno;
            *out_errno = e > 0 ? (int32_t)e : EIO;
        }
        return 0;
    }
    if (out_errno != NULL) {
        *out_errno = 0;
    }
    return (uint64_t)(uintptr_t)p;
}

int32_t zplat_madvise(uint64_t addr, uint64_t len, int32_t advice) {
    if (madvise((void *)(uintptr_t)addr, (size_t)len, advice) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

int32_t zplat_memfd_create(const char *name, uint32_t flags) {
    int fd = memfd_create(name != NULL ? name : "zplat", flags);
    if (fd < 0) {
        return zplat_neg_errno();
    }
    return (int32_t)fd;
}

int32_t zplat_close(int32_t fd) {
    if (close(fd) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

int32_t zplat_ftruncate(int32_t fd, int64_t len) {
    if (ftruncate(fd, (off_t)len) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

int32_t zplat_mem_read(uint64_t addr, uint8_t *dst, size_t len) {
    if (len == 0) {
        return 0;
    }
    if (addr == 0 || dst == NULL) {
        return -EINVAL;
    }
    memcpy(dst, (const void *)(uintptr_t)addr, len);
    return 0;
}

int32_t zplat_mem_write(uint64_t addr, const uint8_t *src, size_t len) {
    if (len == 0) {
        return 0;
    }
    if (addr == 0 || src == NULL) {
        return -EINVAL;
    }
    memcpy((void *)(uintptr_t)addr, src, len);
    return 0;
}

/* Fixes the size of a memfd made with MFD_ALLOW_SEALING, which the graphics
   driver asks for before it shares the pages. */
int32_t zplat_seal_size(int32_t fd) {
    if (fcntl(fd, F_ADD_SEALS, F_SEAL_SHRINK | F_SEAL_GROW) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

/* Reads from the file until `len` bytes are in place or it ends. Gives the
   count, or a negative error number. */
int64_t zplat_read_file(int32_t fd, uint64_t offset, uint64_t addr, uint64_t len) {
    uint64_t done = 0;
    while (done < len) {
        ssize_t got = pread(fd, (void *)(uintptr_t)(addr + done), len - done, (off_t)(offset + done));
        if (got < 0) {
            if (errno == EINTR) {
                continue;
            }
            return -(int64_t)errno;
        }
        if (got == 0) {
            break;
        }
        done += (uint64_t)got;
    }
    return (int64_t)done;
}

int32_t zplat_set_thread_name(const char *name) {
    char buf[16];
    memset(buf, 0, sizeof(buf));
    if (name != NULL) {
        size_t n = strnlen(name, sizeof(buf) - 1);
        memcpy(buf, name, n);
    }
    if (prctl(PR_SET_NAME, buf, 0, 0, 0) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

int32_t zplat_get_thread_name(uint8_t *dst, size_t cap) {
    char buf[16];
    memset(buf, 0, sizeof(buf));
    if (prctl(PR_GET_NAME, buf, 0, 0, 0) != 0) {
        return zplat_neg_errno();
    }
    size_t n = strnlen(buf, sizeof(buf));
    if (n > cap) {
        n = cap;
    }
    if (n > 0 && dst != NULL) {
        memcpy(dst, buf, n);
    }
    return (int32_t)n;
}

uint64_t zplat_monotonic_ns(void) {
    struct timespec ts;
    if (clock_gettime(CLOCK_MONOTONIC, &ts) != 0) {
        return 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

uint64_t zplat_thread_cpu_ns(int32_t *out_errno) {
    struct timespec ts;
    if (clock_gettime(CLOCK_THREAD_CPUTIME_ID, &ts) != 0) {
        if (out_errno != NULL) {
            int e = errno;
            *out_errno = e > 0 ? (int32_t)e : EIO;
        }
        return 0;
    }
    if (out_errno != NULL) {
        *out_errno = 0;
    }
    return (uint64_t)ts.tv_sec * 1000000000ULL + (uint64_t)ts.tv_nsec;
}

int32_t zplat_set_timerslack(uint64_t ns) {
    if (prctl(PR_SET_TIMERSLACK, (unsigned long)ns, 0, 0, 0) != 0) {
        return zplat_neg_errno();
    }
    return 0;
}

int32_t zplat_wait_ns(uint64_t ns) {
    struct timespec req;
    req.tv_sec = (time_t)(ns / 1000000000ULL);
    req.tv_nsec = (long)(ns % 1000000000ULL);
    while (nanosleep(&req, &req) == -1) {
        if (errno != EINTR) {
            return zplat_neg_errno();
        }
    }
    return 0;
}

int32_t zplat_sleep_ns(uint64_t ns) {
    const uint64_t spin_ns = 100000ULL;
    uint64_t start = zplat_monotonic_ns();
    if (start == 0) {
        return -EIO;
    }
    uint64_t end = start + ns;
    if (ns > spin_ns) {
        uint64_t at = end - spin_ns;
        struct timespec when;
        when.tv_sec = (time_t)(at / 1000000000ULL);
        when.tv_nsec = (long)(at % 1000000000ULL);
        int rc;
        do {
            rc = clock_nanosleep(CLOCK_MONOTONIC, TIMER_ABSTIME, &when, NULL);
        } while (rc == EINTR);
        if (rc != 0) {
            return -(int32_t)rc;
        }
    }
    while (zplat_monotonic_ns() < end) {
        sched_yield();
    }
    return 0;
}

uint64_t zplat_dlopen(const char *path, int32_t flags) {
    const char *effective = (path != NULL && path[0] != '\0') ? path : NULL;
    void *h = dlopen(effective, flags);
    return (uint64_t)(uintptr_t)h;
}

uint64_t zplat_dlsym(uint64_t handle, const char *symbol) {
    if (symbol == NULL) {
        return 0;
    }
    void *p = dlsym((void *)(uintptr_t)handle, symbol);
    return (uint64_t)(uintptr_t)p;
}

int32_t zplat_dlclose(uint64_t handle) {
    if (handle == 0) {
        return -EINVAL;
    }
    return dlclose((void *)(uintptr_t)handle) == 0 ? 0 : -EIO;
}

int32_t zplat_futex_wait(uint64_t addr, uint32_t expected, int64_t timeout_ns) {
    if (addr == 0) {
        return -EINVAL;
    }
    struct timespec ts;
    struct timespec *ts_ptr = NULL;
    if (timeout_ns >= 0) {
        ts.tv_sec = (time_t)(timeout_ns / 1000000000LL);
        ts.tv_nsec = (long)(timeout_ns % 1000000000LL);
        ts_ptr = &ts;
    }
    long rc = syscall(
        SYS_futex,
        (uint32_t *)(uintptr_t)addr,
        FUTEX_WAIT_PRIVATE,
        expected,
        ts_ptr,
        NULL,
        0
    );
    if (rc == 0) {
        return 0;
    }
    return zplat_neg_errno();
}

int32_t zplat_futex_wake(uint64_t addr, int32_t count) {
    if (addr == 0) {
        return -EINVAL;
    }
    long rc = syscall(
        SYS_futex,
        (uint32_t *)(uintptr_t)addr,
        FUTEX_WAKE_PRIVATE,
        count,
        NULL,
        NULL,
        0
    );
    if (rc < 0) {
        return zplat_neg_errno();
    }
    return (int32_t)rc;
}

uint32_t zplat_gettid(void) {
    long tid = syscall(SYS_gettid);
    return tid > 0 ? (uint32_t)tid : 0;
}

uint64_t zplat_page_size(void) {
    long ps = sysconf(_SC_PAGESIZE);
    return ps > 0 ? (uint64_t)ps : 4096ULL;
}

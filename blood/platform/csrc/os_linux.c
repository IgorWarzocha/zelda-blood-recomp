#define _GNU_SOURCE

#include <errno.h>
#include <fcntl.h>
#include <stddef.h>
#include <stdint.h>
#include <sys/mman.h>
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

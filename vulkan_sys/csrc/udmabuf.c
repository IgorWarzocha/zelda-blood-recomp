/* Turn part of a sealed memfd into a DMA-BUF the GPU driver can import. */
#define _GNU_SOURCE
#include <errno.h>
#include <fcntl.h>
#include <linux/udmabuf.h>
#include <pthread.h>
#include <stdint.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <unistd.h>

static int g_udmabuf = -1;
static pthread_once_t g_once = PTHREAD_ONCE_INIT;
static void open_udmabuf(void) {
    int fd = open("/dev/udmabuf", O_RDWR | O_CLOEXEC);
    g_udmabuf = fd < 0 ? -errno : fd;
}

/* The new descriptor, or a negative errno. */
int32_t zvk_export_memfd(int32_t memfd, uint64_t offset, uint64_t size) {
    pthread_once(&g_once, open_udmabuf);
    if (g_udmabuf < 0) return g_udmabuf;
    struct udmabuf_create request = { (uint32_t)memfd, UDMABUF_FLAGS_CLOEXEC, offset, size };
    int fd = ioctl(g_udmabuf, UDMABUF_CREATE, &request);
    return fd < 0 ? -errno : fd;
}

/* Several (offset, size) runs of one memfd, back to back in one DMA-BUF. */
int32_t zvk_export_memfd_runs(int32_t memfd, const uint64_t *runs, uint64_t count) {
    pthread_once(&g_once, open_udmabuf);
    if (g_udmabuf < 0) return g_udmabuf;
    if (count == 0 || count > 1024) return -EINVAL;
    struct udmabuf_create_list *request = calloc(1, sizeof *request + count * sizeof request->list[0]);
    if (!request) return -ENOMEM;
    request->flags = UDMABUF_FLAGS_CLOEXEC;
    request->count = (uint32_t)count;
    for (uint64_t i = 0; i < count; i++) {
        request->list[i].memfd = (uint32_t)memfd;
        request->list[i].offset = runs[2 * i];
        request->list[i].size = runs[2 * i + 1];
    }
    int fd = ioctl(g_udmabuf, UDMABUF_CREATE_LIST, request);
    int error = errno;
    free(request);
    return fd < 0 ? -error : fd;
}

void zvk_close_fd(int32_t fd) { close(fd); }

/* Where the first page at or after `at` that holds anything is, or the
 * largest offset when there is none. */
uint64_t zvk_next_data(int32_t memfd, uint64_t at) {
    off_t found = lseek(memfd, (off_t)at, SEEK_DATA);
    return found < 0 ? UINT64_MAX : (uint64_t)found;
}

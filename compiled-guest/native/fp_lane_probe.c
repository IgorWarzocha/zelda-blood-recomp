#include "simd.h"

#include <fcntl.h>
#include <stdatomic.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/mman.h>
#include <unistd.h>

// Private live receipt. A fresh mapping begins with an eight-byte magic and a
// uint64_t census flag, then little-endian uint64_t[route][shape][op][mask].
// For a repair/full fallback, popcount(mask) gives the actual scalar lanes.
typedef struct {
    char magic[8];
    uint64_t div_census;
    _Atomic uint64_t rows[CG_FP_LANE_ROUTES][CG_FP_LANE_SHAPES][FOP_COUNT][16];
} FpLaneProbe;

_Static_assert(sizeof(FpLaneProbe) ==
    sizeof(uint64_t) * (2 + CG_FP_LANE_ROUTES * CG_FP_LANE_SHAPES * FOP_COUNT * 16),
    "FP lane receipt layout");

static FpLaneProbe *probe;

__attribute__((constructor)) static void open_probe(void) {
    const char *path = getenv("ZELDA_CG_FP_LANES");
    if (!path || !*path) return;
    int fd = open(path, O_RDWR | O_CLOEXEC | O_CREAT | O_EXCL, 0600);
    if (fd < 0) {
        perror("ZELDA_CG_FP_LANES open");
        return;
    }
    if (ftruncate(fd, sizeof(*probe)) == 0) {
        void *mapping = mmap(NULL, sizeof(*probe), PROT_READ | PROT_WRITE, MAP_SHARED, fd, 0);
        if (mapping == MAP_FAILED) perror("ZELDA_CG_FP_LANES mmap");
        else probe = mapping;
    } else {
        perror("ZELDA_CG_FP_LANES size");
    }
    close(fd);
    if (!probe) return;
#ifdef CG_FP_LANE_FDIV_CENSUS
    probe->div_census = 1;
#endif
    memcpy(probe->magic, "CGFPLN1", sizeof(probe->magic));
}

__attribute__((destructor)) static void close_probe(void) {
    if (probe) munmap(probe, sizeof(*probe));
}

void cg_fp_lane_observe(enum CgFpLaneRoute route, enum CgFpLaneShape shape,
                        unsigned op, unsigned mask) {
    if (probe)
        atomic_fetch_add_explicit(&probe->rows[route][shape][op][mask], 1, memory_order_relaxed);
}

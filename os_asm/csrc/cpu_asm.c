// Reads and writes of guest memory that other guest threads may see halfway.

#include <stddef.h>
#include <stdint.h>
#include <string.h>

uint32_t zasm_atomic_add32(uint64_t address, uint32_t value) {
    return __atomic_fetch_add((uint32_t *)address, value, __ATOMIC_ACQ_REL);
}

// Whether it held what was expected; says what it did hold.
uint32_t zasm_swap32(uint64_t address, uint32_t *expected, uint32_t value) {
    return __atomic_compare_exchange_n((uint32_t *)address, expected, value, 0, __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE);
}

// Aligned words go over whole, as the guest's own accesses do.
#define EACH(word)                                                              \
    for (; len >= sizeof(word) && at % sizeof(word) == 0; at += sizeof(word), bytes += sizeof(word), len -= sizeof(word))

void zasm_atomic_read_bytes(uint64_t at, uint8_t *bytes, size_t len) {
    while (len > 0) {
        EACH(uint64_t) {
            uint64_t v = __atomic_load_n((uint64_t *)at, __ATOMIC_RELAXED);
            memcpy(bytes, &v, sizeof v);
        }
        if (len >= 4 && at % 4 == 0) {
            uint32_t v = __atomic_load_n((uint32_t *)at, __ATOMIC_RELAXED);
            memcpy(bytes, &v, sizeof v);
            at += 4, bytes += 4, len -= 4;
        } else if (len >= 2 && at % 2 == 0) {
            uint16_t v = __atomic_load_n((uint16_t *)at, __ATOMIC_RELAXED);
            memcpy(bytes, &v, sizeof v);
            at += 2, bytes += 2, len -= 2;
        } else if (len > 0) {
            *bytes = __atomic_load_n((uint8_t *)at, __ATOMIC_RELAXED);
            at++, bytes++, len--;
        }
    }
}

void zasm_atomic_write_bytes(uint64_t at, const uint8_t *bytes, size_t len) {
    while (len > 0) {
        EACH(uint64_t) {
            uint64_t v;
            memcpy(&v, bytes, sizeof v);
            __atomic_store_n((uint64_t *)at, v, __ATOMIC_RELAXED);
        }
        if (len >= 4 && at % 4 == 0) {
            uint32_t v;
            memcpy(&v, bytes, sizeof v);
            __atomic_store_n((uint32_t *)at, v, __ATOMIC_RELAXED);
            at += 4, bytes += 4, len -= 4;
        } else if (len >= 2 && at % 2 == 0) {
            uint16_t v;
            memcpy(&v, bytes, sizeof v);
            __atomic_store_n((uint16_t *)at, v, __ATOMIC_RELAXED);
            at += 2, bytes += 2, len -= 2;
        } else if (len > 0) {
            __atomic_store_n((uint8_t *)at, *bytes, __ATOMIC_RELAXED);
            at++, bytes++, len--;
        }
    }
}

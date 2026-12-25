// The interface's letters, drawn ahead of time (assets/NOTICE).

#include <stddef.h>
#include <stdint.h>
#include <string.h>

static const uint8_t small[] = {
#embed "../assets/roboto-18.alpha"
};
static const uint8_t medium[] = {
#embed "../assets/roboto-20.alpha"
};
static const uint8_t large[] = {
#embed "../assets/roboto-26.alpha"
};
static const uint8_t huge[] = {
#embed "../assets/roboto-32.alpha"
};

static const struct {
    const uint8_t *data;
    size_t size;
} fonts[] = {{small, sizeof small}, {medium, sizeof medium}, {large, sizeof large}, {huge, sizeof huge}};

// Copies font `which` to `out`; gives its size.
uint64_t zply_font(uint32_t which, uint8_t *out, size_t room) {
    if (which >= sizeof fonts / sizeof *fonts) return 0;
    if (fonts[which].size <= room) memcpy(out, fonts[which].data, fonts[which].size);
    return fonts[which].size;
}

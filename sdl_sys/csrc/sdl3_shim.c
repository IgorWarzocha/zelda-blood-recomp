#include <SDL3/SDL.h>
#include <SDL3/SDL_vulkan.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>
#ifdef __linux__
#include <fcntl.h>
#include <linux/input.h>
#include <stdlib.h>
#include <sys/ioctl.h>
#include <unistd.h>
#endif

// Flat event kind tags matching `sdl_sys.EVENT_*` constants in Blood.
enum {
    ZSDL_EVENT_NONE = 0,
    ZSDL_EVENT_QUIT = 1,
    ZSDL_EVENT_KEY_DOWN = 2,
    ZSDL_EVENT_KEY_UP = 3,
    ZSDL_EVENT_MOUSE_MOTION = 4,
    ZSDL_EVENT_MOUSE_BUTTON_DOWN = 5,
    ZSDL_EVENT_MOUSE_BUTTON_UP = 6,
    ZSDL_EVENT_WINDOW_RESIZED = 7,
    ZSDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED = 8,
    ZSDL_EVENT_WINDOW_FOCUS_GAINED = 9,
    ZSDL_EVENT_WINDOW_FOCUS_LOST = 10,
    ZSDL_EVENT_WINDOW_CLOSE_REQUESTED = 11,
    ZSDL_EVENT_GAMEPAD_ADDED = 12,
    ZSDL_EVENT_GAMEPAD_REMOVED = 13,
    ZSDL_EVENT_GAMEPAD_BUTTON_DOWN = 14,
    ZSDL_EVENT_GAMEPAD_BUTTON_UP = 15,
    ZSDL_EVENT_GAMEPAD_AXIS_MOTION = 16,
    ZSDL_EVENT_GAMEPAD_SENSOR_UPDATE = 17,
    ZSDL_EVENT_OTHER = 255
};

typedef struct ZsdlPixelSize {
    int32_t width;
    int32_t height;
} ZsdlPixelSize;

typedef struct ZsdlEvent {
    uint64_t timestamp_ns;
    uint64_t sensor_timestamp_ns;
    uint32_t kind;
    uint32_t raw_type;
    uint32_t window_id;
    uint32_t which;
    uint32_t scancode;
    uint32_t keycode;
    int32_t data1;
    int32_t data2;
    float x;
    float y;
    float xrel;
    float yrel;
    float sensor_x;
    float sensor_y;
    float sensor_z;
    uint32_t mouse_state;
    uint16_t key_mod;
    int16_t axis_value;
    uint8_t button;
    uint8_t down;
    uint8_t repeat;
    uint8_t clicks;
} ZsdlEvent;

_Static_assert(sizeof(ZsdlPixelSize) == 8, "ZsdlPixelSize must be 8 bytes");
_Static_assert(sizeof(ZsdlEvent) == 88, "ZsdlEvent must be 88 bytes with no padding");

// --- Init / Quit / Error ---

int32_t zsdl_init(uint32_t flags) {
    return SDL_Init((SDL_InitFlags)flags) ? 0 : -1;
}

void zsdl_quit(void) {
    SDL_Quit();
}

size_t zsdl_get_error(uint8_t *buf, size_t cap) {
    const char *err = SDL_GetError();
    if (err == NULL || buf == NULL || cap == 0) {
        return 0;
    }
    size_t len = strlen(err);
    if (len > cap) {
        len = cap;
    }
    memcpy(buf, err, len);
    return len;
}

// --- Window & Vulkan Surface ---

uint64_t zsdl_create_window(const char *title, int32_t width, int32_t height, uint64_t flags) {
    if (title == NULL || width <= 0 || height <= 0) {
        return 0;
    }
    SDL_Window *win = SDL_CreateWindow(title, (int)width, (int)height, (SDL_WindowFlags)flags);
    return (uint64_t)(uintptr_t)win;
}

void zsdl_destroy_window(uint64_t window) {
    if (window == 0) {
        return;
    }
    SDL_DestroyWindow((SDL_Window *)(uintptr_t)window);
}

int32_t zsdl_window_size_pixels(uint64_t window, ZsdlPixelSize *out_size) {
    if (window == 0 || out_size == NULL) {
        return -1;
    }
    int w = 0;
    int h = 0;
    if (!SDL_GetWindowSizeInPixels((SDL_Window *)(uintptr_t)window, &w, &h)) {
        return -1;
    }
    out_size->width = (int32_t)w;
    out_size->height = (int32_t)h;
    return 0;
}

int32_t zsdl_set_window_title(uint64_t window, const char *title) {
    if (window == 0 || title == NULL) {
        return -1;
    }
    return SDL_SetWindowTitle((SDL_Window *)(uintptr_t)window, title) ? 0 : -1;
}

int64_t zsdl_vulkan_instance_extensions(uint8_t *buf, size_t cap) {
    Uint32 count = 0;
    char const *const *exts = SDL_Vulkan_GetInstanceExtensions(&count);
    if (exts == NULL) {
        return -1;
    }
    if (count == 0) {
        return 0;
    }
    if (buf == NULL || cap == 0) {
        return -1;
    }
    size_t pos = 0;
    for (Uint32 i = 0; i < count; i++) {
        const char *name = exts[i];
        if (name == NULL) {
            continue;
        }
        size_t len = strlen(name);
        size_t sep = (pos > 0) ? 1 : 0;
        if (pos + sep + len > cap) {
            return -1;
        }
        if (sep != 0) {
            buf[pos++] = '\n';
        }
        memcpy(buf + pos, name, len);
        pos += len;
    }
    return (int64_t)pos;
}

uint64_t zsdl_vulkan_create_surface(uint64_t window, uint64_t vk_instance) {
    if (window == 0 || vk_instance == 0) {
        return 0;
    }
    VkSurfaceKHR surface = (VkSurfaceKHR)0;
    bool ok = SDL_Vulkan_CreateSurface(
        (SDL_Window *)(uintptr_t)window,
        (VkInstance)(uintptr_t)vk_instance,
        NULL,
        &surface
    );
    if (!ok) {
        return 0;
    }
    return (uint64_t)(uintptr_t)surface;
}

int32_t zsdl_set_hint(const char *name, const char *value) {
    return SDL_SetHint(name, value) ? 0 : -1;
}

int32_t zsdl_set_fullscreen(uint64_t window, int32_t on) {
    SDL_Window *win = (SDL_Window *)(uintptr_t)window;
    bool ok = SDL_SetWindowFullscreen(win, on != 0);
    SDL_SyncWindow(win);
    return ok ? 0 : -1;
}

uint64_t zsdl_window_flags(uint64_t window) {
    return (uint64_t)SDL_GetWindowFlags((SDL_Window *)(uintptr_t)window);
}

// Makes the window this many pixels large, whatever the display's scale.
int32_t zsdl_set_window_pixels(uint64_t window, int32_t width, int32_t height) {
    SDL_Window *win = (SDL_Window *)(uintptr_t)window;
    float scale = SDL_GetWindowDisplayScale(win);
    if (!(scale > 0.0f)) {
        scale = 1.0f;
    }
    return SDL_SetWindowSize(win, (int)((float)width / scale + 0.5f), (int)((float)height / scale + 0.5f)) ? 0 : -1;
}

int32_t zsdl_show_window(uint64_t window) {
    if (window == 0) {
        return -1;
    }
    return SDL_ShowWindow((SDL_Window *)(uintptr_t)window) ? 0 : -1;
}

int32_t zsdl_raise_window(uint64_t window) {
    if (window == 0) {
        return -1;
    }
    return SDL_RaiseWindow((SDL_Window *)(uintptr_t)window) ? 0 : -1;
}

// --- Event Polling ---

// Waits up to `ms` milliseconds for an event; 0 only looks.
int32_t zsdl_wait_event(ZsdlEvent *out_event, int32_t ms) {
    if (out_event == NULL) {
        return 0;
    }
    SDL_Event ev;
    if (!(ms > 0 ? SDL_WaitEventTimeout(&ev, ms) : SDL_PollEvent(&ev))) {
        return 0;
    }
    memset(out_event, 0, sizeof(*out_event));
    out_event->raw_type = ev.type;
    out_event->timestamp_ns = ev.common.timestamp;

    switch (ev.type) {
        case SDL_EVENT_QUIT:
            out_event->kind = ZSDL_EVENT_QUIT;
            break;
        case SDL_EVENT_KEY_DOWN:
        case SDL_EVENT_KEY_UP:
            out_event->kind = (ev.type == SDL_EVENT_KEY_DOWN)
                ? ZSDL_EVENT_KEY_DOWN
                : ZSDL_EVENT_KEY_UP;
            out_event->window_id = ev.key.windowID;
            out_event->which = ev.key.which;
            out_event->scancode = (uint32_t)ev.key.scancode;
            out_event->keycode = (uint32_t)ev.key.key;
            out_event->key_mod = (uint16_t)ev.key.mod;
            out_event->down = ev.key.down ? 1u : 0u;
            out_event->repeat = ev.key.repeat ? 1u : 0u;
            break;
        case SDL_EVENT_MOUSE_MOTION:
            out_event->kind = ZSDL_EVENT_MOUSE_MOTION;
            out_event->window_id = ev.motion.windowID;
            out_event->which = ev.motion.which;
            out_event->mouse_state = (uint32_t)ev.motion.state;
            out_event->x = ev.motion.x;
            out_event->y = ev.motion.y;
            out_event->xrel = ev.motion.xrel;
            out_event->yrel = ev.motion.yrel;
            break;
        case SDL_EVENT_MOUSE_BUTTON_DOWN:
        case SDL_EVENT_MOUSE_BUTTON_UP:
            out_event->kind = (ev.type == SDL_EVENT_MOUSE_BUTTON_DOWN)
                ? ZSDL_EVENT_MOUSE_BUTTON_DOWN
                : ZSDL_EVENT_MOUSE_BUTTON_UP;
            out_event->window_id = ev.button.windowID;
            out_event->which = ev.button.which;
            out_event->button = ev.button.button;
            out_event->down = ev.button.down ? 1u : 0u;
            out_event->clicks = ev.button.clicks;
            out_event->x = ev.button.x;
            out_event->y = ev.button.y;
            break;
        case SDL_EVENT_WINDOW_RESIZED:
            out_event->kind = ZSDL_EVENT_WINDOW_RESIZED;
            out_event->window_id = ev.window.windowID;
            out_event->data1 = ev.window.data1;
            out_event->data2 = ev.window.data2;
            break;
        case SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED:
            out_event->kind = ZSDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED;
            out_event->window_id = ev.window.windowID;
            out_event->data1 = ev.window.data1;
            out_event->data2 = ev.window.data2;
            break;
        case SDL_EVENT_WINDOW_FOCUS_GAINED:
            out_event->kind = ZSDL_EVENT_WINDOW_FOCUS_GAINED;
            out_event->window_id = ev.window.windowID;
            break;
        case SDL_EVENT_WINDOW_FOCUS_LOST:
            out_event->kind = ZSDL_EVENT_WINDOW_FOCUS_LOST;
            out_event->window_id = ev.window.windowID;
            break;
        case SDL_EVENT_WINDOW_CLOSE_REQUESTED:
            out_event->kind = ZSDL_EVENT_WINDOW_CLOSE_REQUESTED;
            out_event->window_id = ev.window.windowID;
            break;
        case SDL_EVENT_GAMEPAD_ADDED:
            out_event->kind = ZSDL_EVENT_GAMEPAD_ADDED;
            out_event->which = ev.gdevice.which;
            break;
        case SDL_EVENT_GAMEPAD_REMOVED:
            out_event->kind = ZSDL_EVENT_GAMEPAD_REMOVED;
            out_event->which = ev.gdevice.which;
            break;
        case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
        case SDL_EVENT_GAMEPAD_BUTTON_UP:
            out_event->kind = (ev.type == SDL_EVENT_GAMEPAD_BUTTON_DOWN)
                ? ZSDL_EVENT_GAMEPAD_BUTTON_DOWN
                : ZSDL_EVENT_GAMEPAD_BUTTON_UP;
            out_event->which = ev.gbutton.which;
            out_event->button = ev.gbutton.button;
            out_event->down = ev.gbutton.down ? 1u : 0u;
            break;
        case SDL_EVENT_GAMEPAD_AXIS_MOTION:
            out_event->kind = ZSDL_EVENT_GAMEPAD_AXIS_MOTION;
            out_event->which = ev.gaxis.which;
            out_event->button = ev.gaxis.axis;
            out_event->axis_value = ev.gaxis.value;
            break;
        case SDL_EVENT_GAMEPAD_SENSOR_UPDATE:
            out_event->kind = ZSDL_EVENT_GAMEPAD_SENSOR_UPDATE;
            out_event->which = ev.gsensor.which;
            out_event->data1 = ev.gsensor.sensor;
            out_event->sensor_x = ev.gsensor.data[0];
            out_event->sensor_y = ev.gsensor.data[1];
            out_event->sensor_z = ev.gsensor.data[2];
            out_event->sensor_timestamp_ns = ev.gsensor.sensor_timestamp;
            break;
        default:
            out_event->kind = ZSDL_EVENT_OTHER;
            break;
    }
    return 1;
}

int32_t zsdl_poll_event(ZsdlEvent *out_event) {
    return zsdl_wait_event(out_event, 0);
}

// --- Gamepad ---

typedef struct ZsdlPadInfo {
    uint64_t steam;
    uint32_t vendor;
    uint32_t labels;
    uint32_t rumbles;
    uint32_t is_switch;
    uint32_t senses;
    uint32_t id;
    uint32_t triggers;
    uint32_t _pad;
} ZsdlPadInfo;

typedef struct ZsdlPadState {
    uint32_t buttons;
    uint32_t connected;
    int32_t axes[6];
} ZsdlPadState;

typedef struct ZsdlPadMotion {
    float acceleration[3];
    float rotation[3];
} ZsdlPadMotion;

_Static_assert(sizeof(ZsdlPadInfo) == 40, "ZsdlPadInfo must be 40 bytes");
_Static_assert(sizeof(ZsdlPadState) == 32, "ZsdlPadState must be 32 bytes");
_Static_assert(sizeof(ZsdlPadMotion) == 24, "ZsdlPadMotion must be 24 bytes");
_Static_assert(SDL_GAMEPAD_BUTTON_COUNT <= 32, "a bit for each button");

static SDL_Gamepad *pad_of(uint64_t gamepad) {
    return (SDL_Gamepad *)(uintptr_t)gamepad;
}

#ifdef __linux__
enum { ZSDL_TRIG_SLOTS = 8 };

typedef struct {
    SDL_Gamepad *pad;
    int fd;
    int effect_id;
    bool checked;
    bool supported;
    bool is_sysfs;
} ZsdlLinuxTriggers;

static ZsdlLinuxTriggers zsdl_linux_triggers[ZSDL_TRIG_SLOTS];

static int zsdl_linux_open_trigger_sysfs(const char *dev_path) {
    if (dev_path == NULL) {
        return -1;
    }
    const char *node = strrchr(dev_path, '/');
    node = node ? node + 1 : dev_path;
    char sysfs[256];
    int n = SDL_snprintf(sysfs, sizeof(sysfs),
                         "/sys/class/input/%s/device/device/trigger_rumble",
                         node);
    if (n <= 0 || (size_t)n >= sizeof(sysfs)) {
        return -1;
    }
    return open(sysfs, O_WRONLY | O_CLOEXEC);
}

static bool zsdl_linux_driver_mode3(const char *dev_path) {
    if (dev_path == NULL) {
        return false;
    }
    const char *node = strrchr(dev_path, '/');
    node = node ? node + 1 : dev_path;
    char sysfs[256];
    int n = SDL_snprintf(sysfs, sizeof(sysfs),
                         "/sys/class/input/%s/device/device/driver/module/parameters/trigger_rumble_mode",
                         node);
    if (n <= 0 || (size_t)n >= sizeof(sysfs)) {
        return false;
    }
    int fd = open(sysfs, O_RDONLY | O_CLOEXEC);
    if (fd < 0) {
        return false;
    }
    char buf[16];
    ssize_t got = read(fd, buf, sizeof(buf) - 1);
    close(fd);
    if (got <= 0) {
        return false;
    }
    buf[got] = '\0';
    return atoi(buf) == 3;
}

static ZsdlLinuxTriggers *zsdl_linux_trigger_slot(SDL_Gamepad *pad) {
    ZsdlLinuxTriggers *empty = NULL;
    for (int i = 0; i < ZSDL_TRIG_SLOTS; i++) {
        if (zsdl_linux_triggers[i].pad == pad) {
            return &zsdl_linux_triggers[i];
        }
        if (zsdl_linux_triggers[i].pad == NULL && empty == NULL) {
            empty = &zsdl_linux_triggers[i];
        }
    }
    if (empty == NULL) {
        return NULL;
    }
    empty->pad = pad;
    empty->fd = -1;
    empty->effect_id = -1;
    empty->checked = false;
    empty->supported = false;
    empty->is_sysfs = false;
    return empty;
}

static bool zsdl_linux_trigger_init(SDL_Gamepad *pad, ZsdlLinuxTriggers *slot) {
    if (slot->checked) {
        return slot->supported;
    }
    slot->checked = true;
    const char *path = SDL_GetGamepadPath(pad);
    int sfd = zsdl_linux_open_trigger_sysfs(path);
    if (sfd >= 0) {
        slot->fd = sfd;
        slot->effect_id = -1;
        slot->is_sysfs = true;
        slot->supported = true;
        return true;
    }
    if (!zsdl_linux_driver_mode3(path)) {
        return false;
    }
    int fd = open(path, O_RDWR | O_NONBLOCK | O_CLOEXEC);
    if (fd < 0) {
        return false;
    }
    slot->fd = fd;
    slot->effect_id = -1;
    slot->is_sysfs = false;
    slot->supported = true;
    return true;
}

static bool zsdl_linux_trigger_rumble(SDL_Gamepad *pad, uint16_t left, uint16_t right, uint32_t ms) {
    ZsdlLinuxTriggers *slot = zsdl_linux_trigger_slot(pad);
    if (slot == NULL || !zsdl_linux_trigger_init(pad, slot)) {
        return false;
    }
    if (slot->is_sysfs) {
        unsigned int l = ((uint32_t)left * 100u + 32767u) / 65535u;
        unsigned int r = ((uint32_t)right * 100u + 32767u) / 65535u;
        unsigned int dur = (l == 0 && r == 0) ? 0u : (ms > 5000u ? 5000u : (ms ? ms : 250u));
        char buf[32];
        int n = SDL_snprintf(buf, sizeof(buf), "%u %u %u\n", l, r, dur);
        if (n <= 0 || (size_t)n >= sizeof(buf)) {
            return false;
        }
        return pwrite(slot->fd, buf, (size_t)n, 0) == (ssize_t)n;
    }
    // Fallback for unpatched xone trigger_rumble_mode=3 (direction=0x8000).
    (void)SDL_RumbleGamepad(pad, 0, 0, 0);
    struct ff_effect eff;
    memset(&eff, 0, sizeof(eff));
    eff.type = FF_RUMBLE;
    eff.id = (int16_t)slot->effect_id;
    eff.direction = 0x8000;
    eff.replay.length = 50;
    eff.replay.delay = 0;
    eff.u.rumble.strong_magnitude = left ? left : 1;
    eff.u.rumble.weak_magnitude = right ? right : 1;
    if (ioctl(slot->fd, EVIOCSFF, &eff) < 0) {
        eff.id = -1;
        if (ioctl(slot->fd, EVIOCSFF, &eff) < 0) {
            return false;
        }
    }
    slot->effect_id = eff.id;
    struct input_event ev;
    memset(&ev, 0, sizeof(ev));
    ev.type = EV_FF;
    ev.code = (uint16_t)eff.id;
    ev.value = 1;
    bool ok = write(slot->fd, &ev, sizeof(ev)) == (ssize_t)sizeof(ev);
    ev.value = 0;
    (void)write(slot->fd, &ev, sizeof(ev));
    return ok;
}

static void zsdl_linux_trigger_close(SDL_Gamepad *pad) {
    for (int i = 0; i < ZSDL_TRIG_SLOTS; i++) {
        if (zsdl_linux_triggers[i].pad == pad) {
            if (zsdl_linux_triggers[i].fd >= 0) {
                if (zsdl_linux_triggers[i].supported) {
                    (void)zsdl_linux_trigger_rumble(pad, 0, 0, 0);
                }
                if (!zsdl_linux_triggers[i].is_sysfs && zsdl_linux_triggers[i].effect_id >= 0) {
                    (void)ioctl(zsdl_linux_triggers[i].fd, EVIOCRMFF, zsdl_linux_triggers[i].effect_id);
                }
                close(zsdl_linux_triggers[i].fd);
            }
            memset(&zsdl_linux_triggers[i], 0, sizeof(zsdl_linux_triggers[i]));
            zsdl_linux_triggers[i].fd = -1;
            zsdl_linux_triggers[i].effect_id = -1;
        }
    }
}
#endif

// How many gamepads there are, at most `cap`; -1 when SDL cannot tell.
int32_t zsdl_gamepads(uint32_t *ids, size_t cap) {
    int count = -1;
    SDL_JoystickID *found = SDL_GetGamepads(&count);
    if (found == NULL || count < 0) {
        SDL_free(found);
        return -1;
    }
    if ((size_t)count > cap) {
        count = (int)cap;
    }
    memcpy(ids, found, (size_t)count * sizeof(uint32_t));
    SDL_free(found);
    return count;
}

// GUID, name and serial number on a line each. The serial number needs the
// gamepad open.
size_t zsdl_gamepad_text(uint32_t id, uint64_t gamepad, uint8_t *buf, size_t cap) {
    char guid[33];
    SDL_GUIDToString(SDL_GetGamepadGUIDForID(id), guid, sizeof(guid));
    const char *name = SDL_GetGamepadNameForID(id);
    const char *serial = gamepad ? SDL_GetGamepadSerial(pad_of(gamepad)) : NULL;
    int size = SDL_snprintf((char *)buf, cap, "%s\n%s\n%s", guid, name ? name : "", serial ? serial : "");
    return size < 0 ? 0 : ((size_t)size < cap ? (size_t)size : cap - 1);
}

uint64_t zsdl_open_gamepad(uint32_t id) {
    return (uint64_t)(uintptr_t)SDL_OpenGamepad(id);
}

void zsdl_close_gamepad(uint64_t gamepad) {
    SDL_Gamepad *pad = pad_of(gamepad);
#ifdef __linux__
    zsdl_linux_trigger_close(pad);
#endif
    SDL_CloseGamepad(pad);
}

void zsdl_gamepad_info(uint64_t gamepad, ZsdlPadInfo *info) {
    static const SDL_GamepadButton faces[4] = {
        SDL_GAMEPAD_BUTTON_SOUTH, SDL_GAMEPAD_BUTTON_EAST, SDL_GAMEPAD_BUTTON_WEST, SDL_GAMEPAD_BUTTON_NORTH
    };
    SDL_Gamepad *pad = pad_of(gamepad);
    SDL_GamepadType type = SDL_GetGamepadType(pad);
    SDL_PropertiesID props = SDL_GetGamepadProperties(pad);
    info->steam = SDL_GetGamepadSteamHandle(pad);
    info->vendor = SDL_GetGamepadVendor(pad);
    info->labels = 0;
    for (int i = 0; i < 4; i++) {
        info->labels |= (uint32_t)SDL_GetGamepadButtonLabel(pad, faces[i]) << (8 * i);
    }
    info->rumbles = SDL_GetBooleanProperty(props, SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN, false);
    info->triggers = SDL_GetBooleanProperty(props, SDL_PROP_GAMEPAD_CAP_TRIGGER_RUMBLE_BOOLEAN, false);
#ifdef __linux__
    if (!info->triggers) {
        ZsdlLinuxTriggers *slot = zsdl_linux_trigger_slot(pad);
        if (slot != NULL && zsdl_linux_trigger_init(pad, slot)) {
            info->triggers = 1;
        }
    }
#endif
    info->is_switch = type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO
        || type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT
        || type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT
        || type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR;
    info->senses = SDL_GamepadHasSensor(pad, SDL_SENSOR_GYRO) && SDL_GamepadHasSensor(pad, SDL_SENSOR_ACCEL);
    info->id = SDL_GetGamepadID(pad);
    info->_pad = 0;
}

void zsdl_gamepad_state(uint64_t gamepad, ZsdlPadState *state) {
    static const SDL_GamepadAxis axes[6] = {
        SDL_GAMEPAD_AXIS_LEFTX, SDL_GAMEPAD_AXIS_LEFTY, SDL_GAMEPAD_AXIS_RIGHTX, SDL_GAMEPAD_AXIS_RIGHTY,
        SDL_GAMEPAD_AXIS_LEFT_TRIGGER, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER
    };
    SDL_Gamepad *pad = pad_of(gamepad);
    state->connected = SDL_GamepadConnected(pad);
    state->buttons = 0;
    for (int i = 0; i < SDL_GAMEPAD_BUTTON_COUNT; i++) {
        state->buttons |= (uint32_t)SDL_GetGamepadButton(pad, (SDL_GamepadButton)i) << i;
    }
    for (int i = 0; i < 6; i++) {
        state->axes[i] = SDL_GetGamepadAxis(pad, axes[i]);
    }
}

int32_t zsdl_gamepad_sense(uint64_t gamepad, int32_t on) {
    SDL_Gamepad *pad = pad_of(gamepad);
    bool gyro = SDL_SetGamepadSensorEnabled(pad, SDL_SENSOR_GYRO, on != 0);
    bool accel = SDL_SetGamepadSensorEnabled(pad, SDL_SENSOR_ACCEL, on != 0);
    return gyro && accel;
}

int32_t zsdl_gamepad_motion(uint64_t gamepad, ZsdlPadMotion *motion) {
    SDL_Gamepad *pad = pad_of(gamepad);
    return SDL_GetGamepadSensorData(pad, SDL_SENSOR_ACCEL, motion->acceleration, 3)
        && SDL_GetGamepadSensorData(pad, SDL_SENSOR_GYRO, motion->rotation, 3);
}

int32_t zsdl_gamepad_rumble(uint64_t gamepad, uint16_t low, uint16_t high, uint32_t ms) {
    return SDL_RumbleGamepad(pad_of(gamepad), low, high, ms);
}

int32_t zsdl_gamepad_rumble_triggers(uint64_t gamepad, uint16_t left, uint16_t right, uint32_t ms) {
    SDL_Gamepad *pad = pad_of(gamepad);
    if (SDL_RumbleGamepadTriggers(pad, left, right, ms)) {
        return 1;
    }
#ifdef __linux__
    return zsdl_linux_trigger_rumble(pad, left, right, ms) ? 1 : 0;
#else
    return 0;
#endif
}

int32_t zsdl_gamepad_effect(uint64_t gamepad, const uint8_t *packet, size_t size) {
    return SDL_SendGamepadEffect(pad_of(gamepad), packet, (int)size);
}

int32_t zsdl_hold_mouse(uint64_t window, int32_t on) {
    return SDL_SetWindowRelativeMouseMode((SDL_Window *)(uintptr_t)window, on != 0);
}

// --- Sound ---

static SDL_AudioStream *sound_of(uint64_t sound) {
    return (SDL_AudioStream *)(uintptr_t)sound;
}

uint64_t zsdl_sound_open(int32_t rate, int32_t block) {
    // Speakers that take sound in pieces the blocks do not fill evenly click.
    // A size the player set in the environment wins.
    char frames[16];
    SDL_snprintf(frames, sizeof(frames), "%d", (int)block);
    SDL_SetHintWithPriority(SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, frames, SDL_HINT_DEFAULT);
    SDL_AudioSpec spec = { SDL_AUDIO_F32, 2, rate };
    SDL_AudioStream *stream =
        SDL_OpenAudioDeviceStream(SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &spec, NULL, NULL);
    if (stream != NULL && !SDL_ResumeAudioStreamDevice(stream)) {
        SDL_DestroyAudioStream(stream);
        stream = NULL;
    }
    return (uint64_t)(uintptr_t)stream;
}

void zsdl_sound_close(uint64_t sound) {
    SDL_DestroyAudioStream(sound_of(sound));
}

int32_t zsdl_sound_period(uint64_t sound, int32_t rate) {
    SDL_AudioSpec spec;
    int frames = 0;
    if (!SDL_GetAudioDeviceFormat(SDL_GetAudioStreamDevice(sound_of(sound)), &spec, &frames) || spec.freq <= 0) {
        return 0;
    }
    return (int32_t)((int64_t)frames * rate / spec.freq);
}

int32_t zsdl_sound_put(uint64_t sound, const float *samples, size_t count) {
    return SDL_PutAudioStreamData(sound_of(sound), samples, (int)(count * sizeof(float)));
}

int32_t zsdl_sound_queued(uint64_t sound) {
    return SDL_GetAudioStreamQueued(sound_of(sound)) / (int)(2 * sizeof(float));
}

void zsdl_sound_clear(uint64_t sound) {
    SDL_ClearAudioStream(sound_of(sound));
}

#include <SDL3/SDL.h>
#include <SDL3/SDL_vulkan.h>
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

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

_Static_assert(sizeof(ZsdlPadInfo) == 32, "ZsdlPadInfo must be 32 bytes");
_Static_assert(sizeof(ZsdlPadState) == 32, "ZsdlPadState must be 32 bytes");
_Static_assert(sizeof(ZsdlPadMotion) == 24, "ZsdlPadMotion must be 24 bytes");
_Static_assert(SDL_GAMEPAD_BUTTON_COUNT <= 32, "a bit for each button");

static SDL_Gamepad *pad_of(uint64_t gamepad) {
    return (SDL_Gamepad *)(uintptr_t)gamepad;
}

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
    SDL_CloseGamepad(pad_of(gamepad));
}

void zsdl_gamepad_info(uint64_t gamepad, ZsdlPadInfo *info) {
    static const SDL_GamepadButton faces[4] = {
        SDL_GAMEPAD_BUTTON_SOUTH, SDL_GAMEPAD_BUTTON_EAST, SDL_GAMEPAD_BUTTON_WEST, SDL_GAMEPAD_BUTTON_NORTH
    };
    SDL_Gamepad *pad = pad_of(gamepad);
    SDL_GamepadType type = SDL_GetGamepadType(pad);
    info->steam = SDL_GetGamepadSteamHandle(pad);
    info->vendor = SDL_GetGamepadVendor(pad);
    info->labels = 0;
    for (int i = 0; i < 4; i++) {
        info->labels |= (uint32_t)SDL_GetGamepadButtonLabel(pad, faces[i]) << (8 * i);
    }
    info->rumbles = SDL_GetBooleanProperty(SDL_GetGamepadProperties(pad), SDL_PROP_GAMEPAD_CAP_RUMBLE_BOOLEAN, false);
    info->is_switch = type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_PRO
        || type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_LEFT
        || type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_RIGHT
        || type == SDL_GAMEPAD_TYPE_NINTENDO_SWITCH_JOYCON_PAIR;
    info->senses = SDL_GamepadHasSensor(pad, SDL_SENSOR_GYRO) && SDL_GamepadHasSensor(pad, SDL_SENSOR_ACCEL);
    info->id = SDL_GetGamepadID(pad);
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

int32_t zsdl_gamepad_rumble_triggers(uint64_t gamepad, uint16_t both, uint32_t ms) {
    return SDL_RumbleGamepadTriggers(pad_of(gamepad), both, both, ms);
}

int32_t zsdl_gamepad_effect(uint64_t gamepad, const uint8_t *packet, size_t size) {
    return SDL_SendGamepadEffect(pad_of(gamepad), packet, (int)size);
}

int32_t zsdl_hold_mouse(uint64_t window, int32_t on) {
    return SDL_SetWindowRelativeMouseMode((SDL_Window *)(uintptr_t)window, on != 0);
}

// --- Audio Stream ---

uint64_t zsdl_open_audio_stream(int32_t freq, int32_t channels) {
    if (freq <= 0 || channels <= 0) {
        return 0;
    }
    SDL_AudioSpec spec;
    spec.format = SDL_AUDIO_F32;
    spec.channels = (int)channels;
    spec.freq = (int)freq;
    SDL_AudioStream *stream = SDL_OpenAudioDeviceStream(
        SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK,
        &spec,
        NULL,
        NULL
    );
    return (uint64_t)(uintptr_t)stream;
}

void zsdl_destroy_audio_stream(uint64_t stream) {
    if (stream == 0) {
        return;
    }
    SDL_DestroyAudioStream((SDL_AudioStream *)(uintptr_t)stream);
}

int32_t zsdl_put_audio_f32(uint64_t stream, const float *samples, size_t sample_count) {
    if (stream == 0) {
        return -1;
    }
    if (sample_count == 0) {
        return 0;
    }
    if (samples == NULL || sample_count > (size_t)(INT32_MAX / (int32_t)sizeof(float))) {
        return -1;
    }
    int byte_len = (int)(sample_count * sizeof(float));
    return SDL_PutAudioStreamData((SDL_AudioStream *)(uintptr_t)stream, samples, byte_len) ? 0 : -1;
}

int32_t zsdl_get_audio_queued_bytes(uint64_t stream) {
    if (stream == 0) {
        return -1;
    }
    return (int32_t)SDL_GetAudioStreamQueued((SDL_AudioStream *)(uintptr_t)stream);
}

int32_t zsdl_clear_audio_stream(uint64_t stream) {
    if (stream == 0) {
        return -1;
    }
    return SDL_ClearAudioStream((SDL_AudioStream *)(uintptr_t)stream) ? 0 : -1;
}

int32_t zsdl_resume_audio_device(uint64_t stream) {
    if (stream == 0) {
        return -1;
    }
    return SDL_ResumeAudioStreamDevice((SDL_AudioStream *)(uintptr_t)stream) ? 0 : -1;
}

int32_t zsdl_pause_audio_device(uint64_t stream) {
    if (stream == 0) {
        return -1;
    }
    return SDL_PauseAudioStreamDevice((SDL_AudioStream *)(uintptr_t)stream) ? 0 : -1;
}

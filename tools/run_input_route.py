"""The normal A / A / A route follows menus rendered by the owned game."""
import io
import json
import re
import subprocess
import time

from PIL import Image, ImageOps


MENUS = ("continue", "first-save", "load-confirmation")
STAGE_SECONDS = 240
EDGE_FRAMES = 8


def write_live_input(path, line):
    # Existing game-local input is focus-independent. Replace the whole line.
    pending = path.with_suffix(".pending")
    pending.write_text(f"{line}\n" if line else "\n")
    pending.replace(path)


def button(path, down):
    write_live_input(path, "A" if down else "")


def menu_visible(image, menu):
    # Use only the expected menu's text area. No game assets, debug source dumps,
    # or second window capture. Title and both menus share a running backdrop.
    bounds = {
        "continue": (.36, .72, .64, .91),
        "first-save": (.29, 0, .71, .32),
        # The glowing Load label drops out of page segmentation when the
        # selected save card and its surrounding chrome are in the same crop.
        "load-confirmation": (.43, .55, .57, .75),
    }[menu]
    crop = ImageOps.grayscale(image.crop(tuple(
        round(fraction * size)
        for fraction, size in zip(bounds, (image.width, image.height) * 2)
    )))
    if menu == "load-confirmation":
        # Normalize the two labels to their qualified 720p glyph scale.
        crop = crop.resize((180, 144), Image.Resampling.LANCZOS)
    if menu == "first-save":
        # The first row's luminous top border proves a selected save, not just
        # the Load heading. Sample away from rounded corners and the host HUD.
        stripe = image.crop((image.width * 3 // 10, image.height * 135 // 1000,
                             image.width * 7 // 10, image.height * 154 // 1000))
        if max(sum(min(pixel) >= 216 for pixel in stripe.crop((0, y, stripe.width, y + 1)).getdata())
               for y in range(stripe.height)) < stripe.width * .7:
            return False
    encoded = io.BytesIO()
    crop.save(encoded, "PNG")
    read = subprocess.run(["tesseract", "stdin", "stdout", "-l", "eng", "--psm", "11"],
                          input=encoded.getvalue(), capture_output=True, timeout=2, check=True)
    words = set(re.findall(r"[a-z]+", read.stdout.decode(errors="replace").lower()))
    if menu == "continue":
        return {"continue", "new", "game"} <= words
    if menu == "first-save":
        return "load" in words
    return {"load", "cancel"} <= words


class InputRoute:
    def __init__(self, path, count, delay, mode):
        self.path = path
        self.count = count
        self.delay = delay
        self.mode = mode
        # Timed A presses. Menu text is not read.
        self.rendered = False
        self.press = 0
        self.held = False
        self.started_at = None
        self.last_edge = None
        self.last_elapsed = None
        self.a3_release_ns = None
        self.finished_at = None
        self.load_observed = False
        self.movie = None
        self.frame = 0
        self.screen = None

    def edge(self, pressed, pid, elapsed, log, frame, *, cleanup=False):
        button(self.path, pressed)
        now = time.monotonic_ns()
        self.held = pressed
        self.last_edge, self.last_elapsed, self.frame = now, elapsed, frame
        self.screen = None
        if pressed:
            self.press += 1
        receipt = dict(monotonic_ns=now, host_pid=pid, press=self.press, buttons="A" if pressed else "")
        if cleanup:
            receipt["cleanup"] = True
        log.write(json.dumps(receipt) + "\n")
        log.flush()
        if not pressed and self.press == 3 and not cleanup:
            self.a3_release_ns = now

    def ready_at(self, gate):
        origin = gate.boot_at if self.mode == "load" else gate.present_at
        return None if origin is None else origin + self.delay

    def wants_sample(self, gate, elapsed):
        ready = self.ready_at(gate)
        return (self.rendered and not self.load_observed and not self.held and not gate.failure
                and ready is not None and elapsed >= ready
                and gate.present_frame > self.frame
                and (self.last_elapsed is None or (elapsed >= self.last_elapsed + 0.8
                                                    and gate.present_after(self.last_edge))))

    def observe(self, gate, image, evidence, elapsed):
        if not self.wants_sample(gate, elapsed):
            return
        nonblank = evidence["classification"] == "nonblank"
        menu = MENUS[min(self.press, len(MENUS) - 1)]
        try:
            if self.press == len(MENUS):
                # The backdrop can run under all three menus. Require its real
                # teardown and either the loading marker or the menu gone from
                # a new nonblank frame. Neither outcome verifies gameplay.
                if self.movie in gate.active_movies:
                    return
                if evidence["loading_indicator"] or (nonblank and not menu_visible(image, menu)):
                    self.load_observed = True
                    gate.checkpoint("load-transition-observed", elapsed, image=evidence["image"],
                                    movie_source=self.movie,
                                    meaning="title movie ended and Load UI left; gameplay unverified")
            elif (nonblank and gate.active_movies and gate.present_frame >= self.frame + EDGE_FRAMES
                  and menu_visible(image, menu)):
                self.screen = evidence["image"]
        except (OSError, subprocess.SubprocessError) as error:
            gate.fail(elapsed, "rendered menu recognition failed", menu=menu, error=str(error))

    def advance(self, gate, pid, elapsed, log):
        ready = self.ready_at(gate)
        if ready is None or elapsed < ready or pid is None or gate.failure:
            return
        if self.rendered and not self.load_observed:
            expected = ("release A" if self.held else MENUS[self.press]
                        if self.press < self.count else "load-transition")
            if elapsed >= max(ready, self.last_elapsed or 0) + STAGE_SECONDS:
                gate.fail(elapsed, "automatic input route stalled", expected=expected,
                          presses=self.press, last_rendered_sample=gate.last_sample)
                return
        if self.held:
            # Don't burn the held edge during a cold compile with no guest work.
            # Load can stop the movie before further frames have been accepted.
            genuine_frames = (gate.present_after(self.last_edge)
                              and gate.present_frame >= self.frame + EDGE_FRAMES)
            entered_load = self.press == 3 and self.movie not in gate.active_movies
            if self.rendered and not ((genuine_frames or entered_load)
                                      and elapsed >= self.last_elapsed + 0.4):
                return
            self.edge(False, pid, elapsed, log, gate.present_frame)
            if self.press == self.count:
                self.finished_at = elapsed
                gate.checkpoint("automatic-input-complete", elapsed, monotonic_ns=self.last_edge,
                                presses=self.press, meaning="final input released; gameplay unverified")
        elif self.press < self.count:
            if self.rendered:
                if self.screen is None:
                    return
                if self.press == 2:
                    self.movie = max(gate.active_movies, default=None)
                    if self.movie is None:
                        self.screen = None
                        return
                gate.checkpoint(f"menu-{MENUS[self.press]}", elapsed, image=self.screen)
            elif ((self.last_elapsed is not None and self.mode == "performance"
                   and elapsed < self.last_elapsed + 5)
                  or (self.mode == "performance" and "video-nonblank-observed" not in gate.seen)):
                return
            if self.started_at is None:
                self.started_at = elapsed
                gate.checkpoint("menu-gameplay-input-started", elapsed,
                                meaning="A input only; menu and gameplay not verified")
            self.edge(True, pid, elapsed, log, gate.present_frame)


class ShopLoop:
    """Timed left-stick passes from the shop-front save, with an exterior recovery window."""

    poll_seconds = 0.05
    steps = (("enter", 32767, 1.75), ("inside", 0, 1.0),
             ("exit", -32767, 2.05), ("outside", 0, 6.0)) * 3

    def __init__(self, path):
        self.path = path
        self.active = False
        self.done = False
        self.remaining = iter(self.steps)
        self.deadline = None

    def advance(self, gate, pid, elapsed, log):
        if self.done or not pid or gate.failure or gate.visual_return_at is None:
            return
        if self.deadline is None:
            self.deadline = gate.visual_return_at + 3.0
        if elapsed < self.deadline:
            return
        step = next(self.remaining, None)
        if step is None:
            self.release(pid, elapsed, log, gate)
            return
        phase, y, duration = step
        write_live_input(self.path, f"LSTICK:0:{y}" if y else "")
        self.active = True
        self.deadline = elapsed + duration
        self.edge(pid, log, gate, phase, y)

    def edge(self, pid, log, gate, phase, y):
        print(json.dumps(dict(monotonic_ns=time.monotonic_ns(), host_pid=pid,
                              action="shop-loop", phase=phase, lstick=[0, y],
                              present_frame=gate.present_frame)), file=log, flush=True)

    def release(self, pid, elapsed, log, gate, *, cleanup=False):
        write_live_input(self.path, "")
        self.active = False
        self.done = not cleanup
        self.edge(pid, log, gate, "interrupted" if cleanup else "complete", 0)


class CameraPan:
    """Opt-in right-stick 360-degree pan once Kokiri Forest visuals appear."""

    poll_seconds = 0.1

    def __init__(self, path, *, frames=64, delay=1.5, stick_x=32767):
        self.path = path
        self.frames = frames
        self.delay = delay
        self.stick_x = stick_x
        self.max_seconds = max(90.0, frames * 1.0)
        self.active = False
        self.done = False
        self.started_at = None
        self.start_frame = None
        self.finished_at = None

    def release(self, pid, elapsed, log, gate, *, cleanup=False):
        write_live_input(self.path, "")
        self.active = False
        self.done = True
        self.finished_at = elapsed
        now = time.monotonic_ns()
        delta = (gate.present_frame - self.start_frame) if self.start_frame is not None else 0
        receipt = dict(
            monotonic_ns=now,
            host_pid=pid,
            action="camera-pan-360",
            phase="end",
            buttons="",
            rstick=[0, 0],
            present_frame=gate.present_frame,
            frames=delta,
        )
        if cleanup:
            receipt["cleanup"] = True
        log.write(json.dumps(receipt) + "\n")
        log.flush()
        if not cleanup and self.started_at is not None:
            gate.checkpoint(
                "camera-pan-360-complete",
                elapsed,
                frames=delta,
                duration_seconds=round(elapsed - self.started_at, 2),
            )

    def advance(self, gate, pid, elapsed, log):
        if self.done or pid is None or gate.failure:
            return
        if not self.active:
            if (gate.visual_return_at is None
                    or elapsed < gate.visual_return_at + self.delay
                    or gate.present_frame <= 0):
                return
            write_live_input(self.path, f"RSTICK:{self.stick_x}:0")
            now = time.monotonic_ns()
            self.active = True
            self.started_at = elapsed
            self.start_frame = gate.present_frame
            receipt = dict(
                monotonic_ns=now,
                host_pid=pid,
                action="camera-pan-360",
                phase="start",
                buttons="",
                rstick=[self.stick_x, 0],
                present_frame=gate.present_frame,
                target_frames=self.frames,
            )
            log.write(json.dumps(receipt) + "\n")
            log.flush()
            gate.checkpoint(
                "camera-pan-360-started",
                elapsed,
                stick_x=self.stick_x,
                target_frames=self.frames,
                start_frame=gate.present_frame,
            )
            return
        delta = gate.present_frame - self.start_frame
        if ((delta >= self.frames and elapsed >= self.started_at + 1.0)
                or elapsed >= self.started_at + self.max_seconds):
            self.release(pid, elapsed, log, gate, cleanup=False)

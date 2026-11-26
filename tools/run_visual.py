"""Fail-fast visual evidence from the actual game window, excluding its HUD."""
import json
import re

from PIL import Image, ImageChops


def pixels(path):
    with Image.open(path) as source:
        width, height = source.size
        # Exclude window edges, letterboxing and the top-right diagnostic HUD.
        image = source.convert("RGB").crop((width // 10, height // 4,
                                            width * 9 // 10, height * 9 // 10))
        channels = image.split()
        maximum = ImageChops.lighter(ImageChops.lighter(*channels[:2]), channels[2])
        minimum = ImageChops.darker(ImageChops.darker(*channels[:2]), channels[2])
        high, low = maximum.histogram(), minimum.histogram()
        count = image.width * image.height
        black = sum(high[:4]) / count
        white = sum(low[240:]) / count
        # Zelda's loading triangle is outside the scene crop, below the HUD.
        corner = source.convert("RGB").crop((width * 9 // 10, height * 9 // 10,
                                              width, height))
        red, green, blue = corner.split()
        bright = ImageChops.lighter(ImageChops.lighter(red, green), blue)
        marker = bright.point(lambda value: 255 if value >= 32 else 0)
        box = marker.getbbox()
        loading_indicator = False
        if black >= 0.9995 and box is not None:
            left, top, right, bottom = box
            marker_width, marker_height = right - left, bottom - top
            fill = marker.histogram()[255] / (marker_width * marker_height)
            loading_indicator = (left > corner.width // 3 and top > 0 and
                                 right < corner.width and bottom < corner.height and
                                 8 <= marker_width < corner.width // 2 and
                                 8 <= marker_height < corner.height // 2 and
                                 0.2 <= fill <= 0.7)
        return dict(classification="black" if black >= 0.9995 else
                    "white" if white >= 0.995 else "nonblank",
                    black_fraction=black, white_fraction=white,
                    maximum_rgb=maximum.getextrema()[1], pixels=count,
                    loading_indicator=loading_indicator)


class VisualGate:
    def __init__(self, out, grace=10.0, blank_seconds=5.0):
        self.out = out
        self.grace = grace
        self.blank_seconds = blank_seconds
        self.ready_at = None
        self.present_at = None
        self.movie_at = None
        self.visible_source_at = None
        self.media_seconds = 0.0
        self.startup_seconds = 60.0
        self.interactive_at = None
        self.blank_since = None
        self.blank_kind = None
        self.last_sample = None
        self.failure = None
        self.events = []
        self.seen = set()
        self.offset = 0
        self.tail = ""

    def checkpoint(self, stage, elapsed, **evidence):
        if stage in self.seen:
            return
        self.seen.add(stage)
        event = dict(stage=stage, elapsed=elapsed, **evidence)
        self.events.append(event)
        with (self.out / "checkpoints.jsonl").open("a") as stream:
            stream.write(json.dumps(event) + "\n")
        print(f"{elapsed:.1f}s: CHECKPOINT {stage}: {evidence}", flush=True)

    def observe_log(self, elapsed):
        path = self.out / "game.err"
        if not path.exists():
            return
        with path.open(errors="replace") as stream:
            stream.seek(self.offset)
            chunk = self.tail + stream.read(1024 * 1024)
            self.offset = stream.tell()
        if "\n" in chunk:
            text, self.tail = chunk.rsplit("\n", 1)
        else:
            text, self.tail = "", chunk[-4096:]
        markers = (
            ("pipeline preparation PREPARING", "shader-preparation-started"),
            ("nvn: shader preparation screen presented", "shader-preparation-started"),
            ("pipeline preparation finished", "shader-preparation-complete"),
            ("pipeline preparation READY", "shader-preparation-complete"),
            ("first guest image successfully presented", "first-guest-present"),
            ("guest-delivered movie progress", "video-delivery-started"),
            ("video: nonblank picture delivered", "nonblank-video-source-delivered"),
        )
        for marker, stage in markers:
            if marker in text and stage not in self.seen:
                self.checkpoint(stage, elapsed, source="game.err", marker=marker)
                if stage == "shader-preparation-complete":
                    self.ready_at = elapsed
                elif stage == "first-guest-present":
                    self.present_at = elapsed
                elif stage == "video-delivery-started":
                    self.movie_at = elapsed
                elif stage == "nonblank-video-source-delivered":
                    self.visible_source_at = elapsed
        for match in re.finditer(r"video: picture progress [^\n]*elapsed_ns=(\d+)", text):
            self.media_seconds = int(match[1]) / 1e9

    def observe_input(self, path, elapsed):
        if path is None or self.interactive_at is not None:
            return
        try:
            requested = path.read_text().strip()
        except OSError:
            return
        if requested:
            self.interactive_at = elapsed
            self.checkpoint("interactive-input-observed", elapsed,
                            meaning="requested input only; guest receipt and scene unverified")

    def fail(self, elapsed, reason, **evidence):
        if self.failure is None:
            self.failure = dict(reason=reason, elapsed=elapsed, **evidence)
            (self.out / "visual-failure.json").write_text(json.dumps(self.failure, indent=2))
            self.checkpoint("visual-failure", elapsed, **self.failure_details())
        return self.failure

    def failure_details(self):
        return {k: v for k, v in self.failure.items() if k != "elapsed"}

    def inspect(self, path, elapsed, image_name=None):
        if self.present_at is None:
            return
        try:
            evidence = pixels(path)
        except (OSError, ValueError) as error:
            return self.fail(elapsed, "game image capture unreadable", error=str(error))
        self.last_sample = elapsed
        image_name = image_name or path.name
        evidence.update(elapsed=elapsed, image=image_name)
        with (self.out / "visual-samples.jsonl").open("a") as stream:
            stream.write(json.dumps(evidence) + "\n")
        kind = evidence["classification"]
        if kind == "nonblank":
            if (self.blank_kind == "black" and self.blank_since is not None
                    and self.interactive_at is not None
                    and self.blank_since >= self.interactive_at):
                self.checkpoint("post-input-visual-return", elapsed, image=image_name,
                                meaning="nonblank after black transition; scene and gameplay unverified")
            self.blank_since = None
            self.blank_kind = None
            if self.movie_at is not None:
                self.checkpoint("video-nonblank-observed", elapsed, image=image_name,
                                meaning="pixel content only; scene correctness unverified")
            return
        if self.blank_kind != kind:
            self.blank_since, self.blank_kind = elapsed, kind
        source_expected = (self.visible_source_at is not None and
                           self.visible_source_at >= self.blank_since and
                           elapsed - self.visible_source_at >= self.blank_seconds)
        prior_content = "video-nonblank-observed" in self.seen
        blank_budget = self.grace if prior_content else self.blank_seconds
        interactive_transition = (kind == "black" and self.interactive_at is not None and
                                  self.blank_since >= self.interactive_at and not source_expected)
        if interactive_transition:
            transition_budget = 240.0
            blank_budget = transition_budget
            if evidence["loading_indicator"]:
                self.checkpoint("unverified-loading-indicator", elapsed,
                                image=image_name, transition_budget_seconds=transition_budget,
                                meaning="visible loading indicator; scene and gameplay unverified")
            if elapsed - self.blank_since >= self.grace:
                self.checkpoint("unverified-interactive-transition", elapsed,
                                image=image_name, blank_budget_seconds=blank_budget,
                                meaning="black output after input; loading and gameplay unverified")
        fade_elapsed = self.media_seconds >= self.grace
        startup_expired = elapsed - self.present_at >= self.startup_seconds
        if ((source_expected or prior_content or fade_elapsed or startup_expired) and
                elapsed - self.blank_since >= blank_budget):
            reason = (f"sustained {kind} output after nonblank video source delivery"
                      if source_expected else
                      f"no usable image within {blank_budget:g}s of black output after input; "
                      "loading or rendering failure unresolved"
                      if interactive_transition else
                      f"{kind} transition exceeded {blank_budget:g}s; current source visibility unverified"
                      if prior_content else
                      f"sustained {kind} output after {self.grace:g}s of delivered movie"
                      if fade_elapsed else
                      f"no usable image within {self.startup_seconds:g}s startup budget; "
                      "movie delivery too slow or unverified, not proven rendering failure")
            return self.fail(elapsed, reason,
                             image=image_name, blank_seconds=elapsed - self.blank_since,
                             nonblank_source_observed=self.visible_source_at is not None,
                             delivered_movie_seconds=self.media_seconds,
                             statistics={k: v for k, v in evidence.items() if k != "elapsed"})

    def deadline(self, elapsed):
        if self.failure:
            return self.failure
        if self.ready_at is not None and self.present_at is None and elapsed - self.ready_at >= 30:
            return self.fail(elapsed, "no guest presentation within 30s of shader readiness")
        if self.present_at is not None:
            last = self.last_sample if self.last_sample is not None else self.present_at
            if elapsed - last >= 10:
                return self.fail(elapsed, "no readable game-window evidence for 10s")
        return None

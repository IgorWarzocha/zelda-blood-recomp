"""Fail-fast visual evidence from the actual game window, excluding its HUD."""
import json
import re

from PIL import ImageChops


def pixels(source):
    width, height = source.size
    # Exclude window edges, letterboxing and the top-right diagnostic HUD.
    image = source.crop((width // 10, height // 4, width * 9 // 10, height * 9 // 10))
    channels = image.split()
    maximum = ImageChops.lighter(ImageChops.lighter(*channels[:2]), channels[2])
    minimum = ImageChops.darker(ImageChops.darker(*channels[:2]), channels[2])
    high, low = maximum.histogram(), minimum.histogram()
    count = image.width * image.height
    black = sum(high[:4]) / count
    white = sum(low[240:]) / count
    loading_indicator = False
    if black >= 0.9995:
        # Zelda's loading triangle is outside the scene crop, below the HUD.
        corner = source.crop((width * 9 // 10, height * 9 // 10, width, height))
        red, green, blue = corner.split()
        bright = ImageChops.lighter(ImageChops.lighter(red, green), blue)
        marker = bright.point(lambda value: 255 if value >= 32 else 0)
        if (box := marker.getbbox()) is not None:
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
    def __init__(self, out, grace=10.0, blank_seconds=5.0, menu_route=False):
        self.out = out
        self.grace = grace
        self.blank_seconds = blank_seconds
        self.boot_at = None
        self.present_at = None
        self.visual_return_at = None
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
        self.menu_route = menu_route
        self.active_movies = set()
        self.present_frame = 0
        self.present_private_ns = 0
        self.present_origin_ns = None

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
            ("nvn: pipeline preparation PREPARING ", "shader-preparation-started"),
            ("nvn: shader preparation screen presented", "shader-preparation-started"),
            ("nvn: pipeline preparation READY ", "shader-preparation-complete"),
            ("nvn: pipeline preparation finished native=true ", "legacy-renderer-initialized"),
            ("render: prepared in ", "shader-preparation-complete"),
            ("nvn: guest startup ", "guest-startup"),
            ("first guest image successfully presented", "first-guest-present"),
            ("zelda: the game's first picture", "first-guest-present"),
            ("guest-delivered movie progress", "video-delivery-started"),
            ("movie: decoding on ", "video-delivery-started"),
            ("video: nonblank picture delivered", "nonblank-video-source-delivered"),
        )
        for marker, stage in markers:
            if marker in text and stage not in self.seen:
                self.checkpoint(stage, elapsed, source="game.err", marker=marker)
                # Archived hosts used renderer initialisation as their launch
                # clock. Preserve their timing without calling it readiness.
                if stage == "guest-startup" or (
                    stage == "legacy-renderer-initialized" and self.boot_at is None
                ):
                    self.boot_at = elapsed
                elif stage == "first-guest-present":
                    self.present_at = elapsed
                elif stage == "video-delivery-started":
                    self.movie_at = elapsed
                elif stage == "nonblank-video-source-delivered":
                    self.visible_source_at = elapsed
        for match in re.finditer(r"video: picture progress [^\n]*elapsed_ns=(\d+)", text):
            self.media_seconds = int(match[1]) / 1e9
        # Presented-frame progress drives camera routes and timed input, with or without menus.
        bridge = re.search(r"present\.clock_bridge: private_ns=(\d+) monotonic_before_ns=(\d+)", text)
        if bridge:
            self.present_origin_ns = int(bridge[2]) - int(bridge[1])
        for match in re.finditer(r"present\.counter: frames=(\d+) last_present_ns=(\d+)", text):
            self.present_frame, self.present_private_ns = map(int, match.groups())
        if self.menu_route:
            for match in re.finditer(r"video: movie lifecycle source=(\d+) state=(\w+)", text):
                source = int(match[1])
                if match[2] in ("Active", "Draining"):
                    self.active_movies.add(source)
                else:
                    self.active_movies.discard(source)

    def present_after(self, monotonic_ns):
        return (self.present_origin_ns is not None
                and self.present_origin_ns + self.present_private_ns > monotonic_ns)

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

    def inspect(self, image, elapsed, image_name, observer=None):
        if self.present_at is None:
            return
        evidence = pixels(image)
        self.last_sample = elapsed
        evidence.update(elapsed=elapsed, image=image_name)
        with (self.out / "visual-samples.jsonl").open("a") as stream:
            stream.write(json.dumps(evidence) + "\n")
        if observer is not None:
            observer.observe(self, image, evidence, elapsed)
        kind = evidence["classification"]
        if kind == "nonblank":
            if (self.blank_kind == "black" and self.blank_since is not None
                    and self.interactive_at is not None
                    and self.blank_since >= self.interactive_at):
                if self.visual_return_at is None:
                    self.visual_return_at = elapsed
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
        if self.boot_at is not None and self.present_at is None and elapsed - self.boot_at >= 30:
            return self.fail(elapsed, "no guest presentation within 30s of guest startup")
        if self.present_at is not None:
            last = self.last_sample if self.last_sample is not None else self.present_at
            if elapsed - last >= 10:
                return self.fail(elapsed, "no readable game-window evidence for 10s")
        return None


# Bounded diagnostic observation after an already-recorded visual failure.
class Observation:
    def __init__(self, seconds):
        self.seconds = seconds
        self.fixed_deadline = None

    def metadata(self):
        return dict(requested_seconds=self.seconds,
                    diagnostic_only=bool(self.seconds),
                    normal_performance_eligible=False if self.seconds else None,
                    boundary="Observation never clears visual failure or verifies gameplay.")

    def deadline(self, gate, elapsed, budget):
        if not gate.failure:
            return budget
        failed_at = gate.failure["elapsed"]
        if not self.seconds:
            return min(budget, failed_at)
        if self.fixed_deadline is None:
            # Freeze at the first failure, including failures before first present.
            # A later readiness/present event must never extend observation.
            self.fixed_deadline = min(budget, failed_at + self.seconds)
            evidence = dict(
                diagnostic_only=True, normal_performance_eligible=False,
                requested_seconds=self.seconds,
                first_failure_elapsed=failed_at,
                original_budget_deadline_elapsed=budget,
                fixed_deadline_elapsed=self.fixed_deadline,
                failure_artifact="visual-failure.json",
                failure_reason=gate.failure["reason"],
                boundary="Existing captures/input only; original failure remains final.")
            (gate.out / "visual-failure-observation.json").write_text(
                json.dumps(evidence, indent=2))
            gate.checkpoint("visual-failure-observation-started", elapsed, **evidence)
        # A current budget may become tighter, but never relax the frozen deadline.
        return min(budget, self.fixed_deadline)

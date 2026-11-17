"""Bounded diagnostic observation after an already-recorded visual failure."""
import json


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

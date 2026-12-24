import contextlib
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "safety_run", Path(__file__).with_name("run.py")
)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)

FLOORS = {"ROW": 1}


def committed_inventory():
    return json.loads(Path(__file__).with_name("required.json").read_text())


def passing(required):
    return [
        {"row": row, "scenario": s, "pass": True, "what": "test", "observed": "ok"}
        for s, row in required.items()
    ]


class SafetyTests(unittest.TestCase):
    def sample(self):
        return {
            "row": "ROW",
            "scenario": "ROW/one",
            "pass": True,
            "what": "test",
            "observed": "ok",
        }

    def test_committed_inventory_passes_when_every_scenario_does(self):
        _, problems = runner.judge(passing(committed_inventory()), {}, True)
        self.assertEqual(problems, [])

    def test_nothing_required_and_nothing_run_fails(self):
        _, problems = runner.judge([], {}, True, {})
        self.assertEqual(len(problems), len(runner.ROW_FLOORS))

    # The trap and its required.json entries deleted together.
    def test_dropping_any_row_with_its_inventory_fails(self):
        for row in runner.ROW_FLOORS:
            required = {s: r for s, r in committed_inventory().items() if r != row}
            _, problems = runner.judge(passing(required), {}, True, required)
            self.assertEqual(len(problems), 1, row)
            self.assertIn(row, problems[0])

    def test_dropping_one_scenario_with_its_inventory_fails(self):
        for row in runner.ROW_FLOORS:
            required = committed_inventory()
            del required[next(s for s, r in required.items() if r == row)]
            _, problems = runner.judge(passing(required), {}, True, required)
            self.assertEqual(len(problems), 1, row)

    def test_a_row_without_a_floor_fails(self):
        _, problems = runner.judge([self.sample()], {}, False, {"ROW/one": "ROW"}, {})
        self.assertEqual(problems, ["ROW: add this row to ROW_FLOORS"])

    def test_the_gate_exits_1_when_no_trap_reports(self):
        with (
            mock.patch.object(runner, "run_traps", lambda: ([], "")),
            mock.patch.object(runner.sys, "argv", ["run.py", "--no-record"]),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            self.assertEqual(runner.main(), 1)

    def test_missing_is_not_run(self):
        rows, problems = runner.judge([], {}, False, {"ROW/one": "ROW"}, FLOORS)
        self.assertTrue(problems)
        self.assertEqual(rows["ROW"][0]["verdict"], "not run")

    def test_duplicate_fails(self):
        _, problems = runner.judge(
            [self.sample(), self.sample()], {}, False, {"ROW/one": "ROW"}, FLOORS
        )
        self.assertTrue(any("duplicate" in p for p in problems))

    def test_unregistered_fails(self):
        _, problems = runner.judge([self.sample()], {}, False, {}, {})
        self.assertTrue(problems)

    def test_false_is_boolean(self):
        r = self.sample()
        r["pass"] = "false"
        with self.assertRaises(ValueError):
            runner.judge([r], {}, False, {"ROW/one": "ROW"}, FLOORS)

    def test_repeated_record_is_immutable(self):
        with tempfile.TemporaryDirectory() as d:
            a = runner.record({"ROW": [self.sample()]}, "first", "build", Path(d))
            b = runner.record({"ROW": [self.sample()]}, "second", "build", Path(d))
            self.assertNotEqual(a, b)
            self.assertEqual((a / "run.log").read_text(), "first")
            self.assertEqual(
                json.loads((a / "provenance.json").read_text())["artifacts"]["run.log"],
                runner.hashlib.sha256(b"first").hexdigest(),
            )


if __name__ == "__main__":
    unittest.main()

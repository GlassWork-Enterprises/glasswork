import importlib.util
import json
import tempfile
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "safety_run", Path(__file__).with_name("run.py")
)
runner = importlib.util.module_from_spec(spec)
spec.loader.exec_module(runner)


class SafetyTests(unittest.TestCase):
    def sample(self):
        return {
            "row": "ROW",
            "scenario": "ROW/one",
            "pass": True,
            "what": "test",
            "observed": "ok",
        }

    def test_missing_is_not_run(self):
        rows, problems = runner.judge([], {}, False, {"ROW/one": "ROW"})
        self.assertTrue(problems)
        self.assertEqual(rows["ROW"][0]["verdict"], "not run")

    def test_duplicate_fails(self):
        _, problems = runner.judge(
            [self.sample(), self.sample()], {}, False, {"ROW/one": "ROW"}
        )
        self.assertTrue(any("duplicate" in p for p in problems))

    def test_unregistered_fails(self):
        _, problems = runner.judge([self.sample()], {}, False, {})
        self.assertTrue(problems)

    def test_false_is_boolean(self):
        r = self.sample()
        r["pass"] = "false"
        with self.assertRaises(ValueError):
            runner.judge([r], {}, False, {"ROW/one": "ROW"})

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

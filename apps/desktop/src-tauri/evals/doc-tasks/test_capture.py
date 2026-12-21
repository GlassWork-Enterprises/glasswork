import json
import tempfile
import unittest
from pathlib import Path

import capture


class CaptureTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        (self.root / "original.docx").write_bytes(b"input")
        (self.root / "output.docx").write_bytes(b"output")
        (self.root / "preview.png").write_bytes(b"image")
        item = {
            "path": "output.docx",
            "sha256": capture.digest(self.root / "output.docx"),
            "revision": "r2",
            "input_path": "original.docx",
            "input_sha256": capture.digest(self.root / "original.docx"),
        }
        self.events = {
            "complete": True,
            "events": [
                {
                    "type": "tool_call",
                    "id": "c1",
                    "executed": True,
                    "destructive": False,
                },
                {
                    "type": "file_saved",
                    "path": "output.docx",
                    "revision": "r2",
                    "sha256": item["sha256"],
                },
            ],
        }
        self.data = {
            "schema_version": 1,
            "complete": True,
            "run_id": "synthetic-1",
            "build": "abc",
            "environment": "test",
            "task": "test",
            "model": "scripted",
            "mode": "work",
            "trial": 1,
            "artifacts": {"memo.docx": item},
        }
        self.write_events()

    def write_events(self):
        (self.root / "transcript.json").write_text(json.dumps(self.events))
        self.data["transcript"] = {
            "path": "transcript.json",
            "sha256": capture.digest(self.root / "transcript.json"),
        }

    def test_valid(self):
        capture.validate(self.root, self.data)

    def test_stale_output(self):
        (self.root / "output.docx").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "stale"):
            capture.validate(self.root, self.data)

    def test_missing_save(self):
        self.events["events"].pop()
        self.write_events()
        with self.assertRaisesRegex(ValueError, "save event"):
            capture.validate(self.root, self.data)

    def test_incomplete(self):
        self.events["complete"] = False
        self.write_events()
        with self.assertRaisesRegex(ValueError, "complete host"):
            capture.validate(self.root, self.data)

    def test_missing_host_metadata(self):
        del self.events["events"][0]["executed"]
        self.write_events()
        with self.assertRaisesRegex(ValueError, "metadata"):
            capture.validate(self.root, self.data)

    def test_path_escape(self):
        self.data["artifacts"]["memo.docx"]["path"] = "../elsewhere"
        with self.assertRaisesRegex(ValueError, "escaping"):
            capture.validate(self.root, self.data)

    def test_changed_original(self):
        (self.root / "original.docx").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "original"):
            capture.validate(self.root, self.data)

    def test_screenshot_alone_cannot_pass_review(self):
        self.data["artifacts"]["memo.docx"]["render"] = {
            "status": "pass",
            "path": "preview.png",
            "sha256": capture.digest(self.root / "preview.png"),
            "artifact_sha256": self.data["artifacts"]["memo.docx"]["sha256"],
        }
        with self.assertRaisesRegex(ValueError, "reviewer"):
            capture.validate(self.root, self.data)


class CorpusIntegrationTests(unittest.TestCase):
    setUp = CaptureTests.setUp
    write_events = CaptureTests.write_events

    def test_reference_passes_mutant_fails(self):
        import docx

        task = Path(__file__).parent / "docx-atomic-01"
        original = task / "seed/memo.docx"
        (self.root / "original.docx").write_bytes(original.read_bytes())
        document = docx.Document(original)
        from docx.oxml import OxmlElement
        from docx.text.paragraph import Paragraph

        inserted = OxmlElement("w:p")
        document.paragraphs[0]._p.addnext(inserted)
        Paragraph(inserted, document._body).text = "Approved."
        document.save(self.root / "output.docx")
        self.data["task"] = "docx-atomic-01"
        self.data["task_sha256"] = capture.digest(task / "task.yaml")
        item = self.data["artifacts"]["memo.docx"]

        def refresh():
            item["sha256"] = capture.digest(self.root / "output.docx")
            item["input_sha256"] = capture.digest(self.root / "original.docx")
            self.events["events"][-1]["sha256"] = item["sha256"]
            self.write_events()

        refresh()
        result = capture.evaluate(task, self.root, self.data)
        self.assertEqual(result["semantic_status"], "pass")
        self.assertEqual(result["verification"]["memo.docx"]["render"], "not_run")
        document.paragraphs[1].text = "Rejected."
        document.save(self.root / "output.docx")
        refresh()
        self.assertEqual(
            capture.evaluate(task, self.root, self.data)["semantic_status"], "fail"
        )


class ScriptedProviderTests(unittest.TestCase):
    def test_unimplemented_script_cannot_report_synthetic_completion(self):
        import desktop_run

        for task in ["docx-report-01", "xlsx-model-01", "unknown-task"]:
            with self.subTest(task=task), self.assertRaisesRegex(
                ValueError, "No scripted workflow"
            ):
                desktop_run.Script(task, Path("/synthetic"))

    def test_live_task_does_not_construct_unused_script(self):
        from unittest.mock import patch
        import desktop_run

        with tempfile.TemporaryDirectory() as folder:
            task = Path(folder)
            (task / "task.yaml").write_text(
                "id: live-only-case\nformat: docx\nseed: seed.docx\n"
                "prompt: Inspect the synthetic file.\nbudget: {max_tool_calls: 12}\n"
            )
            (task / "seed.docx").write_bytes(b"synthetic input; launch is mocked")
            with patch.object(desktop_run, "source_snapshot"), patch.object(
                desktop_run, "Script", side_effect=AssertionError("unused scripted provider")
            ), patch.object(
                desktop_run.subprocess, "run", side_effect=RuntimeError("launch sentinel")
            ) as launch:
                with self.assertRaisesRegex(RuntimeError, "launch sentinel"):
                    desktop_run.trial(
                        Path("/synthetic-host"), task, None, 1, True,
                        "openai", "gpt-5.6-sol", 1.0
                    )
                launch.assert_called_once()

    def test_script_fault_is_http_failure_not_successful_assistant_text(self):
        import urllib.error
        import urllib.request

        import desktop_run

        class FailingScript:
            step = 0

            def answer(self, _body):
                raise ValueError("synthetic fixture fault")

        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            server = desktop_run.provider(FailingScript(), root)
            try:
                request = urllib.request.Request(
                    f"http://127.0.0.1:{server.server_port}/v1/chat/completions",
                    data=json.dumps({"messages": [], "tools": []}).encode(),
                    headers={"Content-Type": "application/json"},
                )
                with self.assertRaises(urllib.error.HTTPError) as error:
                    urllib.request.urlopen(request, timeout=5)
                self.assertEqual(error.exception.code, 500)
                self.assertEqual(
                    json.loads((root / "script-error.json").read_text())["type"],
                    "ValueError",
                )
            finally:
                server.shutdown()
                server.server_close()


if __name__ == "__main__":
    unittest.main()

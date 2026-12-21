import json
import subprocess
import tempfile
import unittest
from pathlib import Path

from source_snapshot import snapshot


class SourceSnapshotTests(unittest.TestCase):
    def test_patch_and_untracked_bytes_reconstruct_dirty_source(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            repo = root / "repo"
            repo.mkdir()

            def git(*args):
                return subprocess.check_output(
                    ["git", *args], cwd=repo, stderr=subprocess.DEVNULL
                )

            git("init")
            git("config", "user.name", "Synthetic Test")
            git("config", "user.email", "test@example.invalid")
            (repo / "tracked.txt").write_text("before\n")
            git("add", ".")
            git("commit", "-m", "baseline")
            (repo / "tracked.txt").write_text("after\n")
            (repo / "new.rs").write_text("synthetic source\n")
            manifest = snapshot(repo, root / "snapshot")
            self.assertIn("new.rs", manifest["untracked"])
            git("checkout", "--", "tracked.txt")
            git("apply", str(root / "snapshot/source.patch"))
            self.assertEqual((repo / "tracked.txt").read_text(), "after\n")
            self.assertEqual(
                (root / "snapshot/untracked/new.rs").read_bytes(),
                (repo / "new.rs").read_bytes(),
            )
            self.assertEqual(
                json.loads((root / "snapshot/manifest.json").read_text())["head"],
                git("rev-parse", "HEAD").decode().strip(),
            )
            with self.assertRaises(FileExistsError):
                snapshot(repo, root / "snapshot")

    def test_possible_credentials_are_not_archived(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            repo = root / "repo"
            repo.mkdir()
            subprocess.run(["git", "init"], cwd=repo, check=True, capture_output=True)
            subprocess.run(
                [
                    "git",
                    "-c",
                    "user.name=Synthetic",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "--allow-empty",
                    "-m",
                    "baseline",
                ],
                cwd=repo,
                check=True,
                capture_output=True,
            )
            (repo / ".env").write_text("SYNTHETIC_ONLY=placeholder")
            with self.assertRaisesRegex(ValueError, "possible credential"):
                snapshot(repo, root / "snapshot")
            self.assertFalse((root / "snapshot/untracked/.env").exists())


if __name__ == "__main__":
    unittest.main()

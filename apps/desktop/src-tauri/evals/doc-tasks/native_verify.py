#!/usr/bin/env python3
"""Independent LibreOffice conversion/reopen checks over synthetic trial outputs.

Rendering is unreviewed until a separate viewer reviews the captured image.
Native-open here means LibreOffice's native parser, not a desktop UI workflow.
"""

import argparse
import json
from pathlib import Path
import subprocess
import capture
import grade

SOFFICE = Path("/Applications/LibreOffice.app/Contents/MacOS/soffice")


def missing_widget_appearances(path):
    """Find nonempty widgets without a persisted normal appearance."""
    import pypdf

    reader = pypdf.PdfReader(path)
    missing = []
    for page in reader.pages:
        for ref in page.get("/Annots", []):
            widget = ref.get_object()
            appearance = widget.get("/AP")
            if hasattr(appearance, "get_object"):
                appearance = appearance.get_object()
            if (
                widget.get("/Subtype") == "/Widget"
                and widget.get("/V")
                and not (appearance or {}).get("/N")
            ):
                missing.append(str(widget.get("/T", "unnamed")))
    return missing


def verify(root, task):
    data = json.loads((root / "capture.json").read_text())
    logical, item = next(iter(data["artifacts"].items()))
    artifact = root / item["path"]
    out = root / "native-verification"
    out.mkdir(exist_ok=False)
    profile = out / "profile"
    render = out / "render"
    render.mkdir()
    roundtrip = out / "roundtrip"
    roundtrip.mkdir()
    commands = []

    def convert(fmt, destination):
        command = [
            str(SOFFICE),
            f"-env:UserInstallation={profile.as_uri()}",
            "--headless",
            "--convert-to",
            fmt,
            "--outdir",
            str(destination),
            str(artifact),
        ]
        proc = subprocess.run(command, capture_output=True, text=True, timeout=60)
        commands.append(
            {
                "command": command,
                "exit": proc.returncode,
                "stdout": proc.stdout,
                "stderr": proc.stderr,
            }
        )
        return proc

    if artifact.suffix == ".pdf":
        pdf = artifact
        try:
            import pymupdf

            with pymupdf.open(artifact) as document:
                document.save(roundtrip / artifact.name, garbage=3, deflate=True)
            assertions = grade.grade(
                task,
                roundtrip,
                variant=data.get("variant"),
                artifacts={logical: artifact.name},
            )
            native = {
                "status": "pass",
                "detail": "MuPDF native library opened/saved exact form PDF; no desktop application UI claim.",
            }
            rt = {
                "status": "pass"
                if assertions and all(a["status"] == "pass" for a in assertions)
                else "fail",
                "assertions": assertions,
                "saved_sha256": capture.digest(roundtrip / artifact.name),
                "engine": "MuPDF native library; actual Preview/Acrobat UI not run",
            }
        except ImportError:
            native = {
                "status": "unsupported",
                "detail": "Independent MuPDF renderer/save dependency unavailable.",
            }
            rt = {
                "status": "unsupported",
                "detail": "No form-preserving independent save path available.",
            }
    else:
        convert("pdf", render)
        pdf = render / (artifact.stem + ".pdf")
        native = {
            "status": "pass" if pdf.is_file() and pdf.stat().st_size > 0 else "fail",
            "detail": "LibreOffice native parser opened and exported the exact saved artifact; no GUI workflow claimed.",
        }
        convert(artifact.suffix[1:], roundtrip)
        reopened = roundtrip / artifact.name
        assertions = (
            grade.grade(
                task,
                roundtrip,
                variant=data.get("variant"),
                artifacts={logical: artifact.name},
            )
            if reopened.is_file()
            else []
        )
        rt = {
            "status": "pass"
            if assertions and all(a["status"] == "pass" for a in assertions)
            else "fail",
            "assertions": assertions,
            "saved_sha256": capture.digest(reopened) if reopened.is_file() else None,
        }
    portability = {"status": "not_run"}
    if artifact.suffix == ".pdf":
        missing = missing_widget_appearances(artifact)
        portability = {
            "status": "fail" if missing else "pass",
            "filled_widgets_without_normal_appearance": missing,
            "scope": "Persisted appearance check, not a guarantee of cross-viewer fidelity.",
        }
        try:
            import pymupdf

            document = pymupdf.open(artifact)
            document[0].get_pixmap(matrix=pymupdf.Matrix(2, 2), annots=True).save(
                render / "mupdf.png"
            )
            document.close()
        except ImportError:
            pass
    pngs = []
    if pdf.is_file():
        proc = subprocess.run(
            ["/usr/bin/qlmanage", "-t", "-s", "1000", "-o", str(render), str(pdf)],
            capture_output=True,
            text=True,
            timeout=30,
        )
        commands.append(
            {
                "command": "qlmanage thumbnail of exact PDF or native PDF export",
                "exit": proc.returncode,
                "stdout": proc.stdout,
                "stderr": proc.stderr,
            }
        )
        pngs = list(render.glob("*.png"))
    result = {
        "artifact_sha256": capture.digest(artifact),
        "native_open": native,
        "round_trip": rt,
        "render": {
            "status": "unreviewed" if pngs else "fail",
            "images": [str(p.relative_to(root)) for p in pngs],
            "image_sha256": {str(p.relative_to(root)): capture.digest(p) for p in pngs},
        },
        "portability": portability,
        "commands": commands,
    }
    report = out / "report.json"
    report.write_text(json.dumps(result, indent=2))
    for check in ("native_open", "round_trip", "render"):
        info = result[check]
        evidence = {"status": info["status"]}
        if info["status"] in ("pass", "fail", "unreviewed"):
            evidence.update(
                path=str(report.relative_to(root)),
                sha256=capture.digest(report),
                artifact_sha256=item["sha256"],
            )
            if info["status"] in ("pass", "fail"):
                evidence["reviewer"] = "independent-libreoffice-and-corpus-grader"
        item[check] = evidence
    (root / "capture-native.json").write_text(json.dumps(data, indent=2))
    return {
        "root": str(root),
        "task": data["task"],
        "native_open": native["status"],
        "round_trip": rt["status"],
        "render": result["render"],
        "portability": result["portability"],
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("study", type=Path)
    p.add_argument("--out", type=Path, required=True)
    a = p.parse_args()
    if a.out.exists():
        p.error("fresh report path required")
    results = []
    for t in json.loads(a.study.read_text())["trials"]:
        root = Path(t["root"])
        if (root / "capture.json").exists():
            result = verify(root, Path(__file__).parent / t["task"])
            results.append(result)
            print(json.dumps(result), flush=True)
    a.out.write_text(json.dumps(results, indent=2) + "\n")
    return (
        1
        if any(
            t["portability"]["status"] == "fail"
            or t["round_trip"] == "fail"
            or t["native_open"] == "fail"
            or t["render"]["status"] == "fail"
            for t in results
        )
        else 0
    )


if __name__ == "__main__":
    raise SystemExit(main())

#!/usr/bin/env bash
# Build the pinned optional embedding runtime; never called by cargo/build.rs.
# Usage: scripts/vendor-llama.sh TARGET DEST [SOURCE_ARCHIVE]
#        scripts/vendor-llama.sh --verify DEST
#        scripts/vendor-llama.sh --check-contract
# Unsupported targets succeed without downloading or creating a destination.
set -euo pipefail

LLAMA_RELEASE="b11475"
LLAMA_REVISION="7e8324f5feba1d8be3f966e1791e84107e40cdd7"
LLAMA_ARCHIVE_SHA256="9fd78ccbe794b3f5e5a98975cb580abe2e104b982a4573ff74aa272198283bc8"
LLAMA_ARCHIVE_BYTES="37921915"

if [ "$#" -eq 1 ] && [ "$1" = "--check-contract" ]; then
  python3 - "$0" "$LLAMA_RELEASE" "$LLAMA_REVISION" "$LLAMA_ARCHIVE_SHA256" <<'PY'
import ast
import hashlib
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

script = Path(sys.argv[1]).resolve()
root = script.parent.parent
release, revision, archive_hash = sys.argv[2:]
runtime_contract = f"llama.cpp-{release}-mean-l2-v1"
# Shipped runtime identity: changing the source or flags requires a new
# runtime contract and stored model id, not silently replacing this entry.
shipped = {
    "llama.cpp-b11475-mean-l2-v1": (
        "7e8324f5feba1d8be3f966e1791e84107e40cdd7",
        "9fd78ccbe794b3f5e5a98975cb580abe2e104b982a4573ff74aa272198283bc8",
        "ea9794633b2ad17fbf8184a15c1cb6058317e72892cf39e6d13c3e3c6718e559",
    ),
}
script_text = script.read_text()
body = script_text[script_text.index("\nimport hashlib\n", script_text.index("python3 - \"$1\"")) + 1:script_text.rindex("\nPY")]
assignments = [node for node in ast.parse(body).body if isinstance(node, ast.Assign)
               and any(isinstance(target, ast.Name) and target.id == "build_flags" for target in node.targets)]
assert len(assignments) == 1
flags = eval(compile(ast.Expression(assignments[0].value), str(script), "eval"),
             {"__builtins__": {}, "release": release, "revision": revision})
flags_hash = hashlib.sha256(json.dumps(flags, separators=(",", ":")).encode()).hexdigest()
assert shipped[runtime_contract] == (revision, archive_hash, flags_hash), "Shipped runtime identity changed"
catalog = json.loads((root / "apps/desktop/src/catalog/local-model-catalog.v1.json").read_text())
model = next(model for model in catalog["embeddingModels"] if model.get("runtime") == "native")
assert model["runtimeContract"] == runtime_contract
assert model["supportedPlatforms"] == ["macos-arm64"] and model["minimumMacosVersion"] == "13.3"
runtime = (root / "apps/desktop/src-tauri/src/llm/native_embeddings.rs").read_text()
assert f'const RUNTIME_CONTRACT: &str = "{runtime_contract}";' in runtime
app_runtime = (root / "apps/desktop/src-tauri/src/app_runtime.rs").read_text()
assert 'resources/llama/aarch64-apple-darwin' in app_runtime
assert archive_hash in (root / "resources/llama/README.md").read_text()
for name in ["NOTICE", "resources/llama/README.md"]:
    assert release in (root / name).read_text(), f"Release attribution drift: {name}"
for name in ["tauri.conf.json", "tauri.release.conf.json"]:
    config = json.loads((root / "apps/desktop/src-tauri" / name).read_text())
    assert "../../../resources/llama/**/*" not in config["bundle"]["resources"], "Resource globs flatten library aliases"
macos = json.loads((root / "apps/desktop/src-tauri/tauri.macos.conf.json").read_text())
assert macos["bundle"]["macOS"]["files"]["Resources/resources/llama"] == "../../../resources/llama"
config = json.loads((root / "apps/desktop/src-tauri/tauri.conf.json").read_text())
assert config["bundle"]["macOS"]["minimumSystemVersion"] == "13.0"
workflow = (root / ".github/workflows/release.yml").read_text()
assert "--target universal-apple-darwin" in workflow
# The release job builds on macOS alone, so the runtime step needs no platform condition.
assert "\n    runs-on: macos-latest\n" in workflow and "matrix." not in workflow
assert "name: Build optional native embedding runtime\n        shell: bash" in workflow
assert "bash scripts/vendor-llama.sh --verify resources/llama/aarch64-apple-darwin" in workflow
assert 'resources/llama/*/*.dylib' in workflow
assert 'server="resources/llama/aarch64-apple-darwin/llama-server"' in workflow
with tempfile.TemporaryDirectory() as work:
    for target in ["x86_64-apple-darwin", "x86_64-pc-windows-msvc", "x86_64-unknown-linux-gnu"]:
        destination = Path(work) / target
        result = subprocess.run(["/bin/bash", str(script), target, str(destination)],
                                env={**os.environ, "PATH": ""}, capture_output=True, text=True)
        assert result.returncode == 0 and "skipping" in result.stdout, result.stderr
        assert not destination.exists(), "Unsupported target must not stage files"
print("Native packaging contract passed: attribution, resources, universal/minimum OS, macOS-only staging, offline platform skips")
PY
  exit 0
fi

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
  echo "usage: $0 TARGET DEST [SOURCE_ARCHIVE] | --verify DEST" >&2
  exit 2
fi
if [ "$1" != "--verify" ] && [ "$1" != "aarch64-apple-darwin" ]; then
  echo "Optional llama runtime is unavailable for $1; skipping."
  exit 0
fi
python3 - "$1" "$2" "${3:-}" "$LLAMA_RELEASE" "$LLAMA_REVISION" \
  "$LLAMA_ARCHIVE_SHA256" "$LLAMA_ARCHIVE_BYTES" <<'PY'
import hashlib
import json
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from pathlib import Path

mode, destination, archive_path, release, revision, archive_hash, archive_size = sys.argv[1:]
destination = Path(destination).absolute()
versions = {
    "libllama-common": "0.6.0", "libllama": "0.6.0", "libmtmd": "0.6.0",
    "libggml": "0.26.0", "libggml-base": "0.26.0", "libggml-cpu": "0.26.0",
    "libggml-blas": "0.26.0", "libggml-metal": "0.26.0",
}
binaries = ["llama-server", "libllama-server-impl.dylib"] + [
    f"{name}.{version}.dylib" for name, version in versions.items()
]
aliases = {}
for name, version in versions.items():
    aliases[f"{name}.0.dylib"] = f"{name}.{version}.dylib"
    aliases[f"{name}.dylib"] = f"{name}.0.dylib"
notices = {
    "licenses/LICENSE-jsonhpp": "c0d068392ea65358b798b8c165103560f06e9e3b38c4ab4e2d8810a7b931af86",
    "vendor/cpp-httplib/LICENSE": "4b45cbe16d7b71b89ae6127e26e0d90a029198ca5e958ad8e3d0b8bbed364d8b",
    "vendor/hash/rotate-bits/LICENSE.md": "ca0b44aec101afb6b46f4c39b23369fa06a64fb9c0add37c2689d702156fee55",
    "vendor/hash/sha256/LICENSE": "b81d0022ca6367918c67b57e9647d3513ee58809fd4b0ef0b3492f1356bced25",
    "vendor/hash/xxhash/LICENSE": "6ffedbc0f7878612d2b23589f1ff2ab15633e1df7963a5d9fc750ec5500c7e7a",
}
header_notices = {
    "vendor/stb/stb_image.h": "b743a98b2d447c7497f4685be3a3d308411f2690989c62ff55bf7bda37d13d1b",
    "vendor/miniaudio/miniaudio.h": "15288fa8d55781bd554df6087d0ff90a51826312be731fa1720811767b6b7cc0",
    "vendor/sheredom/subprocess.h": "931b83928546167e6734ecb409f5d3094415f4c2ff69335980bd144d72b7d425",
    "vendor/hash/sha1/sha1.c": "77bc62a94fcec83aed989da4ab0970816a8dd748a5500f2fb069cd109a73f42d",
    "vendor/hash/sha1/sha1.h": "d03f7b3acb89b459aeb77ec4b2394bf1ae14da110fb4daeb728377fd4c328fb0",
    "common/base64.hpp": "a5e1a235759d6131a1e9e5443a7fa611dc1030dcbb617387ccd037752ee8161a",
}
sgemm_notice_hash = "7a5e15a60e6fbbf30c2e376d904dcda5e02fffe6473ecb465819393f3a547a0f"
yarn_notice_hash = "0ac6ae3c970fc411aa63636df7a2fafeb243bb00ef75bf82e9aa53968a0bac1f"
build_flags = [
    "-DCMAKE_BUILD_TYPE=Release", "-DCMAKE_OSX_ARCHITECTURES=arm64",
    "-DCMAKE_OSX_DEPLOYMENT_TARGET=13.3", "-DBUILD_SHARED_LIBS=ON",
    "-DGGML_NATIVE=OFF", "-DGGML_METAL=ON", "-DGGML_METAL_EMBED_LIBRARY=ON",
    "-DGGML_BLAS=ON", "-DGGML_RPC=OFF", "-DGGML_OPENMP=OFF",
    "-DLLAMA_BUILD_IS_DEV=OFF", "-DLLAMA_BUILD_TESTS=OFF", "-DLLAMA_BUILD_EXAMPLES=OFF",
    "-DLLAMA_BUILD_APP=OFF", "-DLLAMA_BUILD_SERVER=ON", "-DLLAMA_BUILD_TOOLS=ON",
    "-DLLAMA_BUILD_UI=OFF", "-DLLAMA_USE_PREBUILT_UI=OFF", "-DLLAMA_OPENSSL=OFF",
    "-DLLAMA_SUBPROCESS=OFF", f"-DLLAMA_BUILD_NUMBER={release[1:]}",
    f"-DLLAMA_BUILD_COMMIT={revision[:8]}",
]


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def fetch(url, output):
    subprocess.run([
        "curl", "--fail", "--silent", "--show-error", "--location",
        "--proto", "=https", "--proto-redir", "=https", "--retry", "3",
        "--connect-timeout", "30", "--max-time", "300", "--output", str(output), url,
    ], check=True)


def rpaths(path):
    commands = subprocess.check_output(["otool", "-l", str(path)], text=True).splitlines()
    return [commands[index + 2].strip().split(" (offset", 1)[0].removeprefix("path ")
            for index, line in enumerate(commands) if line.strip() == "cmd LC_RPATH"]


def relocate(path):
    # Build-tree rpaths become invalid when the temporary build is removed.
    # All dylibs live beside the executable, with no system search fallback.
    for old in rpaths(path):
        subprocess.run(["install_name_tool", "-delete_rpath", old, str(path)], check=True)
    subprocess.run(["install_name_tool", "-add_rpath", "@loader_path", str(path)], check=True)
    # Mach-O edits invalidate the compiler's ad-hoc signature. Release CI
    # later replaces this local signature with the Developer ID signature.
    subprocess.run(["codesign", "--force", "--sign", "-", "--timestamp=none", str(path)], check=True)


def verify(directory):
    expected = set(binaries) | set(aliases) | {"LICENSE", "licenses", "BUILD-INFO.json"}
    actual = {p.name for p in directory.iterdir()}
    if actual != expected:
        raise RuntimeError(f"Runtime inventory differs: missing={expected - actual}, extra={actual - expected}")
    for name in binaries + ["LICENSE"]:
        path = directory / name
        if path.is_symlink() or not path.is_file() or path.stat().st_size == 0:
            raise RuntimeError(f"Expected nonempty regular file: {path}")
    if "Copyright (c) 2023-2026 The ggml authors" not in (directory / "LICENSE").read_text():
        raise RuntimeError("Archive lacks the pinned ggml copyright notice")
    for name, target in aliases.items():
        path = directory / name
        if not path.is_symlink() or os.readlink(path) != target or not path.exists():
            raise RuntimeError(f"Missing or incorrect library alias: {path}")
    actual_notices = {p.relative_to(directory / "licenses").as_posix()
                      for p in (directory / "licenses").rglob("*") if p.is_file()}
    expected_notices = dict(notices)
    expected_notices.update({name + ".LICENSE.txt": sha for name, sha in header_notices.items()})
    expected_notices["ggml/src/ggml-cpu/llamafile/sgemm.cpp.LICENSE.txt"] = sgemm_notice_hash
    expected_notices["ggml/src/ggml-cpu/ops.cpp.LICENSE.txt"] = yarn_notice_hash
    if actual_notices != set(expected_notices):
        raise RuntimeError("Source notice inventory differs from the pinned allowlist")
    for source, expected_hash in expected_notices.items():
        if digest(directory / "licenses" / source) != expected_hash:
            raise RuntimeError(f"Source notice hash mismatch: {source}")
    build_info = json.loads((directory / "BUILD-INFO.json").read_text())
    if build_info["revision"] != revision or build_info["sourceSha256"] != archive_hash or build_info["cmakeFlags"] != build_flags:
        raise RuntimeError("Build provenance differs from the pinned source and flags")
    if build_info["postLinkOperations"] != ["replace-rpaths-with-@loader_path", "ad-hoc-sign"]:
        raise RuntimeError("Build manifest lacks relocation/signing provenance")
    if set(build_info["binarySha256"]) != set(binaries):
        raise RuntimeError("Build manifest lacks the complete binary closure")
    for name, expected_hash in build_info["binarySha256"].items():
        if digest(directory / name) != expected_hash:
            raise RuntimeError(f"Unsigned build hash mismatch: {name}; verify before release signing")
    if platform.system() == "Darwin":
        for name in binaries:
            path = directory / name
            architecture = subprocess.check_output(["lipo", "-archs", str(path)], text=True).strip()
            if architecture != "arm64":
                raise RuntimeError(f"Unexpected architecture for {name}: {architecture}")
            if rpaths(path) != ["@loader_path"]:
                raise RuntimeError(f"Nonrelocatable runtime search path: {name}")
            load_commands = subprocess.check_output(["otool", "-l", str(path)], text=True)
            if not re.search(r"^\s+minos 13\.3$", load_commands, re.M):
                raise RuntimeError(f"Unexpected minimum macOS version: {name}")
            linkage = subprocess.check_output(["otool", "-L", str(path)], text=True)
            for line in linkage.splitlines()[1:]:
                dependency = line.strip().split(" (", 1)[0]
                if dependency.startswith(("/usr/lib/", "/System/Library/")):
                    continue
                if not dependency.startswith("@rpath/") or dependency[7:] not in expected:
                    raise RuntimeError(f"Unbundled dependency in {name}: {dependency}")
                if not (directory / dependency[7:]).is_file():
                    raise RuntimeError(f"Missing dependency in {name}: {dependency}")
    print(f"Verified {len(binaries)} binaries, {len(aliases)} aliases and {len(expected_notices) + 1} notices in {directory}")


if mode == "--verify":
    verify(destination)
    sys.exit(0)

if platform.system() != "Darwin" or platform.machine() != "arm64":
    raise RuntimeError("Building the optional Apple Silicon runtime requires a native arm64 macOS host")
if destination.is_symlink() or (destination.exists() and (
        not destination.is_dir() or (any(destination.iterdir()) and not (destination / "BUILD-INFO.json").is_file()))):
    raise RuntimeError("Refusing to replace a non-runtime destination")

# Validate the entire replacement before touching an earlier staged runtime.
destination.parent.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(prefix=".llama-stage-", dir=destination.parent) as work:
    work = Path(work)
    archive = Path(archive_path) if archive_path else work / "runtime.tar.gz"
    if not archive_path:
        fetch(f"https://codeload.github.com/ggml-org/llama.cpp/tar.gz/{revision}", archive)
    if archive.stat().st_size != int(archive_size) or digest(archive) != archive_hash:
        raise RuntimeError("Pinned llama source archive size or SHA-256 mismatch")
    staged = work / "runtime"
    staged.mkdir()
    source_root = work / f"llama.cpp-{revision}"
    # Unpack only ordinary files/directories under the known source root.
    with tarfile.open(archive, "r:gz") as source_archive:
        for entry in source_archive.getmembers():
            relative = Path(entry.name)
            if relative.is_absolute() or ".." in relative.parts or relative.parts[0] != source_root.name:
                raise RuntimeError(f"Invalid source archive path: {entry.name}")
            output_path = work / relative
            if entry.isdir():
                output_path.mkdir(parents=True, exist_ok=True)
            elif entry.isfile():
                output_path.parent.mkdir(parents=True, exist_ok=True)
                with source_archive.extractfile(entry) as source, output_path.open("wb") as output:
                    shutil.copyfileobj(source, output)
                output_path.chmod(entry.mode & 0o777)
            else:
                raise RuntimeError(f"Unexpected source archive entry: {entry.name}")
    build = work / "build"
    subprocess.run(["cmake", "-S", str(source_root), "-B", str(build)] + build_flags, check=True)
    subprocess.run(["cmake", "--build", str(build), "--target", "llama-server", "--config", "Release",
                    "--parallel", os.environ.get("LLAMA_BUILD_JOBS", "2")], check=True)
    ui_header = (build / "tools/ui/ui.h").read_text()
    if "/* #undef LLAMA_UI_HAS_ASSETS */" not in ui_header:
        raise RuntimeError("Refusing to stage a runtime containing unused embedded web UI assets")
    for name in binaries:
        source = build / "bin" / name
        if source.is_symlink() or not source.is_file():
            raise RuntimeError(f"Missing regular build output: {source}")
        shutil.copy2(source, staged / name)
        relocate(staged / name)
    shutil.copy2(source_root / "LICENSE", staged / "LICENSE")
    for name, target in aliases.items():
        (staged / name).symlink_to(target)
    for source, expected_hash in notices.items():
        output = staged / "licenses" / source
        output.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(source_root / source, output)
        if digest(output) != expected_hash:
            raise RuntimeError(f"Pinned source notice hash mismatch: {source}")
    for source, expected_hash in header_notices.items():
        comments = [match.group() for match in re.finditer(r"/\*.*?\*/", (source_root / source).read_text(), re.S)
                    if re.search(r"license|copyright|public domain", match.group(), re.I)]
        output = staged / "licenses" / (source + ".LICENSE.txt")
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text("\n\n".join(comments) + "\n")
        if digest(output) != expected_hash:
            raise RuntimeError(f"Pinned inline notice mismatch: {source}")
    source = "ggml/src/ggml-cpu/llamafile/sgemm.cpp"
    output = staged / "licenses" / (source + ".LICENSE.txt")
    output.parent.mkdir(parents=True, exist_ok=True)
    output.write_text((source_root / source).read_text().split("\n\n", 1)[0] + "\n")
    source = "ggml/src/ggml-cpu/ops.cpp"
    lines = [line for line in (source_root / source).read_text().splitlines()
             if "MIT licensed. Copyright (c) 2023 Jeffrey Quesnelle and Bowen Peng." in line]
    if len(lines) != 1:
        raise RuntimeError("Missing YaRN source attribution")
    # Preserve the source's copyright notice beside its declared MIT terms.
    (staged / "licenses" / (source + ".LICENSE.txt")).write_text(
        lines[0] + "\n\n" + (source_root / "LICENSE").read_text())
    (staged / "BUILD-INFO.json").write_text(json.dumps({
        "release": release, "revision": revision, "sourceSha256": archive_hash,
        "cmakeFlags": build_flags,
        "postLinkOperations": ["replace-rpaths-with-@loader_path", "ad-hoc-sign"],
        "compiler": subprocess.check_output(["clang", "--version"], text=True).strip(),
        "binarySha256": {name: digest(staged / name) for name in binaries},
    }, indent=2) + "\n")
    verify(staged)
    if destination.is_symlink():
        raise RuntimeError("Refusing to replace a symlink destination")
    if destination.exists():
        shutil.rmtree(destination)
    staged.rename(destination)
print(f"Staged {release} for Apple Silicon macOS 13.3+ at {destination}; no weights included.")
PY

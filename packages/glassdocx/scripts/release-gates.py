#!/usr/bin/env python3
"""Release metadata gates for the five GlassDocx crates and three npm packages.

    python3 scripts/release-gates.py [--publish]

Exits 1 when the shared version disagrees anywhere or CHANGELOG.md has no
section for it. The two launch gates -- a dated changelog section and a
disclosure contact in docs/security.md -- print WARNING lines, and --publish
makes them failures. scripts/release-dry-run.sh runs this, and the SDK CI runs
it on every GlassDocx pull request, so a broken gate shows before a release.
"""
import json
import re
import sys
import tomllib
from pathlib import Path

SDK = Path(__file__).resolve().parent.parent
REPO = SDK.parent.parent
NPM_FOLDERS = ("glassdocx", "glassdocx-editor", "glassdocx-viewer")
# Manifests outside this workspace that depend on its crates by path. A
# published crate that asks for an older version can resolve to it.
OUTSIDE_CONSUMERS = (
    SDK / "examples/consumer/Cargo.toml",
    REPO / "apps/desktop/src-tauri/Cargo.toml",
    REPO / "packages/glassslides/Cargo.toml",
    REPO / "packages/glassslides/crates/glassslides-core/Cargo.toml",
)
CONTACT_HEADING = "## Reporting a vulnerability"
CONTACT = re.compile(r"[\w.+-]+@[\w-]+(?:\.[\w-]+)+|https://\S+")


def dependency_tables(manifest):
    """Every dependency table, including [workspace.dependencies] and [target.*]."""
    owners = [("", manifest), ("workspace.", manifest.get("workspace", {}))]
    owners += [(f"target.{cfg}.", table) for cfg, table in manifest.get("target", {}).items()]
    for prefix, owner in owners:
        for kind in ("dependencies", "dev-dependencies", "build-dependencies"):
            yield prefix + kind, owner.get(kind, {})


def version_problems(version, members):
    problems = []
    consumers = [SDK / "Cargo.toml", *(SDK / member / "Cargo.toml" for member in members.values()), *OUTSIDE_CONSUMERS]
    for consumer in consumers:
        for table, dependencies in dependency_tables(tomllib.loads(consumer.read_text())):
            for key, spec in dependencies.items():
                crate = spec.get("package", key) if isinstance(spec, dict) else key
                if crate not in members or (isinstance(spec, dict) and spec.get("workspace")):
                    continue  # not ours, or inherited from [workspace.dependencies], checked there
                wanted = spec.get("version") if isinstance(spec, dict) else spec
                if wanted != version:
                    problems.append(f"{consumer.relative_to(REPO)} [{table}] {key} = {wanted!r}, not {version!r}")
    for folder in NPM_FOLDERS:
        package = json.loads((REPO / "packages" / folder / "package.json").read_text())
        if package["version"] != version:
            problems.append(f"packages/{folder}/package.json version {package['version']}, not {version}")
    return problems, len(consumers)


def main(arguments):
    if arguments not in ([], ["--publish"]):
        print("usage: release-gates.py [--publish]", file=sys.stderr)
        return 2
    publish = arguments == ["--publish"]

    workspace = tomllib.loads((SDK / "Cargo.toml").read_text())
    version = workspace["workspace"]["package"]["version"]
    members, problems, launch = {}, [], []
    for member in workspace["workspace"]["members"]:
        package = tomllib.loads((SDK / member / "Cargo.toml").read_text())["package"]
        members[package["name"]] = member
        if package.get("version") != {"workspace": True}:
            problems.append(f"{member}/Cargo.toml does not take version.workspace")
    version_list, manifest_count = version_problems(version, members)
    problems += version_list

    heading = re.search(rf"^## \[{re.escape(version)}\](.*)$", (SDK / "CHANGELOG.md").read_text(), re.M)
    if not heading:
        problems.append(f"CHANGELOG.md has no '## [{version}]' section")
    elif not re.fullmatch(r" - \d{4}-\d{2}-\d{2}", heading.group(1)):
        launch.append(f"CHANGELOG.md reads '{heading.group(0)}'; a release needs '## [{version}] - YYYY-MM-DD'.")

    # Positive, so deleting or rewording the placeholder cannot pass: the
    # section must name an address or URL, and the placeholder must be gone.
    # Joining lines keeps a reflowed paragraph from hiding the placeholder.
    security = (SDK / "docs/security.md").read_text()
    section = re.search(rf"^{re.escape(CONTACT_HEADING)}\n(.*?)(?=^#|\Z)", security, re.M | re.S)
    if not (section and CONTACT.search(section.group(1))):
        launch.append(f"docs/security.md has no '{CONTACT_HEADING}' section naming a disclosure email address or https URL.")
    if "must be verified" in " ".join(security.split()):
        launch.append("docs/security.md still says the support and disclosure contacts must be verified.")

    if publish:
        problems += launch
    if problems:
        print("Release gates failed:\n  " + "\n  ".join(problems), file=sys.stderr)
        return 1
    print(f"Version {version}: {len(members)} crates, {manifest_count} Cargo manifests, "
          f"{len(NPM_FOLDERS)} npm packages and CHANGELOG.md agree.")
    for item in launch:
        print(f"WARNING: {item} A publish fails until this is fixed.")
    if not launch:
        print("Launch gates pass: the changelog section is dated and security.md names a disclosure contact.")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))

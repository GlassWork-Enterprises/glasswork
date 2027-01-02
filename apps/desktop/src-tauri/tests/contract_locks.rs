//! Mechanical locks over contracts that exist in more than one place.
//!
//! GlassWork already has two of these and they work:
//! `tests/handler_registration.rs` proves every `#[tauri::command]` reaches
//! `generate_handler!`, and the render TOKEN LOCK
//! (`src/spreadsheet/render/tokens.rs`) reads the TypeScript back and fails
//! when a constant moves on one side only. The technique was never the
//! problem; each gate simply guarded only the two or three files whose
//! breakage had already hurt.
//!
//! These locks extend the same technique to the remaining duplicates: the
//! command surface, the agent event vocabulary, and the extension-to-kind
//! mapping. Each reads the OTHER side's source and fails loudly rather than
//! letting the copies drift.

#[path = "support/handler_list.rs"]
mod handler_list;
#[path = "support/production_source.rs"]
mod production_source;

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

fn crate_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
}

fn read(relative: &str) -> String {
    let path = crate_root().join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

/// PDF import/conversion are part of the full host suite, not just the
/// later focused gates. CI and release preflight must supply the same
/// pinned library to both the host adapter and standalone core.
#[test]
fn full_rust_ci_and_release_tests_receive_pdfium_before_they_run() {
    for (workflow, step) in [
        ("ci.yml", "Cargo test (lib + integration)"),
        ("release.yml", "Rust tests"),
    ] {
        let source = read(&format!("../../../.github/workflows/{workflow}"));
        let (before, after) = source.split_once(&format!("- name: {step}\n")).unwrap();
        assert!(
            before.contains("bash scripts/vendor-pdfium.sh linux-x64"),
            "{workflow}"
        );
        let test_step = after.split("run: cargo test --lib --tests").next().unwrap();
        for name in ["GLASSWORK_PDFIUM_LIB_DIR", "GLASSPDF_PDFIUM_LIB_DIR"] {
            assert!(
                test_step.contains(&format!("{name}: ${{{{ runner.temp }}}}/pdfium/lib")),
                "{workflow}: {name}"
            );
        }
    }
}

// RELEASE LOCK: the workflow copies and release config below must agree.

fn workflow(name: &str) -> String {
    read(&format!("../../../.github/workflows/{name}"))
}

/// A workflow's jobs as (id, body), in file order.
fn workflow_jobs(source: &str) -> Vec<(String, String)> {
    let (_, jobs) = source
        .split_once("\njobs:\n")
        .expect("the workflow has jobs");
    let header = regex::Regex::new(r"(?m)^  ([a-z][a-z0-9_-]*):\n").unwrap();
    let starts: Vec<(String, usize, usize)> = header
        .captures_iter(jobs)
        .map(|capture| {
            let whole = capture.get(0).unwrap();
            (capture[1].to_string(), whole.start(), whole.end())
        })
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(index, (id, _, body_start))| {
            let end = starts.get(index + 1).map_or(jobs.len(), |next| next.1);
            (id.clone(), jobs[*body_start..end].to_string())
        })
        .collect()
}

fn workflow_job(source: &str, id: &str) -> String {
    workflow_jobs(source)
        .into_iter()
        .find(|(job, _)| job == id)
        .unwrap_or_else(|| panic!("the workflow has a `{id}` job"))
        .1
}

/// A job's steps as (name, body), without blank or comment lines, so two
/// copies compare equal whatever comments sit around them.
fn workflow_steps(job: &str) -> Vec<(String, String)> {
    job.split("\n      - name: ")
        .skip(1)
        .map(|step| {
            let (name, body) = step.split_once('\n').unwrap_or((step, ""));
            let body: Vec<&str> = body
                .lines()
                .filter(|line| !line.trim().is_empty() && !line.trim_start().starts_with('#'))
                .collect();
            (name.to_string(), body.join("\n"))
        })
        .collect()
}

fn workflow_step<'a>(steps: &'a [(String, String)], name: &str) -> &'a str {
    &steps
        .iter()
        .find(|(step, _)| step == name)
        .unwrap_or_else(|| panic!("the job has a `{name}` step"))
        .1
}

/// The `KEY: value` lines of a step's `env:`.
fn step_env(step: &str) -> Vec<&str> {
    regex::Regex::new(r"(?m)^ {10}[A-Z][A-Z0-9_]*: .*$")
        .unwrap()
        .find_iter(step)
        .map(|line| line.as_str())
        .collect()
}

/// The tests and the installers use one compiler, so a release is never built
/// by a Rust the tests did not run on. Only the lint jobs differ: CI's Clippy
/// version is raised on its own, and release preflight lints with the same.
#[test]
fn ci_and_release_pin_the_same_rust_toolchains() {
    let action = regex::Regex::new(r"dtolnay/rust-toolchain@(\S+)").unwrap();
    let sources = [workflow("ci.yml"), workflow("release.yml")];
    let (mut lint, mut build) = (BTreeSet::new(), BTreeSet::new());
    let mut lint_jobs = Vec::new();
    for source in &sources {
        for (job, body) in workflow_jobs(source) {
            let lints = body.contains("cargo clippy");
            if lints {
                lint_jobs.push(job.clone());
            }
            for found in action.captures_iter(&body) {
                let versions = if lints { &mut lint } else { &mut build };
                versions.insert(found[1].to_string());
            }
        }
    }
    assert_eq!(lint_jobs, ["cargo-check", "preflight-rust-checks"]);
    for (jobs, versions) in [("lint", &lint), ("test and build", &build)] {
        assert_eq!(
            versions.len(),
            1,
            "one pinned Rust version for the {jobs} jobs: {versions:?}"
        );
        assert!(
            versions
                .iter()
                .all(|version| version.starts_with(|first: char| first.is_ascii_digit())),
            "a version, not a channel: {versions:?}"
        );
    }
    // SDK, evaluation and benchmark jobs should reproduce the same toolchains.
    for entry in fs::read_dir(crate_root().join("../../../.github/workflows")).unwrap() {
        let path = entry.unwrap().path();
        if !matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("yml" | "yaml")
        ) {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        for (job, body) in workflow_jobs(&source) {
            let expected = if body.contains("cargo clippy") {
                &lint
            } else {
                &build
            };
            for found in action.captures_iter(&body) {
                assert!(
                    expected.contains(&found[1]),
                    "{} {job} uses Rust {}",
                    path.display(),
                    &found[1]
                );
            }
        }
    }
    // A pinned version comes without the rustfmt and Clippy the runner's own
    // stable has. The host tests format generated Rust.
    for (source, job, components) in [
        (&sources[0], "cargo-check", "rustfmt, clippy"),
        (&sources[0], "cargo-test", "rustfmt"),
        (&sources[1], "preflight-rust-checks", "rustfmt, clippy"),
        (&sources[1], "preflight-rust-tests", "rustfmt"),
    ] {
        let steps = workflow_steps(&workflow_job(source, job));
        assert!(
            workflow_step(&steps, "Setup Rust").contains(&format!("components: {components}")),
            "{job} must install {components}"
        );
    }
}

/// Release preflight runs the same e2e and license gates as every push:
/// CI's real-core setup (without it pdf-reader-real-core.spec.ts skips),
/// CI's npm and THIRD_PARTY_LICENSES.md checks (that file ships in every
/// installer), CI's advisory, cloud API, eval corpus and grader checks, and
/// CI's cargo-deny license job plus the bans that fence the version-wide zip
/// and quick-xml ignores `cargo audit` reads, step for step.
#[test]
fn release_preflight_repeats_cis_e2e_and_license_gates() {
    let ci = workflow("ci.yml");
    let release = workflow("release.yml");
    let ci_e2e = workflow_steps(&workflow_job(&ci, "e2e"));
    let web = workflow_job(&release, "preflight-web");
    let suite = "run: pnpm --dir apps/desktop e2e --workers=2";
    assert!(web.lines().any(|line| line.trim() == suite));
    let release_web = workflow_steps(&web.replace(suite, "run: pnpm --dir apps/desktop e2e"));
    for name in [
        "Setup Rust",
        "Cache Cargo",
        "Fetch Linux PDFium for the real-core PDF specs",
        "Build the real-core CLIs",
        "Run Playwright suite",
    ] {
        assert_eq!(
            workflow_step(&release_web, name),
            workflow_step(&ci_e2e, name).trim_end_matches(" --workers=2"),
            "release.yml preflight-web `{name}` must match ci.yml e2e"
        );
    }
    for (job, name) in [
        ("npm-licenses", "Check npm dependency licenses"),
        (
            "third-party-licenses",
            "Check THIRD_PARTY_LICENSES.md is current",
        ),
    ] {
        assert_eq!(
            workflow_step(&release_web, name),
            workflow_step(&workflow_steps(&workflow_job(&ci, job)), name),
            "release.yml preflight-web must repeat ci.yml {job} `{name}`"
        );
    }
    for (release_job, job, name) in [
        (
            "preflight-rust-checks",
            "rust-audit",
            "Audit Rust dependencies",
        ),
        (
            "preflight-rust-checks",
            "rust-audit",
            "Audit the other Cargo workspaces",
        ),
        (
            "preflight-cloud-and-graders",
            "cloud-api",
            "TypeScript type check (cloud-api)",
        ),
        (
            "preflight-cloud-and-graders",
            "cloud-api",
            "Cloud API tests",
        ),
        (
            "preflight-cloud-and-graders",
            "test",
            "Validate eval task corpus",
        ),
        (
            "preflight-cloud-and-graders",
            "eval-grader",
            "Grader self-test",
        ),
        (
            "preflight-cloud-and-graders",
            "eval-grader",
            "Safety gate self-tests",
        ),
    ] {
        assert_eq!(
            workflow_step(&workflow_steps(&workflow_job(&release, release_job)), name),
            workflow_step(&workflow_steps(&workflow_job(&ci, job)), name),
            "release.yml {release_job} must repeat ci.yml {job} `{name}`"
        );
    }
    let bans = "Check reviewed parents of old zip and quick-xml copies";
    let mut licenses = workflow_steps(&workflow_job(&ci, "rust-licenses"));
    licenses.push((
        bans.to_string(),
        workflow_step(&workflow_steps(&workflow_job(&ci, "rust-audit")), bans).to_string(),
    ));
    assert_eq!(
        workflow_steps(&workflow_job(&release, "preflight-rust-licenses")),
        licenses,
        "release.yml preflight-rust-licenses must repeat ci.yml rust-licenses, then rust-audit's bans"
    );
}

/// The IronCalc fork is no workspace member and ignores its own Cargo.lock,
/// so a plain `cargo test` there resolves the newest compatible versions,
/// not the ones the app ships. Both workflows pin it to the host lock.
#[test]
fn ironcalc_fork_tests_run_the_shipped_dependency_versions() {
    let step = |file: &str, job: &str, name: &str| -> String {
        workflow_step(&workflow_steps(&workflow_job(&workflow(file), job)), name).to_string()
    };
    let ci = step(
        "ci.yml",
        "cargo-test",
        "Cargo test (vendored IronCalc fork)",
    );
    let release = step(
        "release.yml",
        "preflight-rust-tests",
        "Rust tests (vendored IronCalc fork)",
    );
    assert_eq!(
        release, ci,
        "release.yml must repeat ci.yml's IronCalc fork tests"
    );
    assert!(
        ci.contains("working-directory: apps/desktop/src-tauri/vendor/ironcalc_base")
            && ci.contains("cp ../../Cargo.lock Cargo.lock")
            && ci.contains("cargo test --locked"),
        "the IronCalc fork tests must start from the host Cargo.lock and run --locked: {ci}"
    );
}

/// Three gates exist only if a workflow runs them. The eval runner compiles
/// under no shipped feature set; the round-trip goldens skip a missing
/// openpyxl outside CI; the tariff expiry test is `#[ignore]`d so the
/// ordinary suite never depends on the date. Each step is named here so
/// deleting or renaming one turns this red.
#[test]
fn workflows_run_the_gates_nothing_else_does() {
    let steps = |file: &str, job: &str| -> Vec<(String, String)> {
        workflow_steps(&workflow_job(&workflow(file), job))
    };
    let position = |steps: &[(String, String)], name: &str| -> usize {
        steps
            .iter()
            .position(|(step, _)| step == name)
            .unwrap_or_else(|| panic!("the job has a `{name}` step"))
    };

    let eval = "Cargo check (eval runner)";
    let ci_check = steps("ci.yml", "cargo-check");
    let release_check = steps("release.yml", "preflight-rust-checks");
    assert_eq!(
        workflow_step(&release_check, eval),
        workflow_step(&ci_check, eval),
        "release.yml must repeat ci.yml's eval-runner check"
    );
    assert!(workflow_step(&ci_check, eval)
        .contains("run: cargo check --features eval-runner --all-targets"));
    assert!(
        read("Cargo.toml").contains("\neval-runner = []"),
        "the eval-runner feature was renamed; rename it in both workflows"
    );

    let openpyxl = "Install openpyxl for the round-trip goldens";
    let pin = read("evals/doc-tasks/requirements.txt")
        .lines()
        .find(|line| line.starts_with("openpyxl=="))
        .expect("requirements.txt pins openpyxl")
        .to_string();
    for (file, job, tests) in [
        ("ci.yml", "cargo-test", "Cargo test (lib + integration)"),
        ("release.yml", "preflight-rust-tests", "Rust tests"),
    ] {
        let job_steps = steps(file, job);
        assert!(
            workflow_step(&job_steps, openpyxl).contains(&format!("'{pin}'")),
            "{file}: openpyxl must be installed at the eval grader's pin, {pin}"
        );
        assert!(
            position(&job_steps, openpyxl) < position(&job_steps, tests),
            "{file}: openpyxl must be installed before `{tests}`"
        );
    }
    assert!(
        read("tests/roundtrip_goldens.rs").contains("std::env::var_os(\"CI\").is_none()"),
        "the goldens no longer fail under CI when openpyxl is missing"
    );

    let provider_gate = "Critical scripted provider faults";
    let ci_tests = steps("ci.yml", "cargo-test");
    let faults = workflow_step(&ci_tests, provider_gate);
    assert!(faults.contains(
        "xvfb-run -a dbus-run-session -- python3 evals/doc-tasks/desktop_faults.py --critical"
    ));
    assert!(faults.contains("unittest test_desktop_faults"));
    assert_eq!(
        faults,
        workflow_step(&steps("release.yml", "preflight-rust-tests"), provider_gate)
    );

    let release_tests = steps("release.yml", "preflight-rust-tests");
    let tariffs = workflow_step(&release_tests, "Tariffs outlive the release window");
    let gate = "every_tariff_outlives_a_release_built_today";
    assert!(tariffs.contains(&format!(
        "run: cargo test --lib llm::spending_tariff::tests::{gate} -- --ignored --exact"
    )));
    let owner = read("src/llm/spending_tariff.rs");
    let declared = owner
        .find(&format!("fn {gate}()"))
        .unwrap_or_else(|| panic!("spending_tariff.rs has no `{gate}` test"));
    assert!(
        owner[..declared].trim_end().ends_with("date\"]"),
        "`{gate}` must stay #[ignore]d: the release step runs it with --ignored"
    );
    let tariff_env = step_env(tariffs);
    for line in step_env(workflow_step(&release_tests, "Rust tests")) {
        assert!(
            tariff_env.contains(&line),
            "the tariff gate must repeat `{}` so cargo reuses the test build",
            line.trim()
        );
    }
}

/// LATENCY LOCKS, the gates: the latency specs live outside the default e2e run
/// (`e2e-latency/`, read only by `playwright.latency.config.ts`), so the
/// gates exist only while a workflow runs them. It runs them in both
/// engines, through the package script, and every spec there is tagged a
/// probe, which prints, or a gate, which the workflow selects.
#[test]
fn the_latency_gates_run_in_a_workflow_and_stay_out_of_the_default_e2e_run() {
    let job = workflow_job(&workflow("substrate-latency.yml"), "gates");
    let run = workflow_step(&workflow_steps(&job), "Run the latency gates").to_string();
    assert!(
        run.contains("run: pnpm --dir apps/desktop latency:gates --project=${{ matrix.browser }}"),
        "substrate-latency.yml must run the gates through the package script: {run}"
    );
    for browser in ["chromium", "webkit"] {
        assert!(
            job.contains(&format!("- browser: {browser}\n")),
            "substrate-latency.yml no longer runs the gates in {browser}"
        );
    }
    // The bundle under test is built from every workspace package it names.
    let paths = workflow("substrate-latency.yml");
    let package = regex::Regex::new(r#""@glasswork/([a-z-]+)": "workspace:"#).unwrap();
    for found in package.captures_iter(&read("../package.json")) {
        let filter = format!("      - 'packages/{}/**'\n", &found[1]);
        assert_eq!(
            paths.matches(&filter).count(),
            2,
            "substrate-latency.yml must run on pushes and pull requests that touch {filter}"
        );
    }
    // A pull request also builds the base's bundle and hands it to the
    // paired gates, which skip without one.
    assert!(
        workflow_step(&workflow_steps(&job), "Build the base bundle")
            .contains("pnpm --dir apps/desktop build")
            && run.contains(
                "GLASSWORK_LATENCY_BASE_DIST: ${{ github.event_name == 'pull_request' && format('{0}/base/apps/desktop/dist', github.workspace) || '' }}"
            ),
        "substrate-latency.yml must build the base bundle and name it to the paired gates: {run}"
    );
    assert!(
        read("../package.json").contains(
            r#""latency:gates": "playwright test --config playwright.latency.config.ts --grep @gate""#
        ),
        "apps/desktop/package.json: latency:gates must select the @gate tests of the latency config"
    );
    assert!(
        read("../playwright.latency.config.ts").contains("testDir: './e2e-latency'")
            && read("../playwright.config.ts").contains("testDir: './e2e'"),
        "the default Playwright config must not read e2e-latency/"
    );
    let title = regex::Regex::new(r#"(?m)^\s*test\((?:`|')([^`']+)"#).unwrap();
    let mut gates = 0;
    for entry in fs::read_dir(crate_root().join("../e2e-latency")).unwrap() {
        let path = entry.unwrap().path();
        if !path.to_string_lossy().ends_with(".spec.ts") {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        for found in title.captures_iter(&source) {
            let name = &found[1];
            gates += usize::from(name.contains("@gate"));
            assert!(
                name.contains("@gate") || name.contains("@probe"),
                "{}: `{name}` is neither a @gate nor a @probe, so no command runs it",
                path.display()
            );
        }
    }
    assert!(gates >= 2, "found only {gates} latency gates");
}

/// The `[profile.release]` lines of a manifest that set how fast its code
/// runs.
fn release_speed_settings(manifest: &str) -> Vec<String> {
    let profile = manifest
        .split_once("\n[profile.release]\n")
        .expect("a [profile.release] table")
        .1;
    let mut settings: Vec<String> = profile
        .split("\n[")
        .next()
        .unwrap()
        .lines()
        .map(str::trim)
        .filter(|line| {
            ["lto", "codegen-units", "panic", "opt-level"]
                .iter()
                .any(|key| line.starts_with(key))
        })
        .map(str::to_string)
        .collect();
    settings.sort();
    settings
}

/// LATENCY LOCKS, the commands: `docs/latency.md` gives each substrate its
/// command, and each names something that still exists: a core's bench, the
/// ignored GlassSheet tables, a package script. A bench builds with the
/// desktop's release settings, so a number it prints is one the app pays.
#[test]
fn the_documented_latency_commands_name_what_exists() {
    let doc = read("../../../docs/latency.md");
    let desktop = release_speed_settings(&read("Cargo.toml"));
    assert!(
        desktop.len() >= 3,
        "the desktop's release profile lost a setting: {desktop:?}"
    );
    for core in ["glassdocx", "glasspdf", "glassslides"] {
        let manifest = format!("packages/{core}/bench/Cargo.toml");
        assert!(
            doc.contains(&format!("--manifest-path {manifest}")),
            "docs/latency.md no longer gives the command for {manifest}"
        );
        assert_eq!(
            release_speed_settings(&read(&format!("../../../{manifest}"))),
            desktop,
            "{manifest} must build with the desktop's release settings"
        );
    }
    let tables = "spreadsheet::performance::print_latency_tables";
    assert!(
        doc.contains(&format!("-- --ignored --nocapture --exact {tables}")),
        "docs/latency.md no longer gives the command for `{tables}`"
    );
    let owner = read("src/spreadsheet/performance.rs");
    let declared = owner
        .find("fn print_latency_tables()")
        .expect("performance.rs has no `print_latency_tables` test");
    assert!(
        owner[..declared].trim_end().ends_with("quiet machine\"]"),
        "`print_latency_tables` must stay #[ignore]d: its command runs it with --ignored"
    );
    let package = read("../package.json");
    for script in ["latency:probe", "latency:gates"] {
        // The whole name: `latency:probes` is another script.
        let named =
            regex::Regex::new(&format!(r"pnpm --dir apps/desktop {script}(?:[ `\n]|$)")).unwrap();
        assert!(
            named.is_match(&doc),
            "docs/latency.md no longer gives the `{script}` command"
        );
        assert!(
            package.contains(&format!("\"{script}\": \"playwright test ")),
            "apps/desktop/package.json has no `{script}` script"
        );
    }
    let base = "GLASSWORK_LATENCY_BASE_DIST";
    assert!(
        doc.contains(base)
            && read("../e2e-latency/support/bundles.ts").contains(&format!("process.env.{base}")),
        "docs/latency.md and the latency config must name one base-bundle variable, `{base}`"
    );
}

/// The body of the first function in `source` whose text holds `signature`,
/// which ends at its parameter list's opening bracket.
fn function_body<'a>(source: &'a str, signature: &str) -> &'a str {
    let parameters = source
        .find(signature)
        .unwrap_or_else(|| panic!("no `{signature}`"))
        + signature.len()
        - 1;
    let after = parameters + bracketed(source, parameters).len() + 2;
    bracketed(source, after + source[after..].find('{').unwrap())
}

/// LATENCY LOCKS, the bench: two rows of the GlassPDF bench time what the
/// host does to a PDF before its first render request. A core cannot call
/// its host, so the bench repeats the host's calls: each row makes exactly
/// the core calls its host function makes, opens the file the same way, and
/// the bench's copy of the import's preview rule is the host's.
#[test]
fn the_glasspdf_bench_repeats_the_hosts_calls_before_a_first_render() {
    let bench = read("../../../packages/glasspdf/bench/src/main.rs");
    let import = read("src/artifact_import.rs");
    let handles = read("src/pdf_handles.rs");
    let call = regex::Regex::new(r"\bdocument\s*\.\s*([a-z_]+)\(").unwrap();
    let calls = |bodies: &[&str]| -> std::collections::BTreeSet<String> {
        bodies
            .iter()
            .flat_map(|body| call.captures_iter(body))
            .map(|found| found[1].to_string())
            .collect()
    };
    let (import_row, reader_row) = ("fn import_like(", "fn reader_open_like(");
    let (preview, paragraphs) = ("fn pdf_preview_text(", "fn preview_paragraphs(");
    assert_eq!(
        calls(&[
            function_body(&bench, import_row),
            function_body(&bench, preview)
        ]),
        calls(&[
            function_body(&import, "fn import_pdf("),
            function_body(&import, preview)
        ]),
        "the bench's import-like row must make the core calls `import_pdf` makes"
    );
    assert_eq!(
        calls(&[function_body(&bench, reader_row)]),
        calls(&[function_body(&handles, "fn open(")]),
        "the bench's reader-open-like row must make the core calls the registry's `open` makes"
    );
    // The import reads the file lazily; the reader's open reads it whole.
    assert!(
        function_body(&import, "fn import_pdf(").contains("glass_pdf::open_file(")
            && function_body(&read("src/glass_pdf/mod.rs"), "fn open_file(")
                .contains("PdfDocument::open_reader(")
            && function_body(&bench, import_row).contains("PdfDocument::open_reader("),
        "the bench's import-like row must open the file as `import_pdf` does"
    );
    assert!(
        function_body(&handles, "fn open(").contains("PdfDocument::open(bytes)")
            && function_body(&bench, reader_row).contains("PdfDocument::open(bytes"),
        "the bench's reader-open-like row must open the file as the registry's `open` does"
    );
    let squeezed = |text: &str| text.split_whitespace().collect::<String>();
    for function in [preview, paragraphs] {
        assert_eq!(
            squeezed(function_body(&bench, function)),
            squeezed(function_body(&import, function)),
            "the bench's `{function}` must stay the host's"
        );
    }
    let limits: Vec<&str> = bench
        .lines()
        .filter(|line| line.starts_with("const IMPORT_PREVIEW_"))
        .collect();
    assert_eq!(
        limits.len(),
        2,
        "the bench lost a preview limit: {limits:?}"
    );
    for limit in limits {
        assert!(
            import.contains(&format!("\n{limit}\n")),
            "the bench's `{limit}` is not the host's"
        );
    }
}

/// LATENCY LOCKS, the bounds: the gates table of `docs/latency.md` states the
/// bound each browser gate enforces, read here from the spec that enforces
/// it.
#[test]
fn the_latency_doc_states_the_bounds_the_browser_gates_enforce() {
    let doc = read("../../../docs/latency.md");
    let docx = read("../e2e-latency/docx.spec.ts");
    let grid = read("../e2e-latency/grid.spec.ts");
    // The number a declaration sets, as its source spells it.
    let set = |source: &str, declaration: &str| -> String {
        let value = source
            .split_once(declaration)
            .unwrap_or_else(|| panic!("no `{declaration}`"))
            .1;
        value[..value.find([';', ',', ' ', '}']).unwrap()].to_string()
    };
    let bold = set(&docx, "const BOLD_GROWTH_BOUND = ");
    let patch = set(&docx, "const PATCH_SHARE = ");
    let pair = set(
        &read("../e2e-latency/support/bundles.ts"),
        "export const PAIR_ALLOWANCE = ",
    );
    let arrows = grid
        .split_once("const ARROW_GROWTH_ALLOWANCE")
        .expect("grid.spec.ts has no ARROW_GROWTH_ALLOWANCE")
        .1;
    let (chromium, webkit) = (set(arrows, "chromium: "), set(arrows, "webkit: "));
    let floor = set(&grid, "const ARROW_GROWTH_FLOOR_MS = ");
    for (gate, bound) in [
        ("`docx @gate`, growth", format!("{bold}x")),
        (
            "`grid @gate`, growth",
            format!("{chromium}x in Chromium, {webkit}x in WebKit, plus {floor} ms"),
        ),
        ("`docx @gate`, patch", format!("{patch}x")),
        ("`docx @gate`, paired", format!("{pair}x")),
        ("`grid @gate`, paired", format!("{pair}x plus {floor} ms")),
    ] {
        let row = doc
            .lines()
            .find(|line| line.starts_with(&format!("| {gate}")))
            .unwrap_or_else(|| panic!("docs/latency.md has no row for {gate}"));
        assert!(
            row.ends_with(&format!("| {bound} |")),
            "docs/latency.md must give {gate} the bound its spec enforces, {bound}: {row}"
        );
    }
}

/// cargo-deny-action is a Docker action: the runner builds its image before
/// the job's first step, so a `docker image prune --all` in the same job
/// deletes it and the license check fails every time.
#[test]
fn no_job_prunes_its_own_docker_action_image() {
    let directory = crate_root().join("../../../.github/workflows");
    for entry in fs::read_dir(&directory).unwrap() {
        let path = entry.unwrap().path();
        let source = fs::read_to_string(&path).unwrap();
        for (job, body) in workflow_jobs(&source) {
            assert!(
                !(body.contains("docker image prune")
                    && body.contains("uses: EmbarkStudios/cargo-deny-action")),
                "{} job `{job}` prunes Docker images and uses cargo-deny-action; give the license check its own job",
                path.display()
            );
        }
    }
}

/// One invocation compiles and runs the complete host gate. Resource logging
/// must not replace tests or hide Cargo's status, including on failure.
#[test]
fn ci_compile_diagnostics_reuse_the_full_test_gate() {
    let steps = workflow_steps(&workflow_job(&workflow("ci.yml"), "cargo-test"));
    assert!(!steps
        .iter()
        .any(|(name, _)| name == "Compile Rust test binaries"));
    let execute = workflow_step(&steps, "Cargo test (lib + integration)");
    assert!(execute.contains("run: bash ../../../scripts/ci/run-rust-host-tests.sh"));
    assert!(step_env(execute).contains(&r#"          CARGO_BUILD_JOBS: "2""#));
    let script = read("../../../scripts/ci/run-rust-host-tests.sh");
    let commands: Vec<_> = script
        .lines()
        .filter(|line| line.starts_with("cargo test "))
        .collect();
    assert_eq!(
        commands,
        ["cargo test --lib --tests --no-fail-fast --locked --jobs 2 --timings 9>&- || status=$?"]
    );
    assert!(script.contains(r#"exit "$status""#));
    assert!(script.contains("sample < 720"));
    assert!(script.contains("2097152 - 4096"));
    assert!(script.contains("head -c 4096"));
    assert!(script.contains("pcpu,rss,comm"));
    assert!(script.contains("timeout 5s"));
    assert!(script.contains("read -r -t 30 -u 9 stop"));
    assert!(!script.contains("kill "));
    assert!(!script.contains("ps -ef"));
    let setup = workflow_step(&steps, "Setup Rust");
    assert!(setup.contains("dtolnay/rust-toolchain@1.99.1"));
    // Code-eval fixture validation invokes cargo fmt on generated Rust.
    assert!(setup.contains("components: rustfmt"));
    let retention = workflow_step(&steps, "Retain native PDF gate logs and Rust build timings");
    assert!(retention.contains("if: always()"));
    assert!(retention.contains("apps/desktop/src-tauri/target/cargo-timings/"));
    assert!(retention.contains("${{ runner.temp }}/pdf-reliability/"));
    assert!(retention.contains("${{ runner.temp }}/rust-host-gate/"));
}

#[test]
fn ci_runs_full_playwright_suites_and_requires_platform_results() {
    let ci = workflow("ci.yml");
    for (job, step) in [
        ("e2e", "Run Playwright suite"),
        ("windows-web", "Run Playwright suite on Windows"),
    ] {
        let body = workflow_job(&ci, job);
        assert!(!body.contains("matrix:"));
        let steps = workflow_steps(&body);
        assert!(
            workflow_step(&steps, step).ends_with("run: pnpm --dir apps/desktop e2e --workers=2")
        );
    }
    let windows = workflow_steps(&workflow_job(&ci, "windows-web"));
    assert_eq!(
        workflow_step(&windows, "Run frontend tests on Windows").trim(),
        "run: pnpm --dir apps/desktop test"
    );
    let linux = workflow_job(&ci, "e2e-required");
    assert!(linux.contains("    name: Playwright E2E\n    needs: [packaging-changes, e2e]\n"));
    assert!(linux.contains(r#"run: test "${{ needs.e2e.result }}" = success"#));
    let mac = workflow_job(&ci, "macos-packaged-smoke");
    assert!(mac.contains("    name: macOS app + packaged smoke\n    needs: [packaging-changes, macos-regressions, macos-installer]\n"));
    assert!(mac.contains(r#"test "${{ needs.macos-regressions.result }}" = success"#));
    assert!(mac.contains(r#"test "${{ needs.macos-installer.result }}" = success"#));
}

#[test]
fn required_windows_check_counts_every_parallel_job() {
    let ci = workflow("ci.yml");
    let gate = workflow_job(&ci, "windows-packaged-smoke");
    assert!(gate.contains("    name: Windows installer + packaged smoke\n"));
    assert!(gate.contains(
        "    needs: [packaging-changes, windows-web, windows-rust, windows-installer]\n"
    ));
    let steps = workflow_steps(&gate);
    let check = workflow_step(&steps, "Require all Windows checks");
    for job in ["windows-web", "windows-rust", "windows-installer"] {
        let body = workflow_job(&ci, job);
        assert!(body.contains("    runs-on: windows-latest\n"));
        assert!(body.contains("    needs: packaging-changes\n"));
        assert!(check.lines().any(
            |line| line.trim() == format!(r#"test "${{{{ needs.{job}.result }}}}" = success"#)
        ));
    }
}

#[test]
fn release_uses_only_same_run_mac_dependencies_before_signing() {
    let release = workflow("release.yml");
    let compile = workflow("mac-dependencies.yml");
    let rehearsal = workflow("mac-dependency-rehearsal.yml");
    for source in [&compile, &rehearsal] {
        assert!(source.contains("contents: read"));
        assert!(source.contains("--no-bundle --no-sign"));
        for forbidden in [
            "secrets:",
            "secrets.",
            "environment:",
            "contents: write",
            "continue-on-error",
        ] {
            assert!(!source.contains(forbidden), "{forbidden}");
        }
    }
    assert!(compile.contains("cargo clean --release --target \"$TARGET\" -p glasswork"));
    let signing = workflow_job(&release, "tauri-release");
    let restore = "uses: ./.github/actions/restore-mac-deps";
    assert!(signing.find(restore).unwrap() < signing.find("secrets.APPLE_").unwrap());
    assert!(signing.contains("-verify_arch arm64 x86_64"));
    for (arch, target) in [
        ("arm", "aarch64-apple-darwin"),
        ("intel", "x86_64-apple-darwin"),
    ] {
        let id = format!("preflight-mac-{arch}");
        for source in [&release, &rehearsal] {
            let body = workflow_job(source, &id);
            assert!(body.contains("uses: ./.github/workflows/mac-dependencies.yml"));
            assert!(body.contains(&format!("target: {target}")));
            for output in ["artifact", "checksum"] {
                assert!(source.contains(&format!("needs.{id}.outputs.{output}")));
            }
        }
    }
}

/// The other release locks compare what a gate runs; this one keeps it
/// running and counting. A step switched off by `if: false`, a failure
/// swallowed by `continue-on-error`, or a preflight dropped from `needs:`
/// leaves every gate's text in place, so each condition in both workflows
/// is named here and a new one needs a reviewed entry.
#[test]
fn no_release_or_ci_gate_is_switched_off() {
    let condition = regex::Regex::new(r#"^\s*(?:- )?["']?if["']?\s*:\s*(.*)$"#).unwrap();
    // (job, step or "" for the job itself, condition), in file order.
    let conditions = |source: &str| -> Vec<(String, String, String)> {
        let mut found = Vec::new();
        for (job, body) in workflow_jobs(source) {
            let mut step = String::new();
            for line in body.lines() {
                if let Some(name) = line.strip_prefix("      - name: ") {
                    step = name.to_string();
                } else if line.starts_with("      - ") {
                    step = line.trim().to_string();
                } else if line.starts_with("    ") && !line.starts_with("     ") {
                    step.clear(); // one of the job's own keys
                }
                if let Some(value) = condition.captures(line) {
                    found.push((job.clone(), step.clone(), value[1].trim().to_string()));
                }
            }
        }
        found
    };
    let expected = |rows: &[(&str, &str, &str)]| -> Vec<(String, String, String)> {
        rows.iter()
            .map(|(job, step, value)| (job.to_string(), step.to_string(), value.to_string()))
            .collect()
    };
    const PROTECTED_TAG: &str = "github.event_name == 'push' && github.ref_type == 'tag' && startsWith(github.ref, 'refs/tags/v') && github.ref_protected && !github.event.deleted";
    const RUN_AFTER_FAILURE: &str = "${{ !cancelled() }}";
    let ci = workflow("ci.yml");
    let release = workflow("release.yml");
    assert_eq!(
        conditions(&release),
        expected(&[
            ("release-secrets", "", PROTECTED_TAG),
            (
                "preflight-rust-tests",
                "Setup Python for the safety gate",
                RUN_AFTER_FAILURE
            ),
            (
                "preflight-rust-tests",
                "P0 safety traps (release gate)",
                RUN_AFTER_FAILURE
            ),
            (
                "preflight-rust-tests",
                "Retain P0 safety results",
                RUN_AFTER_FAILURE
            ),
            ("tauri-release", "", PROTECTED_TAG),
            ("publish-release", "", PROTECTED_TAG),
        ]),
        "release.yml: a job or step gained, lost or changed an `if:`"
    );
    let full = "needs.packaging-changes.outputs.readme != 'true'";
    let delayed = "${{ !cancelled() && needs.packaging-changes.outputs.readme != 'true' }}";
    let aggregate = "always() && needs.packaging-changes.outputs.readme != 'true'";
    let packaging = "needs.packaging-changes.outputs.relevant == 'true'";
    assert_eq!(
        conditions(&ci),
        expected(&[
            ("cloud-api", "", full),
            ("lint-and-typecheck", "", full),
            ("test", "", full),
            ("eval-grader", "", delayed),
            ("build", "", delayed),
            ("cargo-check", "", full),
            ("cargo-test", "", full),
            (
                "cargo-test",
                "Setup Python for the safety gate",
                RUN_AFTER_FAILURE
            ),
            ("cargo-test", "P0 safety traps (CI gate)", RUN_AFTER_FAILURE),
            ("cargo-test", "Retain P0 safety results", RUN_AFTER_FAILURE),
            (
                "cargo-test",
                "Retain native PDF gate logs and Rust build timings",
                "always()"
            ),
            ("e2e", "", full),
            ("e2e", "Upload Playwright artifacts", "always()"),
            ("e2e-required", "", aggregate),
            ("windows-web", "", full),
            (
                "windows-web",
                "Retain Windows Playwright attempt evidence",
                "always()"
            ),
            ("windows-rust", "", full),
            ("windows-installer", "", full),
            (
                "windows-installer",
                "Upload Windows installer on failure",
                "failure()"
            ),
            ("windows-packaged-smoke", "", aggregate),
            ("macos-regressions", "", packaging),
            ("macos-installer", "", packaging),
            ("macos-installer", "Upload bundles on failure", "failure()"),
            (
                "macos-packaged-smoke",
                "",
                "always() && needs.packaging-changes.outputs.relevant == 'true'"
            ),
            ("linux-packaged-smoke", "", packaging),
            (
                "linux-packaged-smoke",
                "Upload bundles on failure",
                "failure()"
            ),
            ("rust-audit", "", full),
            ("rust-licenses", "", full),
            ("third-party-licenses", "", delayed),
            ("npm-licenses", "", delayed),
        ]),
        "ci.yml: a job or step gained, lost or changed an `if:`"
    );
    for (name, source) in [("ci.yml", &ci), ("release.yml", &release)] {
        assert!(
            !source
                .lines()
                .any(|line| !line.trim_start().starts_with('#')
                    && line.contains("continue-on-error")),
            "{name}: `continue-on-error` turns a failed gate green"
        );
    }

    let needs = |job: &str| -> BTreeSet<String> {
        let body = workflow_job(&release, job);
        let line = body
            .lines()
            .find_map(|line| line.strip_prefix("    needs:"))
            .unwrap_or_else(|| panic!("release.yml: `{job}` has a one-line `needs:`"));
        line.trim()
            .trim_matches(['[', ']'])
            .split(',')
            .map(|name| name.trim().to_string())
            .collect()
    };
    let preflights: BTreeSet<String> = workflow_jobs(&release)
        .into_iter()
        .map(|(id, _)| id)
        .filter(|id| id.starts_with("preflight-"))
        .collect();
    assert_eq!(
        needs("tauri-release"),
        preflights,
        "tauri-release must wait for every preflight job"
    );
    assert_eq!(
        needs("release-secrets"),
        BTreeSet::from(["release-policy".to_string()]),
        "check the environment before scheduling a signing job"
    );
    for preflight in &preflights {
        assert_eq!(
            needs(preflight),
            BTreeSet::from(["release-secrets".to_string()]),
            "{preflight} must wait for the protected secret check"
        );
    }
    assert_eq!(
        needs("publish-release"),
        BTreeSet::from(["tauri-release".to_string()])
    );
}

/// The safety gates reuse the test build only while their cargo env equals
/// the test step's; a drifted RUSTFLAGS would rebuild the whole graph on
/// runners already short of disk.
#[test]
fn safety_gates_reuse_the_test_build_they_follow() {
    for (name, job, test_step, safety_step) in [
        (
            "ci.yml",
            "cargo-test",
            "Cargo test (lib + integration)",
            "P0 safety traps (CI gate)",
        ),
        (
            "release.yml",
            "preflight-rust-tests",
            "Rust tests",
            "P0 safety traps (release gate)",
        ),
    ] {
        let steps = workflow_steps(&workflow_job(&workflow(name), job));
        let safety = workflow_step(&steps, safety_step);
        let safety_env = step_env(safety);
        for line in step_env(workflow_step(&steps, test_step)) {
            assert!(
                safety_env.contains(&line),
                "{name}: `{safety_step}` must repeat `{}` from `{test_step}`",
                line.trim()
            );
        }
        assert!(safety.contains("evals/safety/run.py"), "{name}");
        assert_eq!(
            safety.contains("run.py --release"),
            name == "release.yml",
            "{name}: only the release runs the release gate"
        );
        // The whole command, so no `|| true` rides behind it.
        assert!(
            safety.contains("evals/safety/run.py'")
                || safety.contains("evals/safety/run.py --release'"),
            "{name}: `{safety_step}` runs something beside run.py: {safety}"
        );
    }
    // The gate's own judge is tested where Python runs without a Rust build.
    let judge = workflow_steps(&workflow_job(&workflow("ci.yml"), "eval-grader"));
    assert_eq!(
        workflow_step(&judge, "Safety gate self-tests").trim(),
        "run: python3 -m unittest discover -s evals/safety -v"
    );
}

/// release-secrets requires exactly the updater and Apple secrets the build
/// hands the bundler, and signing-setup.md documents each one. A secret on
/// one list only would reach the build unchecked. The Apple secrets reach
/// only the steps that sign: written to `$GITHUB_ENV`, they would reach
/// every later step, the packaged-app smoke included.
#[test]
fn release_requires_every_signing_secret_it_uses() {
    let release = workflow("release.yml");
    let secrets_steps = workflow_steps(&workflow_job(&release, "release-secrets"));
    let environment_guard = "run: bash .github/scripts/release-environment-guard.sh signing";
    let ci = workflow("ci.yml");
    assert!(!ci.contains("environment: signing"));
    assert!(!ci.contains("environment: release"));
    assert!(!ci.contains("secrets.APPLE_"));
    assert!(!ci.contains("secrets.TAURI_SIGNING_"));
    for (job, body) in workflow_jobs(&release) {
        if body.contains("secrets.APPLE_") || body.contains("secrets.TAURI_SIGNING_") {
            assert!(
                body.lines().any(|line| line == "    environment: signing"),
                "{job} must get signing credentials only from the protected environment"
            );
            let guard = body
                .find(environment_guard)
                .expect("recheck signing protection");
            let first_secret = body
                .find("secrets.APPLE_")
                .into_iter()
                .chain(body.find("secrets.TAURI_SIGNING_"))
                .min()
                .unwrap();
            assert!(
                guard < first_secret,
                "{job} must recheck before reading secrets"
            );
        }
    }
    let check_name = "Require signing, notarization and updater secrets";
    let check = workflow_step(&secrets_steps, check_name);
    let names = |pattern: &str, source: &str| -> HashSet<String> {
        regex::Regex::new(pattern)
            .unwrap()
            .captures(source)
            .unwrap_or_else(|| panic!("release.yml matches {pattern}"))[1]
            .split_whitespace()
            .map(str::to_string)
            .collect()
    };
    let updater = names(r"required=\(([A-Z_ ]+)\)", check);
    let apple = names(r"required\+=\(([A-Z_ ]+)\)", check);
    assert!(apple.iter().all(|name| name.starts_with("APPLE_")));
    let secret_env = |step: &str, prefix: &str| -> HashSet<String> {
        step_env(step)
            .into_iter()
            .filter(|line| line.contains(&format!("secrets.{prefix}")))
            .map(|line| line.trim().split(':').next().unwrap().to_string())
            .collect()
    };
    assert_eq!(
        secret_env(check, "TAURI_SIGNING_"),
        updater,
        "`{check_name}` must check every updater secret it reads"
    );
    assert_eq!(secret_env(check, "APPLE_"), apple);

    let build_steps = workflow_steps(&workflow_job(&release, "tauri-release"));
    let builds: Vec<&(String, String)> = build_steps
        .iter()
        .filter(|(_, body)| body.contains("uses: tauri-apps/tauri-action@"))
        .collect();
    for (name, body) in &builds {
        assert_eq!(
            secret_env(body, "TAURI_SIGNING_"),
            updater,
            "release-secrets must require every updater secret `{name}` uses"
        );
    }
    assert_eq!(builds.len(), 1, "only the Apple-signed build is permitted");
    assert_eq!(secret_env(&builds[0].1, "APPLE_"), apple);
    let resources = "Sign native resource binaries";
    let resources_step = workflow_step(&build_steps, resources);
    assert!(secret_env(resources_step, "APPLE_").is_subset(&apple));
    // Its keychain holds the Developer ID key, unlocked, so it must go when
    // the step ends, pass or fail, before any later step runs.
    let cleanup = resources_step
        .lines()
        .position(|line| {
            line.trim_start().starts_with("trap '")
                && line.contains(r#"security delete-keychain "$KEYCHAIN_PATH""#)
                && line.trim_end().ends_with("' EXIT")
        })
        .expect("`Sign native resource binaries` must delete its keychain on EXIT");
    let import = resources_step
        .lines()
        .position(|line| line.contains("security import "))
        .unwrap();
    assert!(
        cleanup < import,
        "the keychain cleanup must be armed before the key is imported"
    );
    for (job, body) in workflow_jobs(&release) {
        for (name, step) in workflow_steps(&body) {
            let reader = name == check_name
                || name == resources
                || builds.iter().any(|(build, _)| *build == name);
            assert!(
                reader || !step.contains("secrets.APPLE_"),
                "{job} `{name}` must not read the Apple secrets"
            );
            assert!(
                !(step.contains("GITHUB_ENV") && step.contains("secrets.")),
                "{job} `{name}` writes a secret into $GITHUB_ENV, which every later step reads"
            );
        }
    }

    // The updater accepts only signatures made by the key whose public half
    // the app ships, so the build checks each one against that key.
    let verify = workflow_step(&build_steps, "Verify updater signatures");
    assert!(
        verify.contains(
            "node .github/scripts/verify-updater-signatures.mjs apps/desktop/src-tauri/tauri.conf.json"
        ),
        "`Verify updater signatures` must verify each .sig with the shipped public key"
    );
    let ci_tests = workflow_steps(&workflow_job(&workflow("ci.yml"), "test"));
    let run_tests = "run: node --test .github/scripts/verify-updater-signatures.test.mjs";
    assert!(
        ci_tests.iter().any(|(_, body)| body.trim() == run_tests),
        "ci.yml must run the updater signature checks' tests"
    );
    let config: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).unwrap();
    assert!(config["plugins"]["updater"]["pubkey"].is_string());

    let doc = read("../../../docs/release/signing-setup.md");
    for name in updater.iter().chain(&apple) {
        assert!(
            doc.contains(&format!("| `{name}` |")),
            "docs/release/signing-setup.md must document {name}"
        );
    }
}

/// tauri-action uploads each leg's files and latest.json into the draft
/// before that leg's checks run. So every build stays a draft named
/// UNVERIFIED, and only `publish-release`, which needs the Mac build green and
/// runs only for a tag push, publishes it. Every job that uploads or
/// publishes first refuses a published or foreign release: "Re-run failed
/// jobs" does not re-run release-secrets.
///
/// tauri-action also keeps a macOS entry latest.json already holds while
/// it replaces the archive the entry names, so a rebuild into the draft
/// would ship a signature for the previous archive. The macOS leg drops
/// those entries before it builds, and `publish-release` verifies every
/// entry against the file at its url. It publishes only after a required
/// reviewer approved: without one GitHub would not hold it for the
/// clean-machine tests.
#[test]
fn release_publishes_only_a_verified_mac_draft() {
    let release = workflow("release.yml");
    let guard = "Refuse a stale release for this tag";
    let guard_run = "run: bash .github/scripts/release-draft-guard.sh";
    let position = |steps: &[(String, String)], needle: &str| -> usize {
        steps
            .iter()
            .position(|(_, body)| body.contains(needle))
            .unwrap_or_else(|| panic!("a step contains {needle}"))
    };

    let secrets = workflow_steps(&workflow_job(&release, "release-secrets"));
    assert!(workflow_step(&secrets, guard).contains(guard_run));

    let build_job = workflow_job(&release, "tauri-release");
    assert!(build_job
        .lines()
        .any(|line| line == "    runs-on: macos-latest"));
    let build = workflow_steps(&build_job);
    assert!(workflow_step(&build, guard).contains(guard_run));
    assert!(
        position(&build, guard_run) < position(&build, "uses: tauri-apps/tauri-action@"),
        "tauri-release must refuse a stale release before it uploads"
    );
    let signed = workflow_step(&build, "Build Tauri release (Apple signed)");
    assert!(signed.contains("releaseDraft: true"));
    assert!(signed.contains("(UNVERIFIED)"));
    let strip = r#"select(.key | startswith("darwin-") | not)"#;
    let strip_step = &build[position(&build, strip)].1;
    assert!(
        strip_step.contains("--clobber \"$dir/latest.json\""),
        "the macOS leg must upload latest.json without its darwin entries"
    );
    assert!(
        position(&build, guard_run) < position(&build, strip)
            && position(&build, strip) < position(&build, "uses: tauri-apps/tauri-action@"),
        "the macOS leg must drop its old updater entries after the guard and before it uploads"
    );

    let publish_job = workflow_job(&release, "publish-release");
    let has_line = |wanted: &str| publish_job.lines().any(|line| line == wanted);
    assert!(has_line("    needs: tauri-release"));
    assert!(release.contains("on:\n  push:\n    tags:\n      - 'v*'\n"));
    assert!(!release.contains("workflow_dispatch"));
    assert!(!release.contains("UNSIGNED_TEST_BUILD"));
    assert!(release.contains("RELEASE_TAG: ${{ github.ref_name }}"));
    assert_eq!(release.matches("    environment: release\n").count(), 1);
    assert!(has_line("    environment: release"));
    let publish = workflow_steps(&publish_job);
    let undraft = "--draft=false";
    let reviewer = "run: bash .github/scripts/release-environment-guard.sh release";
    assert!(workflow_step(&publish, "Recheck release environment protection").contains(reviewer));

    let policy_job = workflow_job(&release, "release-policy");
    let policy_steps = workflow_steps(&policy_job);
    let policy = workflow_step(&policy_steps, "Verify release environment protection");
    assert!(policy.contains("bash .github/scripts/release-environment-guard.sh signing"));
    assert!(policy.contains("bash .github/scripts/release-environment-guard.sh release"));
    assert!(!policy.contains("if ["));
    assert!(!policy_job.contains("    environment:"));
    assert!(!policy_job.contains("secrets.APPLE_"));
    assert!(!policy_job.contains("secrets.TAURI_SIGNING_"));
    assert!(policy_job.contains("actions: read"));
    for run_tests in [
        "run: node --test .github/scripts/release-environment-guard.test.mjs",
        "run: node --test .github/scripts/verify-release-assets.test.mjs",
    ] {
        for (name, job) in [("ci.yml", "test"), ("release.yml", "preflight-web")] {
            assert!(
                workflow_steps(&workflow_job(&workflow(name), job))
                    .iter()
                    .any(|(_, body)| body.trim() == run_tests),
                "{name} must run {run_tests}"
            );
        }
    }
    let manifest = "node .github/scripts/verify-updater-signatures.mjs --manifest";
    let scope = "node .github/scripts/verify-mac-preview.mjs";
    let inspect_assets = "node .github/scripts/verify-release-assets.mjs inspect";
    let bind_assets = "node .github/scripts/verify-release-assets.mjs bind";
    let check_draft = "node .github/scripts/verify-release-assets.mjs check-draft";
    let match_assets = "node .github/scripts/verify-release-assets.mjs match";
    let download_all = r#"--pattern latest.json --pattern '*.dmg' --pattern '*.app.tar.gz' --pattern '*.app.tar.gz.sig'"#;

    assert!(position(&build, "uses: tauri-apps/tauri-action@") < position(&build, inspect_assets));
    assert!(position(&build, inspect_assets) < position(&build, "codesign --verify --strict"));
    assert!(
        position(&build, inspect_assets)
            < position(
                &build,
                "node .github/scripts/verify-updater-signatures.mjs apps/desktop"
            )
    );
    assert!(position(&build, "scripts/unix-package-smoke.sh") < position(&build, bind_assets));
    for step in [
        "Verify macOS signing and notarization",
        "Smoke packaged macOS release",
    ] {
        let check = workflow_step(&build, step);
        assert!(check.contains("steps.local_assets.outputs.dmg_name"));
        assert!(check.contains("$BUNDLE_DIR/dmg/$DMG_NAME"));
    }
    let binding = workflow_step(&build, "Bind checked release assets to the draft");
    assert!(binding.contains("steps.local_assets.outputs.receipt"));
    assert!(binding.contains(r#""${RELEASE_TAG#v}""#));
    let draft = "node .github/scripts/verify-release-assets.mjs draft";
    assert!(binding.find(draft).unwrap() < binding.find(download_all).unwrap());
    assert!(binding.find(download_all).unwrap() < binding.find(scope).unwrap());
    assert!(binding.find(scope).unwrap() < binding.find(manifest).unwrap());
    assert!(binding.find(manifest).unwrap() < binding.find(bind_assets).unwrap());
    assert!(build_job.contains("asset_digests: ${{ steps.verified_assets.outputs.digests }}"));
    assert!(binding.contains("digests=%s"));
    assert!(binding.contains("$GITHUB_OUTPUT"));

    let final_check = workflow_step(
        &publish,
        "Verify Mac-only draft, every update signature and checked asset",
    );
    assert!(final_check.contains("ASSET_DIGESTS: ${{ needs.tauri-release.outputs.asset_digests }}"));
    assert!(final_check.find(check_draft).unwrap() < final_check.find(download_all).unwrap());
    assert!(final_check.find(download_all).unwrap() < final_check.find(scope).unwrap());
    assert!(final_check.find(scope).unwrap() < final_check.find(manifest).unwrap());
    assert!(final_check.find(manifest).unwrap() < final_check.find(match_assets).unwrap());
    for needle in [
        guard_run,
        reviewer,
        scope,
        manifest,
        check_draft,
        match_assets,
    ] {
        assert!(
            position(&publish, needle) < position(&publish, undraft),
            "publish-release must run `{needle}` before it publishes"
        );
    }
    assert!(position(&publish, scope) <= position(&publish, manifest));
    assert_eq!(
        release.matches(undraft).count(),
        1,
        "publish-release must be the only step that publishes"
    );
    // The updater endpoint follows GitHub's latest release, which is never a
    // pre-release: published as one, a beta would reach no installed app.
    let config: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).unwrap();
    assert_eq!(
        config["plugins"]["updater"]["endpoints"],
        serde_json::json!(["https://github.com/GlassWork-Enterprises/glasswork/releases/latest/download/latest.json"])
    );
    assert!(
        workflow_step(&publish, "Publish the verified draft")
            .contains("--prerelease=false --latest --draft=false"),
        "publish-release must make the release the one the updater endpoint serves"
    );

    let doc = read("../../../docs/release/signing-setup.md");
    assert!(doc.contains("`publish-release`") && doc.contains("(UNVERIFIED)"));
}

/// Preflight runs third-party code (pnpm install scripts, cargo build
/// scripts, Playwright) and needs only a read token. Write goes only to the
/// jobs that see drafts (GitHub lists them only to push access), upload or
/// publish, and those keep the token out of `.git/config`.
#[test]
fn release_token_writes_only_where_a_release_is_made() {
    let release = workflow("release.yml");
    let (header, _) = release.split_once("\njobs:\n").unwrap();
    assert!(header.contains("\npermissions:\n  contents: read\n"));
    let jobs = workflow_jobs(&release);
    let writers: Vec<&str> = jobs
        .iter()
        .filter(|(_, body)| body.contains("contents: write"))
        .map(|(id, _)| id.as_str())
        .collect();
    assert_eq!(
        writers,
        ["release-secrets", "tauri-release", "publish-release"]
    );
    for (id, body) in jobs.iter().filter(|(id, _)| writers.contains(&id.as_str())) {
        assert!(
            body.contains("\n    permissions:\n      contents: write\n"),
            "{id}"
        );
        for (name, step) in workflow_steps(body) {
            assert!(
                !step.contains("uses: actions/checkout@")
                    || step.contains("persist-credentials: false"),
                "{id} `{name}` must not persist its write token"
            );
        }
    }
}

/// Two runs that build the same tag queue; a cancel mid-upload would leave a
/// partial draft.
#[test]
fn release_runs_queue_instead_of_cancelling() {
    let release = workflow("release.yml");
    let concurrency = release
        .split_once("\nconcurrency:\n")
        .expect("release.yml sets concurrency")
        .1
        .split("\n\n")
        .next()
        .unwrap();
    assert!(concurrency.contains("cancel-in-progress: false"));
    assert!(concurrency.contains("group: ${{ github.workflow }}-${{ github.ref_name }}"));
}

/// GitHub's "Update branch" button makes merge commits without a sign-off.
/// The check skips merges, as the DCO GitHub App does, and CONTRIBUTING.md
/// says so.
#[test]
fn dco_check_skips_merge_commits_as_contributing_says() {
    assert!(workflow("dco.yml").contains("git rev-list --no-merges "));
    let doc = read("../../../CONTRIBUTING.md");
    let section = doc
        .split_once("### DCO Sign-Off\n")
        .expect("CONTRIBUTING.md has a DCO section")
        .1
        .split("\n### ")
        .next()
        .unwrap();
    assert!(
        section.contains("merge commit"),
        "the DCO section must say merges are skipped"
    );
}

/// Voice input records through cpal. A notarized build runs under the
/// hardened runtime (Tauri's default), which denies the microphone unless
/// the app is signed with the audio-input entitlement; the Info.plist usage
/// string alone works only in unsigned builds.
#[test]
fn signed_macos_builds_keep_microphone_access() {
    if !read("Cargo.toml").contains("\ncpal = ") {
        return;
    }
    assert!(read("Info.plist").contains("<key>NSMicrophoneUsageDescription</key>"));
    let config: serde_json::Value = serde_json::from_str(&read("tauri.conf.json")).unwrap();
    let path = config["bundle"]["macOS"]["entitlements"]
        .as_str()
        .expect("tauri.conf.json sets bundle.macOS.entitlements");
    let audio_input =
        regex::Regex::new(r"<key>com\.apple\.security\.device\.audio-input</key>\s*<true/>")
            .unwrap();
    assert!(
        audio_input.is_match(&read(path)),
        "{path} must grant com.apple.security.device.audio-input"
    );
}

#[test]
fn image_preview_extensions_match_workbench_routing() {
    let frontend = read("../src/lib/workbench.ts");
    let backend = read("src/image_preview.rs");
    let values = |source: &str, name: &str| -> HashSet<String> {
        let declaration = source
            .split(name)
            .nth(1)
            .expect("image extension contract exists")
            .split(';')
            .next()
            .unwrap();
        regex::Regex::new(r#"[\"']([a-z]+)[\"']"#)
            .unwrap()
            .captures_iter(declaration)
            .map(|capture| capture[1].to_string())
            .collect()
    };
    let expected = values(&backend, "const IMAGE_EXTENSIONS");
    assert!(!expected.is_empty());
    assert_eq!(
        values(&frontend, "const WORKBENCH_IMAGE_EXTENSIONS"),
        expected
    );
}

/// The packaged smokes keep the app off the developer's OS credential vault
/// by setting the override the host reads, for every launch. Unlike
/// `GLASSWORK_SMOKE_IPC`, whose drift fails the marker wait, a drifted name
/// here fails silently: the smoke still passes while the app reads the real
/// login Keychain or Windows Credential Manager.
#[test]
fn package_smokes_set_the_credential_override_the_host_reads() {
    let keychain = read("src/storage/keychain.rs");
    let name = regex::Regex::new(r#"const SMOKE_STATE_DIR_ENV: &str = "([A-Z0-9_]+)";"#)
        .unwrap()
        .captures(&keychain)
        .expect("storage/keychain.rs declares SMOKE_STATE_DIR_ENV")[1]
        .to_string();

    let unix = read("../../../scripts/unix-package-smoke.sh");
    let export = format!("export {name}=");
    assert!(
        unix.lines()
            .any(|line| line.trim_start().starts_with(&export)),
        "scripts/unix-package-smoke.sh must `{export}...`; the host reads {name}"
    );

    // PowerShell children inherit `$env:`. Set once, as a top-level statement
    // before the first launch, and cleared only in `finally`, so handoff and
    // crash recovery keep it too. Every other line naming it fails here, so a
    // later `= $null` or a `Set-Item` cannot slip in. Not locked: that the
    // value is absolute (keychain.rs rejects a relative one at launch).
    let windows = read("../../../scripts/windows-package-smoke.ps1");
    let first_launch = windows
        .find("Start-GlassWorkAndWaitForWindow -Binary")
        .expect("the Windows smoke launches the app");
    let finally_at = windows
        .find("} finally {")
        .expect("the Windows smoke cleans up in finally");
    // PowerShell names are case-insensitive.
    let named = regex::Regex::new(&format!(r"(?i)\b{name}\b")).unwrap();
    let set = regex::Regex::new(&format!(r"(?i)^\$env:{name}\s*=")).unwrap();
    let cleared = regex::Regex::new(&format!(r"(?i)^\s*Remove-Item\s+Env:{name}\b")).unwrap();
    let mut sets = Vec::new();
    let mut at = 0;
    for line in windows.split_inclusive('\n') {
        if named.is_match(line) && !line.trim_start().starts_with('#') {
            if set.is_match(line) {
                sets.push(at);
            } else {
                assert!(
                    cleared.is_match(line) && at > finally_at,
                    "scripts/windows-package-smoke.ps1 names {name} outside its one top-level assignment and its `Remove-Item Env:` in `finally`: {line}"
                );
            }
        }
        at += line.len();
    }
    assert!(
        sets.len() == 1 && sets[0] < first_launch,
        "scripts/windows-package-smoke.ps1 must set `$env:{name} = ...` exactly once, unindented, before the first launch; the host reads {name}"
    );
}

/// The live Code eval's model runs a shell as the job's user, which can read
/// the test process's `/proc/<pid>/environ` and a persisted checkout token.
/// So `.github/workflows/code-eval.yml` checks out without persisting
/// credentials, names no secret at job level, and gives the eval step the
/// key file `code_eval_tests.rs` reads (`API_KEY_FILE_ENV`), never a secret
/// in its environment. A regression here leaks the key with no failing run.
#[test]
fn the_live_eval_workflow_keeps_credentials_from_the_models_shell() {
    let eval = read("src/agent/code_eval_tests.rs");
    let constant = |name: &str| -> String {
        regex::Regex::new(&format!(r#"const {name}: &str = "([A-Z0-9_]+)";"#))
            .unwrap()
            .captures(&eval)
            .unwrap_or_else(|| panic!("code_eval_tests.rs declares {name}"))[1]
            .to_string()
    };
    let key_env = constant("API_KEY_ENV");
    let key_file_env = constant("API_KEY_FILE_ENV");

    let workflow = read("../../../.github/workflows/code-eval.yml");
    let (job_header, steps) = workflow
        .split_once("\n    steps:\n")
        .expect("code-eval.yml's job lists its steps");
    assert!(
        !job_header.contains("secrets."),
        "code-eval.yml must not name a secret above its steps: a job-level env reaches the eval step"
    );
    let steps: Vec<&str> = steps.split("\n      - ").collect();
    let step = |needle: &str| -> &str {
        steps
            .iter()
            .find(|step| step.contains(needle))
            .unwrap_or_else(|| panic!("code-eval.yml has a step with {needle}"))
    };
    assert!(
        step("actions/checkout").contains("persist-credentials: false"),
        "code-eval.yml's checkout must set `persist-credentials: false`"
    );
    let eval_step = step("agent::code_eval_tests::live_code_eval");
    assert!(
        eval_step.contains(&format!("{key_file_env}:")),
        "code-eval.yml's eval step must pass the key as {key_file_env}"
    );
    assert!(
        !eval_step.contains("secrets."),
        "code-eval.yml's eval step must not name a secret: {eval_step}"
    );
    assert!(
        !workflow.contains(&format!("{key_env}: ${{{{")),
        "code-eval.yml must not set {key_env} from an expression"
    );
}

/// ZIP SECURITY LOCK — no old version or version-wide advisory waiver may
/// re-enter after the parent migrations. The policy ban has no parent bypass.
#[test]
fn all_zip_releases_are_patched_without_parent_or_advisory_exceptions() {
    let audit = read(".cargo/audit.toml");
    for id in [
        "RUSTSEC-2026-0367",
        "RUSTSEC-2026-0368",
        "RUSTSEC-2026-0369",
        "RUSTSEC-2026-0429",
    ] {
        assert!(
            !audit.contains(&format!("\"{id}\"")),
            "{id} must not be ignored"
        );
    }
    let deny = read("deny.toml");
    let ban = deny
        .lines()
        .find(|line| line.trim().starts_with("{ crate = \"zip:<9\","))
        .expect("old ZIP versions must be banned");
    assert!(
        !ban.contains("wrappers"),
        "the ZIP ban must have no parent exception"
    );
    let lock = read("Cargo.lock");
    let mut count = 0;
    for package in lock
        .split("[[package]]")
        .filter(|entry| entry.lines().any(|line| line == "name = \"zip\""))
    {
        let version = package
            .lines()
            .find_map(|line| line.strip_prefix("version = \""))
            .expect("ZIP version")
            .trim_end_matches('"');
        let major: u32 = version
            .split('.')
            .next()
            .unwrap()
            .parse()
            .expect("numeric major");
        assert!(major >= 9, "unpatched ZIP {version}");
        count += 1;
    }
    assert!(
        count > 0,
        "the ZIP lock must inspect the resolved dependency"
    );
}

/// FENCED IGNORE LOCK — `.cargo/audit.toml` retains reviewed quick-xml
/// advisories, and an ignore covers every version of
/// the crate, ours included. What keeps that honest is a `deny.toml` ban
/// that admits an old copy only under the parents it names as wrappers, and
/// the CI audit job that runs it. So every wrapper must be a parent the
/// review above those ignores names, and the audit job must run the bans;
/// drop either and the ignores hide the next old copy.
#[test]
fn old_dependency_ignores_are_fenced_by_bans_on_unreviewed_parents() {
    let audit = read(".cargo/audit.toml");
    let deny = read("deny.toml");
    let lines: Vec<&str> = audit.lines().collect();
    let quoted = regex::Regex::new(r#""([A-Za-z0-9_-]+)""#).unwrap();
    // A crate's own name, not part of a file name such as `Info.plist`.
    let names = |text: &str, name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let before = text[..at].chars().next_back();
            let after = text[at + name.len()..].chars().next();
            !before.is_some_and(|c| c.is_ascii_alphanumeric() || "_.-".contains(c))
                && !after.is_some_and(|c| c.is_ascii_alphanumeric() || "_-".contains(c))
        })
    };
    let mut fenced = 0;
    for (ban, ids) in [
        (
            "zip:<9",
            &[
                "RUSTSEC-2026-0367",
                "RUSTSEC-2026-0368",
                "RUSTSEC-2026-0369",
            ][..],
        ),
        (
            "quick-xml:<0.41",
            &["RUSTSEC-2026-0194", "RUSTSEC-2026-0195"][..],
        ),
    ] {
        let Some(first) = lines
            .iter()
            .position(|line| ids.iter().any(|id| line.contains(&format!("\"{id}\""))))
        else {
            continue;
        };
        fenced += 1;
        // The review is the comment block right above the first ignore.
        let review = lines[..first]
            .iter()
            .rev()
            .take_while(|line| line.trim_start().starts_with('#'))
            .copied()
            .collect::<Vec<_>>()
            .join("\n");
        let wrappers = deny
            .split_once(&format!(r#"{{ crate = "{ban}", wrappers = ["#))
            .unwrap_or_else(|| panic!("deny.toml must ban {ban} outside reviewed parents"))
            .1
            .split_once(']')
            .unwrap()
            .0;
        let parents: Vec<String> = quoted
            .captures_iter(wrappers)
            .map(|capture| capture[1].to_string())
            .collect();
        assert!(
            !parents.is_empty(),
            "deny.toml's {ban} ban names its wrappers"
        );
        for parent in &parents {
            assert!(
                names(&review, parent),
                "deny.toml admits {ban} under {parent}, which the review above {} does not name",
                ids[0]
            );
        }
    }
    if fenced == 0 {
        return;
    }

    let ci = read("../../../.github/workflows/ci.yml");
    let job = ci
        .split_once("\n  rust-audit:\n")
        .expect("ci.yml has the rust-audit job")
        .1;
    let job = regex::Regex::new(r"(?m)^  [a-z0-9_-]+:\s*$")
        .unwrap()
        .split(job)
        .next()
        .unwrap();
    assert!(
        job.contains("command: check bans")
            && job.contains("manifest-path: apps/desktop/src-tauri/Cargo.toml"),
        "ci.yml's rust-audit job must run deny.toml's bans on the desktop crate"
    );
}

/// Every non-test TypeScript source under the frontend, as (path, text).
fn frontend_files() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
                continue;
            }
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default();
            if !(name.ends_with(".ts") || name.ends_with(".tsx")) || name.contains(".test.") {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                out.push((path.to_string_lossy().into_owned(), text));
            }
        }
    }
    let mut out = Vec::new();
    walk(&crate_root().join("../src"), &mut out);
    out
}

/// The same sources as one text, so a lock asks "does ANY frontend code
/// reference this" rather than guessing which file it should live in.
fn frontend_sources() -> String {
    let out: String = frontend_files()
        .into_iter()
        .map(|(_, text)| text + "\n")
        .collect();
    assert!(
        out.len() > 100_000,
        "frontend source scan collected only {} bytes; the tree moved",
        out.len()
    );
    out
}

/// Every command name inside `generate_handler![]`.
fn registered_commands() -> Vec<String> {
    let lib = read("src/lib.rs");
    handler_list::handler_entries(&lib)
        .expect("the handler macro must parse")
        .into_iter()
        .map(|entry| entry.function)
        .collect()
}

/// The real-core e2e bridges name every command of their substrate, run or
/// refused: one they miss would fall back to the default mock and answer a
/// real file with constants.
#[test]
fn real_core_bridges_name_every_command_of_their_substrate() {
    let commands = registered_commands();
    for substrate in ["docx", "slides", "pdf"] {
        let bridge = read(&format!("../e2e/support/{substrate}-core-bridge.ts"));
        let (_, handlers) = bridge
            .split_once(&format!("export const {substrate}CoreHandlers = {{\n"))
            .unwrap_or_else(|| panic!("{substrate}-core-bridge.ts exports its handlers"));
        let handlers = handlers.split("\n};").next().unwrap();
        let prefix = format!("glass_{substrate}_");
        let missing: Vec<&String> = commands
            .iter()
            .filter(|command| command.starts_with(&prefix))
            .filter(|command| !handlers.contains(&format!("\n  {command}: (")))
            .filter(|command| !handlers.starts_with(&format!("  {command}: (")))
            .collect();
        assert!(
            missing.is_empty(),
            "{substrate}-core-bridge.ts neither runs nor refuses {missing:?}"
        );
    }
}

/// COMMAND LOCK — every registered command must be reachable from the
/// frontend.
///
/// A command registered in Rust with no caller is dead IPC: it costs a
/// handler and a permission surface while nothing can invoke it. Naming the
/// command in an `invoke` is not a caller: the lock once passed on wrappers
/// nothing used (stage, discard, commit-and-push, a PTY close). The
/// declaration that holds the `invoke` must itself be named a second time
/// somewhere in the frontend.
#[test]
fn every_registered_command_is_callable_from_the_frontend() {
    let commands = registered_commands();
    assert!(
        commands.len() > 150,
        "parsed only {} commands; the handler block shape changed",
        commands.len()
    );

    let files = frontend_files();
    // An `api` member (two-space indent) that is a function, or a module-level
    // function or const. A member must open a parameter list: a field of a
    // multi-line parameter type (`  threadId: string;`) is not a declaration,
    // and reading it as one once passed three wrappers nothing called.
    let declaration = regex::Regex::new(
        r"(?m)^(?:  (?:async )?(\w+)(?:(?:: | = )(?:async )?)?(?:\(|<)|(?:export )?(?:async )?function (\w+)|(?:export )?const (\w+))",
    )
    .unwrap();
    let uses = |name: &str| -> usize {
        let word = regex::Regex::new(&format!(r"\b{}\b", regex::escape(name))).unwrap();
        files
            .iter()
            .map(|(_, text)| word.find_iter(text).count())
            .sum()
    };

    let mut orphans: Vec<String> = Vec::new();
    for command in &commands {
        let literal = format!("'{command}'");
        let mut wrappers: Vec<String> = Vec::new();
        for (path, text) in &files {
            for (at, _) in text.match_indices(&literal) {
                let wrapper = declaration
                    .captures_iter(&text[..at])
                    .last()
                    .and_then(|capture| capture.iter().skip(1).flatten().next())
                    .unwrap_or_else(|| {
                        panic!("{path} names `{command}` outside any declaration this lock reads")
                    });
                wrappers.push(wrapper.as_str().to_string());
            }
        }
        // One use is the declaration itself.
        if !wrappers.iter().any(|wrapper| uses(wrapper) > 1) {
            orphans.push(format!("{command} (wrappers: {wrappers:?})"));
        }
    }

    assert!(
        orphans.is_empty(),
        "these commands are registered but nothing in the frontend calls them, so they are \
         dead IPC — delete them or wire them up: {orphans:#?}"
    );
}

/// The text between the bracket at `open` and its match.
fn bracketed(text: &str, open: usize) -> &str {
    let bytes = text.as_bytes();
    let (opener, closer) = match bytes[open] {
        b'(' => (b'(', b')'),
        b'{' => (b'{', b'}'),
        other => panic!("not a bracket: {}", other as char),
    };
    let mut depth = 0;
    for (offset, byte) in bytes[open..].iter().enumerate() {
        if *byte == opener {
            depth += 1;
        } else if *byte == closer {
            depth -= 1;
            if depth == 0 {
                return &text[open + 1..open + offset];
            }
        }
    }
    panic!("unclosed bracket");
}

/// `text` split at the commas outside every bracket.
fn top_level_entries(text: &str) -> Vec<String> {
    let mut entries = vec![String::new()];
    let mut depth = 0;
    for character in text.chars() {
        match character {
            '<' | '(' | '[' | '{' => depth += 1,
            '>' | ')' | ']' | '}' => depth -= 1,
            _ => {}
        }
        if character == ',' && depth == 0 {
            entries.push(String::new());
        } else {
            entries.last_mut().unwrap().push(character);
        }
    }
    entries
        .into_iter()
        .map(|entry| entry.trim().to_string())
        .filter(|entry| !entry.is_empty())
        .collect()
}

/// ARGUMENT LOCK — Tauri matches an `invoke` argument to a command parameter
/// by name, camelCased. A renamed Rust parameter compiles, and the e2e mock
/// destructures whatever the frontend sends, so nothing else fails: the call
/// just errors in the built app. For every registered command, every call
/// site must send an object literal whose keys are the command's parameters
/// (an `Option` may be left out). Injected parameters (state, app handle,
/// window) are not arguments; a `Channel` is one, sent under its own name.
#[test]
fn every_invoke_names_the_parameters_its_command_takes() {
    let rust: String = rust_sources()
        .into_iter()
        .map(|(_, text)| text + "\n")
        .collect();
    let files = frontend_files();
    let injected = regex::Regex::new(r"State<|AppHandle|Window").unwrap();
    let mut problems: Vec<String> = Vec::new();
    let mut calls = 0;

    for command in registered_commands() {
        let signature = regex::Regex::new(&format!(
            r"#\[tauri::command\]\s*(?:#\[[^\]]*\]\s*)*pub (?:async )?fn {command}\s*\("
        ))
        .unwrap();
        let found = signature
            .find(&rust)
            .unwrap_or_else(|| panic!("no #[tauri::command] fn `{command}` in src/"));
        let mut required: BTreeSet<String> = BTreeSet::new();
        let mut optional: BTreeSet<String> = BTreeSet::new();
        for parameter in top_level_entries(bracketed(&rust, found.end() - 1)) {
            let (name, kind) = parameter
                .split_once(':')
                .unwrap_or_else(|| panic!("`{command}` parameter `{parameter}` has no type"));
            if injected.is_match(kind) {
                continue;
            }
            let name = camel_case(
                name.trim()
                    .trim_start_matches("mut ")
                    .trim_start_matches('_'),
            );
            if kind.trim().starts_with("Option<") {
                optional.insert(name);
            } else {
                required.insert(name);
            }
        }

        let literal = format!("'{command}'");
        for (path, text) in &files {
            for (at, _) in text.match_indices(&literal) {
                calls += 1;
                let rest = text[at + literal.len()..].trim_start();
                let sent: BTreeSet<String> = if rest.starts_with(')') {
                    BTreeSet::new()
                } else if let Some(arguments) = rest.strip_prefix(',').map(str::trim_start) {
                    if !arguments.starts_with('{') {
                        problems.push(format!(
                            "{path}: `{command}` is called with something other than an object literal"
                        ));
                        continue;
                    }
                    let entries = top_level_entries(bracketed(arguments, 0));
                    if entries.iter().any(|entry| entry.starts_with("...")) {
                        problems.push(format!(
                            "{path}: `{command}` spreads its arguments, so no lock can read them"
                        ));
                        continue;
                    }
                    entries
                        .iter()
                        .map(|entry| {
                            entry
                                .split(|c: char| !(c.is_alphanumeric() || c == '_'))
                                .next()
                                .unwrap()
                                .to_string()
                        })
                        .collect()
                } else {
                    problems.push(format!("{path}: `{command}` is named outside an invoke"));
                    continue;
                };
                let unknown: Vec<&String> = sent
                    .iter()
                    .filter(|key| !required.contains(*key) && !optional.contains(*key))
                    .collect();
                let missing: Vec<&String> = required.difference(&sent).collect();
                if !unknown.is_empty() || !missing.is_empty() {
                    problems.push(format!(
                        "{path}: `{command}` sends {sent:?}; the command takes {required:?} \
                         and optionally {optional:?}"
                    ));
                }
            }
        }
    }

    assert!(calls > 150, "read only {calls} invoke calls");
    assert!(
        problems.is_empty(),
        "invoke arguments have drifted from the Rust parameters:\n  {}",
        problems.join("\n  ")
    );
}

/// The substrate command modules: every command named for a substrate
/// (`glass_docx_*`, `glass_pdf_*`, `glass_slides_*`, `spreadsheet_*`,
/// `artifact_mode_*`) lives in one of them.
const SUBSTRATE_COMMAND_FILES: [&str; 6] = [
    "glass_docx.rs",
    "glass_docx_pdf.rs",
    "glass_pdf.rs",
    "glass_slides.rs",
    "artifact_modes.rs",
    "spreadsheet_clipboard.rs",
];

/// LATENCY LOCKS, the span: every substrate command carries the timing span
/// `RUST_LOG=latency=debug` prints, on the target
/// `crash_report::LATENCY_TARGET` names, at debug level, recording no
/// argument (one can be a path or a document's text). A command added
/// without the line would be missing from every latency trace.
#[test]
fn every_substrate_command_carries_the_latency_span() {
    let target = regex::Regex::new(r#"pub const LATENCY_TARGET: &str = "([a-z_]+)";"#)
        .unwrap()
        .captures(&read("src/crash_report.rs"))
        .expect("crash_report.rs names the latency target")[1]
        .to_string();
    let span = format!(r#"#[tracing::instrument(target = "{target}", level = "debug", skip_all)]"#);
    let mut commands = 0;
    for file in SUBSTRATE_COMMAND_FILES {
        let source = read(&format!("src/commands/{file}"));
        let lines: Vec<&str> = source.lines().collect();
        for (index, line) in lines.iter().enumerate() {
            if line.trim() != "#[tauri::command]" {
                continue;
            }
            commands += 1;
            assert_eq!(
                lines[index + 1].trim(),
                span,
                "src/commands/{file}:{}: a substrate command without the latency span",
                index + 2
            );
        }
    }
    assert!(
        commands >= 64,
        "only {commands} substrate commands found: the pattern no longer matches"
    );
    // No substrate command lives outside the listed files.
    let substrate = regex::Regex::new(
        r"(?m)^pub (?:async )?fn ((?:glass_docx|glass_pdf|glass_slides|spreadsheet|artifact_mode)_\w+)\(",
    )
    .unwrap();
    for entry in fs::read_dir(crate_root().join("src/commands")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        if !path.is_file() || SUBSTRATE_COMMAND_FILES.contains(&name.as_str()) {
            continue;
        }
        let source = fs::read_to_string(&path).unwrap();
        for (index, line) in source.lines().enumerate() {
            if line.trim() != "#[tauri::command]" {
                continue;
            }
            let rest: String = source
                .lines()
                .skip(index + 1)
                .take(3)
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(command) = substrate.captures(&rest) {
                panic!(
                    "src/commands/{name} holds the substrate command {}; list the file in SUBSTRATE_COMMAND_FILES",
                    &command[1]
                );
            }
        }
    }
}

/// Every Rust file under `src/`, as (crate-relative name, text).
fn rust_sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, out);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let name = path
                    .strip_prefix(crate_root())
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((name, fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(&crate_root().join("src"), &mut out);
    assert!(out.len() > 100, "found only {} Rust sources", out.len());
    out
}

/// The `agent:name` literals in `text`, delimited by `quote`.
fn agent_event_names(text: &str, quote: char) -> HashSet<String> {
    let name = regex::Regex::new(&format!("{quote}(agent:[a-z_]+){quote}")).unwrap();
    name.captures_iter(text)
        .map(|found| found[1].to_string())
        .collect()
}

/// Every `agent:*` event name production Rust names, in any file: the
/// approval card's event is emitted by `tauri_approval.rs` and the task
/// list's by the todo tool, not by `event_sink.rs`. Test code is not read.
fn emitted_agent_events() -> HashSet<String> {
    rust_sources()
        .iter()
        .flat_map(|(file, source)| {
            agent_event_names(&production_source::production_source(source, file), '"')
        })
        .collect()
}

/// The result-only path includes rejected calls that have no execution-end
/// event. The live UI must keep its typed outcome, with old payloads accepted.
#[test]
fn tool_result_outcome_is_carried_by_the_live_frontend() {
    let backend = read("src/agent/event_sink.rs");
    let payload = backend
        .split("Self::ToolResult {\n")
        .nth(1)
        .expect("tool result payload")
        .split("Self::QueuedMessage")
        .next()
        .unwrap();
    assert!(payload.contains("\"isError\": is_error"));
    assert!(payload.contains("\"executed\": executed"));

    let frontend = read("../src/stores/agent/events.ts");
    let event_offset = frontend.find("'agent:tool_result'").unwrap();
    let listener_start = frontend[..event_offset].rfind("tauriListen<{").unwrap();
    let listener = frontend[listener_start..]
        .split("unlistens.push(")
        .next()
        .unwrap();
    assert!(listener.contains("isError?: boolean"));
    assert!(listener.contains("isError: payload.isError"));
    assert!(listener.contains("executed?: boolean"));
    assert!(listener.contains("executed: payload.executed"));
}

/// EVENT LOCK — the agent event vocabulary is declared twice, as Rust string
/// literals and as TypeScript listeners, with nothing checking them against
/// each other. Unlike the command half, which `handler_registration.rs`
/// covers, this side had drifted in both directions.
#[test]
fn every_emitted_agent_event_has_a_frontend_listener() {
    let emitted = emitted_agent_events();
    assert!(
        emitted.len() > 5,
        "parsed only {} agent events; event_sink.rs shape changed",
        emitted.len()
    );

    let listeners = frontend_sources();

    // Events that reach the user through the durable conversation ledger's
    // run-activity projection rather than a live listener. Being on this
    // list is a DECISION, not an oversight: add an entry only with the
    // reason the live channel is redundant. `agent:approval_resolved` left
    // it when its listener started clearing a card the backend resolved
    // alone (timeout, Stop); mutation-checked: renaming that listener turns
    // this test red.
    const LEDGER_ONLY: &[(&str, &str)] = &[
        (
            "agent:approval_requested",
            "the approval card is driven by agent:approval_needed; this one is the ledger's \
             record of the same juncture",
        ),
        (
            "agent:anchors_resolved",
            "anchors arrive with the turn's citations through the transcript projection",
        ),
        (
            "agent:file_changed",
            "recorded as a file_write row in the run activity projection; its one live \
             listener was a diff counter no component ever mounted",
        ),
        (
            "agent:grounding_warning",
            "surfaced as a warning row in the run activity projection (event_sink gives the \
             ledger row status \"warning\")",
        ),
    ];

    let ledger_only: HashSet<&str> = LEDGER_ONLY.iter().map(|(name, _)| *name).collect();

    let unheard: Vec<&String> = emitted
        .iter()
        .filter(|name| !listeners.contains(name.as_str()))
        .filter(|name| !ledger_only.contains(name.as_str()))
        .collect();

    assert!(
        unheard.is_empty(),
        "these agent events are emitted but nothing on the frontend listens for them and they \
         are not declared ledger-only, so the work they report is invisible: {unheard:#?}"
    );

    // The exception list must not outlive its reason either.
    let stale: Vec<&str> = LEDGER_ONLY
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !emitted.contains(*name))
        .collect();
    assert!(
        stale.is_empty(),
        "these events are declared ledger-only but nothing emits them any more: {stale:#?}"
    );

    // The other direction: a listener for a name Rust never emits is dead
    // code that reads as a feature, and a renamed emitter leaves one behind.
    let mut unsent: Vec<String> = agent_event_names(&listeners, '\'')
        .into_iter()
        .filter(|name| !emitted.contains(name))
        .collect();
    unsent.sort();
    assert!(
        unsent.is_empty(),
        "the frontend listens for these agent events but no Rust code emits them: {unsent:#?}"
    );
}

/// EXTENSION LOCK — "which extension is which artifact kind" is written on
/// both sides of the IPC boundary. `.xlsb` already drifted: importable in
/// Rust, invisible to every frontend handoff.
#[test]
fn spreadsheet_extensions_agree_across_the_boundary() {
    let facades = read("src/agent/facades.rs");
    let start = facades
        .find("pub(crate) fn is_spreadsheet_extension")
        .expect("is_spreadsheet_extension must exist");
    let body = &facades[start..(start + 500).min(facades.len())];
    let rust: HashSet<String> = body
        .lines()
        .find(|line| line.contains("Some(\""))
        .map(|line| {
            // `Some("xlsx" | "xlsm" | "xls" | ...)` — take every quoted token.
            line.split('"')
                .skip(1)
                .step_by(2)
                .map(str::to_string)
                .filter(|value| !value.is_empty())
                .collect()
        })
        .unwrap_or_default();
    assert!(
        rust.len() > 3,
        "parsed only {rust:?} from is_spreadsheet_extension; its shape changed"
    );

    // Parse the ONE declaration that decides what the Workbench will open,
    // rather than scanning the whole frontend tree for the literal. The tree
    // scan this replaced could not fail: `.xlsb` was absent from FILE_FILTERS
    // for months while the lock stayed green, because the string 'xlsb'
    // appears in lib/workroomModelSources.ts — a different Set, for a
    // different purpose. A lock that any unrelated file can satisfy is not a
    // lock.
    let workbench = read("../src/lib/workbench.ts");
    let filters = ts_string_array(&workbench, "spreadsheet")
        .expect("lib/workbench.ts must declare FILE_FILTERS.spreadsheet");
    assert!(
        filters.len() > 3,
        "parsed only {filters:?} from FILE_FILTERS.spreadsheet; its shape changed"
    );
    let reachable: HashSet<String> = filters.into_iter().collect();

    // Subset, not equality: the Workbench legitimately opens csv/tsv, which
    // are not spreadsheet PACKAGES. The invariant that matters is the one the
    // comment above names — nothing Rust can import may be unreachable.
    let mut missing: Vec<&String> = rust
        .iter()
        .filter(|extension| !reachable.contains(*extension))
        .collect();
    missing.sort();

    assert!(
        missing.is_empty(),
        "Rust imports these spreadsheet extensions but FILE_FILTERS in lib/workbench.ts does \
         not list them, so a file the agent can open cannot be handed to the Workbench: \
         {missing:#?}"
    );
}

/// IMPORT GATE LOCK — Workbench's Add Sources picker and mode routing offer
/// `FILE_FILTERS` in lib/workbench.ts; `validate_import_type` decides what
/// Rust actually imports. Each mode's list must equal its import arm, so the
/// picker neither hides a file Workbench opens nor offers one it refuses.
#[test]
fn workbench_file_filters_match_the_import_gate() {
    let import = read("src/artifact_import.rs");
    let gate = &import[import
        .find("pub(crate) fn validate_import_type")
        .expect("validate_import_type must exist")..];
    let gate = &gate[..gate.find("\n}\n").expect("end of validate_import_type")];
    let workbench = read("../src/lib/workbench.ts");
    for mode in ["spreadsheet", "word", "slides"] {
        let arm = &gate[gate
            .find(&format!("\"{mode}\" =>"))
            .unwrap_or_else(|| panic!("validate_import_type has no {mode} arm"))..];
        let arm = &arm[..arm.find("\n        \"").unwrap_or(arm.len())];
        let needle = "extension.as_str(),";
        let list_start = arm
            .find(needle)
            .unwrap_or_else(|| panic!("the {mode} arm matches on {needle}"))
            + needle.len();
        let list = &arm[list_start..list_start + arm[list_start..].find(')').unwrap()];
        let rust: HashSet<String> = list
            .split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect();
        let filters: HashSet<String> = ts_string_array(&workbench, mode)
            .unwrap_or_else(|| panic!("lib/workbench.ts must declare FILE_FILTERS.{mode}"))
            .into_iter()
            .collect();
        assert!(
            !rust.is_empty(),
            "parsed nothing from the {mode} arm: {arm}"
        );
        assert_eq!(
            filters, rust,
            "FILE_FILTERS.{mode} in lib/workbench.ts must equal validate_import_type's {mode} arm"
        );
        // Images ride the word arm through their own locked list.
        let declaration = workbench
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{mode}: [")))
            .unwrap();
        assert_eq!(
            arm.contains("is_image_extension"),
            declaration.contains("...WORKBENCH_IMAGE_EXTENSIONS"),
            "FILE_FILTERS.{mode} and the {mode} import arm disagree about images"
        );
    }
}

/// Office file chips must both be recognizable in prose and reach an allowed
/// host opener, rather than a UTF-8 preview or a reveal-only fallback.
#[test]
fn office_file_open_routes_agree_across_the_boundary() {
    let frontend = read("../src/lib/fileOpen.ts");
    let extensions: Vec<_> = frontend
        .split_once("const OS_OPEN_EXTENSIONS = new Set([")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0
        .split('\'')
        .skip(1)
        .step_by(2)
        .collect();
    assert!(
        extensions.len() >= 6,
        "OS-open extension declaration changed"
    );

    let host = read("src/artifact_export.rs");
    let allowed = host
        .split_once("const OPENABLE_EXPORT_EXTENSIONS")
        .unwrap()
        .1
        .split_once('=')
        .unwrap()
        .1
        .split_once(';')
        .unwrap()
        .0;
    let markdown = read("../src/components/common/markdownText.tsx");
    let recognized: HashSet<_> = markdown
        .split_once("const FILE_PATH_EXTENSION_PATTERN =")
        .unwrap()
        .1
        .split_once('(')
        .unwrap()
        .1
        .split_once(')')
        .unwrap()
        .0
        .split('|')
        .collect();
    for extension in extensions {
        assert!(
            allowed.contains(&format!("\"{extension}\"")),
            "Frontend opens .{extension} through the OS but the host rejects it"
        );
        assert!(
            recognized.contains(extension),
            "Relative .{extension} paths cannot become transcript file chips"
        );
    }
}

/// Field names of one Rust struct, read from its source so the lock follows
/// the struct rather than a copy of it.
fn struct_fields(source: &str, struct_name: &str) -> Vec<String> {
    let start = source
        .find(&format!("pub struct {struct_name} {{"))
        .unwrap_or_else(|| panic!("{struct_name} must exist"));
    let body = &source[start..];
    let end = body.find("\n}").expect("struct must close");
    body[..end]
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let field = line.strip_prefix("pub ")?;
            if field.starts_with("struct ") {
                return None;
            }
            Some(field.split(':').next()?.trim().to_string())
        })
        .collect()
}

/// Field names of `export interface <name> ... { ... }` in a TypeScript
/// source, optional markers stripped.
fn ts_interface_fields(source: &str, name: &str) -> Vec<String> {
    let start = source
        .find(&format!("export interface {name} "))
        .unwrap_or_else(|| panic!("no `export interface {name}` in the TypeScript source"));
    let body = &source[start..];
    let end = body.find("\n}").expect("interface must close");
    body[..end]
        .lines()
        .skip(1)
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with("/*") || line.starts_with('*') || line.starts_with("//") {
                return None;
            }
            let (field, _) = line.split_once(':')?;
            Some(field.trim().trim_end_matches('?').to_string())
        })
        .collect()
}

#[test]
fn project_thread_listing_fields_match_the_picker_bridge() {
    let ts = read("../src/lib/services/conversationService.ts");
    for (source, name) in [
        (
            "src/commands/conversation.rs",
            "ConversationListThreadsForProjectsRequest",
        ),
        ("src/conversation/store.rs", "ProjectThreadListing"),
    ] {
        let rust: BTreeSet<_> = struct_fields(&read(source), name)
            .iter()
            .map(|field| camel_case(field))
            .collect();
        let frontend: BTreeSet<_> = ts_interface_fields(&ts, name).into_iter().collect();
        assert!(!rust.is_empty());
        assert_eq!(rust, frontend, "{name} fields differ");
    }
}

/// CONVERSION LOCK — ribbon conversions share explicit request/receipt
/// fields with the host; both PDF modes must have the same wire spelling.
#[test]
fn document_conversion_fields_and_modes_agree_across_the_boundary() {
    let ts = read("../src/lib/ipc/documentConversion.ts");
    let pdf_command = read("src/commands/document_conversion.rs");
    let pdf = read("src/document_conversion.rs");
    let docx = read("src/glass_docx_pdf.rs");
    for (source, rust_name, ts_name) in [
        (&pdf_command, "PdfToDocxRequest", "PdfToDocxRequest"),
        (&pdf, "PdfToDocxResult", "DocumentConversionResult"),
        (&docx, "DocxPdfRequest", "DocxToPdfRequest"),
        (&docx, "DocxPdfExport", "DocumentConversionResult"),
    ] {
        let actual: HashSet<_> = serde_wire_fields(source, rust_name).into_iter().collect();
        let expected: HashSet<_> = ts_interface_fields(&ts, ts_name).into_iter().collect();
        assert_eq!(actual, expected, "{rust_name} / {ts_name}");
    }
    let variants = pdf
        .split_once("pub enum PdfToDocxMode {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    let modes: HashSet<_> = variants
        .lines()
        .map(str::trim)
        .filter_map(|line| match line {
            "EditableText," => Some("editable_text"),
            "PageImages," => Some("page_images"),
            "" => None,
            other => panic!("teach the conversion lock this mode: {other}"),
        })
        .collect();
    let ts_modes: HashSet<_> = ts
        .split_once("export type PdfDocxMode = ")
        .unwrap()
        .1
        .split_once(';')
        .unwrap()
        .0
        .split('|')
        .map(|mode| mode.trim().trim_matches('\''))
        .collect();
    assert_eq!(modes, ts_modes);
    assert!(pdf.contains("#[serde(rename_all = \"snake_case\")]\npub enum PdfToDocxMode"));
    let page_fields: HashSet<_> = struct_fields(&docx, "DocxPdfPage").into_iter().collect();
    let wire_pages = ts
        .split_once("pages: {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    let ts_page_fields: HashSet<_> = wire_pages
        .split(';')
        .filter_map(|field| {
            field
                .split_once(':')
                .map(|(name, _)| name.trim().to_string())
        })
        .collect();
    assert_eq!(page_fields, ts_page_fields);
}

#[test]
fn xls_conversion_identity_crosses_the_import_boundary() {
    let backend = read("src/artifact_import.rs");
    let frontend = read("../src/lib/ipc/artifacts.ts");
    let rust: HashSet<_> = struct_fields(&backend, "ArtifactModeImportResponse")
        .iter()
        .map(|field| camel_case(field))
        .collect();
    let ts: HashSet<_> = ts_interface_fields(&frontend, "ArtifactModeImportResponse")
        .into_iter()
        .collect();
    assert_eq!(rust, ts, "ArtifactModeImportResponse fields differ");
    assert!(rust.contains("convertedFrom"));
    let session = read("../src/lib/workbench.ts");
    assert!(
        ts_interface_fields(&session, "ArtifactImportModel").contains(&"convertedFrom".to_string())
    );
}

fn camel_case(snake: &str) -> String {
    let mut out = String::new();
    let mut upper_next = false;
    for character in snake.chars() {
        if character == '_' {
            upper_next = true;
        } else if upper_next {
            out.extend(character.to_uppercase());
            upper_next = false;
        } else {
            out.push(character);
        }
    }
    out
}

/// `PascalCase` as serde's `snake_case` rule spells it.
fn snake_case(pascal: &str) -> String {
    let mut out = String::new();
    for (index, ch) in pascal.chars().enumerate() {
        if ch.is_ascii_uppercase() && index > 0 {
            out.push('_');
        }
        out.push(ch.to_ascii_lowercase());
    }
    out
}

/// The core crate's source file `file`, under packages/glasspdf.
fn glasspdf_core(file: &str) -> String {
    read(&format!(
        "../../../packages/glasspdf/crates/glasspdf-core/src/{file}"
    ))
}

/// Field names of the struct variant `variant` of `pub enum <name>`, on one
/// line or several (rustfmt folds short variants). Field types must not
/// contain a comma.
fn enum_variant_fields(source: &str, name: &str, variant: &str) -> Vec<String> {
    let start = source
        .find(&format!("pub enum {name} {{"))
        .unwrap_or_else(|| panic!("{name} must exist"));
    let body = &source[start..];
    let body = &body[..body.find("\n}").expect("enum must close")];
    let variant_start = body
        .find(&format!("    {variant} {{"))
        .unwrap_or_else(|| panic!("{name}::{variant} must be a struct variant"));
    let fields = &body[variant_start + variant.len() + 6..];
    let fields = &fields[..fields.find('}').expect("variant must close")];
    fields
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with("//") && !line.starts_with("#["))
        .flat_map(|line| line.split(','))
        .filter_map(|field| Some(field.split_once(':')?.0.trim().to_string()))
        .filter(|field| !field.is_empty())
        .collect()
}

/// WIRE LOCK — the GlassPDF wire is snake_case end to end (pdf-10). Every
/// host command's request and response, and every core type the reader
/// receives or sends, has a TypeScript `Wire*` interface whose fields are
/// the Rust struct's serde names verbatim and in order: no camelCase rule
/// on the Rust side and no camel mapping here. The explicit mappers in
/// `glassPdfService.ts` and `@glasswork/glasspdf/wire` translate for the UI.
///
/// The reader also names an open document by `pdf_id`, never by path, on
/// every per-page call: `pdf_handles` stat-checks the id per call, and a
/// request that carried a path again would bypass that and reopen through
/// PDFium per call.
#[test]
fn pdf_wire_fields_agree_across_the_boundary() {
    let commands = read("src/commands/glass_pdf.rs");
    let host = read("src/glass_pdf/mod.rs");
    let ipc = read("../src/lib/ipc/glassPdf.ts");
    let wire = read("../../../packages/glasspdf/src/wire.ts");
    let lib = glasspdf_core("lib.rs");
    let transaction = glasspdf_core("transaction.rs");
    let pairs = [
        (
            "commands",
            "GlassPdfOpenRequest",
            "ipc",
            "WireGlassPdfOpenRequest",
        ),
        (
            "commands",
            "GlassPdfRenderPageRequest",
            "ipc",
            "WireGlassPdfRenderPageRequest",
        ),
        (
            "commands",
            "GlassPdfPageContentRequest",
            "ipc",
            "WireGlassPdfPageContentRequest",
        ),
        (
            "commands",
            "GlassPdfSearchRequest",
            "ipc",
            "WireGlassPdfSearchRequest",
        ),
        (
            "commands",
            "GlassPdfFileStatusRequest",
            "ipc",
            "WireGlassPdfFileStatusRequest",
        ),
        (
            "commands",
            "GlassPdfResolveAnchorRequest",
            "ipc",
            "WireGlassPdfResolveAnchorRequest",
        ),
        (
            "commands",
            "GlassPdfCloseRequest",
            "ipc",
            "WireGlassPdfCloseRequest",
        ),
        (
            "commands",
            "GlassPdfOpenExternalRequest",
            "ipc",
            "WireGlassPdfOpenExternalRequest",
        ),
        (
            "commands",
            "GlassPdfOpenExternalResponse",
            "ipc",
            "WireGlassPdfOpenExternalResponse",
        ),
        (
            "commands",
            "GlassPdfApplyEditsRequest",
            "ipc",
            "WireGlassPdfApplyEditsRequest",
        ),
        (
            "commands",
            "GlassPdfApplyEditsResponse",
            "ipc",
            "WireGlassPdfApplyEditsResponse",
        ),
        (
            "commands",
            "GlassPdfFormFieldsRequest",
            "ipc",
            "WireGlassPdfFormFieldsRequest",
        ),
        (
            "commands",
            "GlassPdfAnnotationsRequest",
            "ipc",
            "WireGlassPdfAnnotationsRequest",
        ),
        (
            "commands",
            "GlassPdfHistoryRequest",
            "ipc",
            "WireGlassPdfHistoryRequest",
        ),
        (
            "commands",
            "GlassPdfHistoryResponse",
            "ipc",
            "WireGlassPdfHistoryResponse",
        ),
        ("commands", "PdfEditHistory", "ipc", "WirePdfEditHistory"),
        ("host", "PdfFileRevision", "ipc", "WirePdfFileRevision"),
        ("host", "PdfDescriptor", "ipc", "WirePdfDescriptor"),
        (
            "host",
            "PdfHostCapabilities",
            "ipc",
            "WirePdfHostCapabilities",
        ),
        ("host", "PdfFileStatus", "ipc", "WirePdfFileStatus"),
        ("document.rs", "PdfRevision", "wire", "WirePdfRevision"),
        ("lib.rs", "PdfCapabilities", "wire", "WirePdfCapabilities"),
        (
            "lib.rs",
            "PdfAccessPermissions",
            "wire",
            "WirePdfAccessPermissions",
        ),
        ("lib.rs", "PdfLimits", "wire", "WirePdfLimits"),
        (
            "lib.rs",
            "PdfPageDescriptor",
            "wire",
            "WirePdfPageDescriptor",
        ),
        ("lib.rs", "PdfTextSpan", "wire", "WirePdfTextSpan"),
        ("lib.rs", "PdfLink", "wire", "WirePdfLink"),
        ("lib.rs", "PdfPageContent", "wire", "WirePdfPageContent"),
        ("lib.rs", "PdfSearchHit", "wire", "WirePdfSearchHit"),
        (
            "lib.rs",
            "PdfResolvedAnchor",
            "wire",
            "WirePdfResolvedAnchor",
        ),
        (
            "write/annotations.rs",
            "AnnotationInfo",
            "wire",
            "WirePdfAnnotationInfo",
        ),
        (
            "write/forms.rs",
            "FormFieldInfo",
            "wire",
            "WireFormFieldInfo",
        ),
        (
            "transaction.rs",
            "PdfTransaction",
            "wire",
            "WirePdfTransaction",
        ),
        (
            "transaction.rs",
            "PdfVerificationSummary",
            "wire",
            "WirePdfVerificationSummary",
        ),
        (
            "transaction.rs",
            "PdfEditReceipt",
            "wire",
            "WirePdfEditReceipt",
        ),
        (
            "preservation.rs",
            "PdfPreservationReport",
            "wire",
            "WirePdfPreservationReport",
        ),
        // The open response flattens the descriptor: its own fields here,
        // the descriptor's through `extends WirePdfDescriptor` below.
        (
            "commands",
            "GlassPdfOpenResponse",
            "ipc",
            "WireGlassPdfOpenResponse",
        ),
    ];
    for (rust_source, name, ts_source, ts_name) in pairs {
        let rust = match rust_source {
            "commands" => commands.clone(),
            "host" => host.clone(),
            "lib.rs" => lib.clone(),
            "transaction.rs" => transaction.clone(),
            file => glasspdf_core(file),
        };
        let ts = if ts_source == "ipc" { &ipc } else { &wire };
        let mut expected = serde_wire_fields(&rust, name);
        if name == "GlassPdfOpenResponse" {
            assert!(
                rust.contains("    #[serde(flatten)]\n    pub descriptor: PdfDescriptor,"),
                "GlassPdfOpenResponse must flatten its PdfDescriptor"
            );
            assert!(
                ts.contains(
                    "export interface WireGlassPdfOpenResponse extends WirePdfDescriptor {"
                ),
                "WireGlassPdfOpenResponse must extend WirePdfDescriptor"
            );
            expected.retain(|field| field != "descriptor");
        }
        assert!(!expected.is_empty(), "{name} has no fields");
        assert_eq!(
            ts_interface_fields(ts, ts_name),
            expected,
            "{ts_name} differs from the Rust {name} on the wire"
        );
    }
    // The anchor a citation resolves through is an enum variant.
    let mut anchor = ts_interface_fields(&wire, "WirePdfAnchor");
    assert_eq!(anchor.remove(0), "kind");
    assert_eq!(anchor, enum_variant_fields(&lib, "PdfAnchor", "Pdf"));
    assert!(
        wire.contains("{ kind: 'internal_page'; page_number: number }")
            && enum_variant_fields(&lib, "PdfLinkTarget", "InternalPage") == ["page_number"],
        "WirePdfLinkTarget's internal page must be the Rust variant's page_number"
    );

    for name in [
        "GlassPdfRenderPageRequest",
        "GlassPdfPageContentRequest",
        "GlassPdfSearchRequest",
        "GlassPdfResolveAnchorRequest",
        "GlassPdfCloseRequest",
        "GlassPdfApplyEditsRequest",
        "GlassPdfFormFieldsRequest",
        "GlassPdfAnnotationsRequest",
        "GlassPdfHistoryRequest",
    ] {
        let fields = struct_fields(&commands, name);
        assert!(
            fields.iter().any(|field| field == "pdf_id") && !fields.iter().any(|f| f == "path"),
            "{name} must carry pdf_id and no path: {fields:?}"
        );
    }
    assert!(struct_fields(&commands, "GlassPdfOpenResponse")
        .iter()
        .any(|field| field == "pdf_id"));
    // The status and external-open requests are stateless by design and
    // stay path-based.
    for name in ["GlassPdfFileStatusRequest", "GlassPdfOpenExternalRequest"] {
        assert!(struct_fields(&commands, name)
            .iter()
            .any(|field| field == "path"));
    }
}

/// Top-level property names of every `{ ... }` in a TypeScript snippet, one
/// set per brace pair, shorthand properties (`text,`) included. Names inside
/// strings, `//` comments and nested brackets never count for the enclosing
/// object, so a sibling object, a type annotation or a comment cannot stand
/// in for a property the object itself lacks.
fn ts_object_key_sets(source: &str) -> Vec<HashSet<String>> {
    fn finish_entry(keys: &mut HashSet<String>, entry: &mut String) {
        let text = entry.trim();
        let name_len = text
            .find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .unwrap_or(text.len());
        let rest = text[name_len..].trim_start();
        if name_len > 0 && (rest.is_empty() || rest.starts_with(':')) {
            keys.insert(text[..name_len].to_string());
        }
        entry.clear();
    }
    // One frame per open bracket: the opener, then (for `{` only) the keys
    // finished so far and the text of the entry being read at that depth.
    let mut stack: Vec<(char, HashSet<String>, String)> = Vec::new();
    let mut sets = Vec::new();
    let mut chars = source.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' | '"' | '`' => {
                while let Some(inner) = chars.next() {
                    if inner == '\\' {
                        chars.next();
                    } else if inner == c {
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                for inner in chars.by_ref() {
                    if inner == '\n' {
                        break;
                    }
                }
            }
            '{' | '[' | '(' => stack.push((c, HashSet::new(), String::new())),
            '}' | ']' | ')' => {
                if let Some(('{', mut keys, mut entry)) = stack.pop() {
                    finish_entry(&mut keys, &mut entry);
                    sets.push(keys);
                }
            }
            ',' => {
                if let Some(('{', keys, entry)) = stack.last_mut() {
                    finish_entry(keys, entry);
                }
            }
            _ => {
                if let Some(('{', _, entry)) = stack.last_mut() {
                    entry.push(c);
                }
            }
        }
    }
    sets
}

/// PDF CAPABILITY LOCK — the reader decides what to offer (edit mode,
/// search, the render widths it asks for) from the open response's
/// capabilities, permissions and limits. A field the Rust side adds that the
/// reader never maps reads as `undefined`, which is falsy, so the UI hides a
/// capability and every test stays green; a field the e2e mock omits leaves
/// the reader specs running against an answer the host never gives. Each
/// field must be read by name in `glassPdfService.ts` or
/// `@glasswork/glasspdf/wire` AND sent by the mock's `glass_pdf_open`. (The
/// apply request's fields are locked verbatim by
/// `pdf_wire_fields_agree_across_the_boundary`, and the public types by the
/// package's own `tests/types.test.mjs`.)
#[test]
fn pdf_capability_fields_reach_the_reader_and_the_mock() {
    let service = read("../src/lib/services/glassPdfService.ts");
    let wire = read("../../../packages/glasspdf/src/wire.ts");
    let open = mock_handler(&read("../e2e/support/tauri-mock.ts"), "glass_pdf_open");
    let lib = glasspdf_core("lib.rs");
    let host = read("src/glass_pdf/mod.rs");
    let commands = read("src/commands/glass_pdf.rs");
    for (source, struct_name) in [
        (&lib, "PdfCapabilities"),
        (&lib, "PdfAccessPermissions"),
        (&lib, "PdfLimits"),
        (&host, "PdfHostCapabilities"),
        (&commands, "PdfEditHistory"),
    ] {
        let fields = serde_wire_fields(source, struct_name);
        assert!(!fields.is_empty(), "parsed no fields from {struct_name}");
        for field in &fields {
            assert!(
                reads_property(&service, field) || reads_property(&wire, field),
                "{struct_name}.{field} is never read by glassPdfService.ts or \
                 @glasswork/glasspdf/wire, so the reader sees it as undefined"
            );
            assert!(
                sends_field(&open, field),
                "the e2e mock's glass_pdf_open never sends {struct_name}.{field}:\n{open}"
            );
        }
    }
}

/// PDF HANDLE ERROR LOCK — every way a reader command can refuse
/// (`pdf_handles::PdfHandleError`, serialized as `{kind}`) is a member of
/// the reader's `PdfHandleErrorKind`, and back: a kind the reader does not
/// know reads as `failed`, so a new password kind would lose its prompt and
/// every test would stay green. Each unit variant's message is the one
/// `HANDLE_ERROR_MESSAGES` shows, verbatim: the host sends no message for
/// those kinds, so the reader's copy is the only one the user sees (the
/// password prompt's reason among them).
#[test]
fn pdf_handle_error_kinds_agree_across_the_boundary() {
    let rust = read("src/pdf_handles.rs");
    let ipc = read("../src/lib/ipc/glassPdf.ts");
    let service = read("../src/lib/services/glassPdfService.ts");

    let body = rust
        .split_once("pub(crate) enum PdfHandleError {")
        .expect("PdfHandleError must exist")
        .1;
    let body = &body[..body.find("\n}").expect("PdfHandleError must close")];
    let mut variants = Vec::new();
    let mut message = None;
    for line in body.lines().map(str::trim) {
        if let Some(text) = line
            .strip_prefix("#[error(\"")
            .and_then(|rest| rest.strip_suffix("\")]"))
        {
            message = Some(text.to_string());
        } else if line.starts_with(|ch: char| ch.is_ascii_uppercase()) {
            let name = line
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .next()
                .unwrap();
            let unit = line.ends_with(',');
            variants.push((snake_case(name), unit, message.take()));
        }
    }
    assert!(variants.len() >= 7, "parsed too few variants: {variants:?}");

    let union = ipc
        .split_once("export type PdfHandleErrorKind =")
        .expect("PdfHandleErrorKind must exist")
        .1;
    let union = &union[..union.find(';').expect("PdfHandleErrorKind must end")];
    let kinds = union
        .split('|')
        .map(|member| member.trim().trim_matches('\'').to_string())
        .filter(|member| !member.is_empty())
        .collect::<Vec<_>>();
    let rust_kinds = variants
        .iter()
        .map(|(kind, _, _)| kind.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        kinds, rust_kinds,
        "PdfHandleErrorKind differs from PdfHandleError"
    );

    let table = service
        .split_once("const HANDLE_ERROR_MESSAGES: Record<PdfHandleErrorKind, string> = {")
        .expect("HANDLE_ERROR_MESSAGES must exist")
        .1;
    let table = &table[..table
        .find("\n};")
        .expect("HANDLE_ERROR_MESSAGES must close")];
    for (kind, unit, message) in &variants {
        if !unit {
            continue;
        }
        let message = message
            .as_ref()
            .unwrap_or_else(|| panic!("{kind} has no one-line #[error] message"));
        let entry = table
            .split_once(&format!("{kind}:"))
            .unwrap_or_else(|| panic!("HANDLE_ERROR_MESSAGES has no {kind}"))
            .1;
        let quoted = entry.trim_start();
        let text = quoted
            .strip_prefix('\'')
            .and_then(|rest| rest.split_once('\''))
            .map(|(text, _)| text)
            .unwrap_or_else(|| panic!("{kind}'s message is not one quoted string"));
        assert_eq!(
            text, message,
            "the reader's {kind} message differs from the host's"
        );
    }
}

/// PDF FAILURE NAME LOCK — `inspect`'s `openFailure.kind` names a GlassPDF
/// failure through `pdf_error_kind_name` (agent/pdf_tools.rs), a hand copy
/// of the wire names the canonical tool server gives the same kinds
/// (glasspdf-agent's `PdfToolErrorCode`, snake_case, mapped one to one by
/// its `From<PdfErrorKind>`). The desktop crate does not depend on
/// glasspdf-agent, so this reads both sources: every core kind must carry
/// the same name on each side, so an agent reads the same kind before and
/// after the pdf-33 cutover.
#[test]
fn inspect_names_pdf_failures_as_the_tool_server_does() {
    let desktop = read("src/agent/pdf_tools.rs");
    let agent = read("../../../packages/glasspdf/crates/glasspdf-agent/src/lib.rs");

    let body = desktop
        .split_once("fn pdf_error_kind_name(")
        .expect("pdf_error_kind_name must exist")
        .1;
    let body = &body[..body.find("\n}").expect("pdf_error_kind_name must close")];
    let inspect = body
        .lines()
        .filter_map(|line| {
            let (kind, name) = line.trim().split_once(" => \"")?;
            Some((kind.to_string(), name.strip_suffix("\",")?.to_string()))
        })
        .collect::<std::collections::BTreeMap<_, _>>();

    assert!(
        agent.contains("#[serde(rename_all = \"snake_case\")]\npub enum PdfToolErrorCode {"),
        "PdfToolErrorCode's wire names must stay snake_case"
    );
    let body = agent
        .split_once("impl From<PdfErrorKind> for PdfToolErrorCode {")
        .expect("PdfToolErrorCode must map every PdfErrorKind")
        .1;
    let body = &body[..body.find("\n}").expect("the From impl must close")];
    let server = body
        .lines()
        .filter_map(|line| {
            let (kind, code) = line.trim().split_once(" => Self::")?;
            let kind = kind.strip_prefix("PdfErrorKind::")?;
            Some((kind.to_string(), snake_case(code.strip_suffix(',')?)))
        })
        .collect::<std::collections::BTreeMap<_, _>>();

    let core = rust_enum_variants(&glasspdf_core("error.rs"), "PdfErrorKind");
    assert_eq!(
        inspect.len(),
        core.len(),
        "pdf_error_kind_name parsed {inspect:?}, the core has {core:?}"
    );
    assert_eq!(
        inspect, server,
        "inspect's failure names differ from the tool server's"
    );
}

/// PDF EDIT MOCK LOCK — `e2e/pdf-reader-editing.spec.ts` drives the reader's
/// note, highlight, comment, overlay, form fill, failed verification and
/// stale paths against the mock's `glass_pdf_apply_edits`,
/// `glass_pdf_form_fields` and `glass_pdf_annotations` answers.
/// Each answer must send every field the Rust response carries, spelled the
/// way that struct's own serde rule puts it on the wire, or the spec passes
/// against an answer the host never gives — and a wire rename on the Rust
/// side alone would leave the spec green.
///
/// The check is textual over the whole handler. The apply request's type is
/// `MockPdfApplyRequest` at module scope because an inline cast's keys
/// (`transaction:`, `base_revision:`) would count as sent. It still cannot
/// tell the return branches apart: the verified branch's `revision` counts
/// as sent through the failed branch's `revision: null`, and the reverse.
#[test]
fn e2e_pdf_edit_mock_carries_every_response_field() {
    let mock = read("../e2e/support/tauri-mock.ts");
    let apply = mock_handler(&mock, "glass_pdf_apply_edits");
    let form_fields = mock_handler(&mock, "glass_pdf_form_fields");
    let annotations = mock_handler(&mock, "glass_pdf_annotations");
    for (handler, source, struct_name) in [
        (
            &apply,
            "src/commands/glass_pdf.rs",
            "GlassPdfApplyEditsResponse",
        ),
        (
            &apply,
            "../../../packages/glasspdf/crates/glasspdf-core/src/transaction.rs",
            "PdfEditReceipt",
        ),
        (
            &apply,
            "../../../packages/glasspdf/crates/glasspdf-core/src/transaction.rs",
            "PdfVerificationSummary",
        ),
        (
            &apply,
            "../../../packages/glasspdf/crates/glasspdf-core/src/preservation.rs",
            "PdfPreservationReport",
        ),
        (&apply, "src/glass_pdf/mod.rs", "PdfFileRevision"),
        (
            &form_fields,
            "../../../packages/glasspdf/crates/glasspdf-core/src/write/forms.rs",
            "FormFieldInfo",
        ),
        (
            &annotations,
            "../../../packages/glasspdf/crates/glasspdf-core/src/write/annotations.rs",
            "AnnotationInfo",
        ),
    ] {
        let fields = serde_wire_fields(&read(source), struct_name);
        assert!(
            fields.len() >= 3,
            "parsed only {fields:?} from {struct_name}; its shape changed"
        );
        for field in &fields {
            assert!(
                sends_field(handler, field),
                "the e2e mock never sends {struct_name}.{field}:\n{handler}"
            );
        }
    }
    // Undo and redo answer with the working version and its revision.
    let commands = read("src/commands/glass_pdf.rs");
    let revision = serde_wire_fields(&read("src/glass_pdf/mod.rs"), "PdfFileRevision");
    for command in ["glass_pdf_undo_edit", "glass_pdf_redo_edit"] {
        let handler = mock_handler(&mock, command);
        let response = serde_wire_fields(&commands, "GlassPdfHistoryResponse");
        assert_eq!(response, ["output_path", "revision"]);
        for field in response.iter().chain(&revision) {
            assert!(
                sends_field(&handler, field),
                "the e2e mock's {command} never sends {field}:\n{handler}"
            );
        }
    }
}

/// PDF HISTORY LIMIT LOCK — why the reader's Undo is disabled comes from
/// `PdfEditHistory.limit`; a limit the host adds that the reader's
/// `PdfHistoryLimit` lacks would reach `HISTORY_LIMIT_COPY` as a key it has
/// no words for.
#[test]
fn pdf_history_limits_agree_across_the_boundary() {
    let commands = read("src/commands/glass_pdf.rs");
    let ipc = read("../src/lib/ipc/glassPdf.ts");
    assert!(
        commands.contains("#[serde(rename_all = \"snake_case\")]\npub enum PdfHistoryLimit {"),
        "PdfHistoryLimit must serialize snake_case"
    );
    let body = commands
        .split_once("pub enum PdfHistoryLimit {")
        .expect("PdfHistoryLimit must exist")
        .1;
    let body = &body[..body.find("\n}").expect("PdfHistoryLimit must close")];
    let rust: Vec<String> = body
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with(|ch: char| ch.is_ascii_uppercase()))
        .map(|line| snake_case(line.trim_end_matches(',')))
        .collect();
    let union = ipc
        .split_once("export type PdfHistoryLimit =")
        .expect("PdfHistoryLimit must exist in glassPdf.ts")
        .1;
    let union = &union[..union.find(';').expect("PdfHistoryLimit must end")];
    let ts: Vec<String> = union
        .split('|')
        .map(|member| member.trim().trim_matches('\'').to_string())
        .filter(|member| !member.is_empty())
        .collect();
    assert_eq!(rust.len(), 3, "parsed {rust:?}");
    assert_eq!(ts, rust, "PdfHistoryLimit differs across the boundary");
}

/// A struct's field names as serde writes them: camelCase under the struct's
/// `#[serde(rename_all = "camelCase")]`, the Rust names under `snake_case` or
/// no rule. Any other rule, or a field rule but `default` and `alias` (which
/// only widen what deserializes), needs this helper taught first.
fn serde_wire_fields(source: &str, struct_name: &str) -> Vec<String> {
    let (attributes, _) = source
        .split_once(&format!("pub struct {struct_name} {{"))
        .unwrap_or_else(|| panic!("{struct_name} must exist"));
    // The whole attribute block, a multi-line `#[cfg_attr(` or a comment
    // line included, up to the blank line or item before it.
    let rename = attributes
        .lines()
        .rev()
        .take_while(|line| {
            let line = line.trim_end();
            ["#[", "//", ")", " "]
                .iter()
                .any(|start| line.starts_with(start))
        })
        .find(|line| !line.trim_start().starts_with("//") && line.contains("rename_all"));
    let camel = match rename {
        Some(rule) if rule.contains("rename_all = \"camelCase\"") => true,
        Some(rule) if rule.contains("rename_all = \"snake_case\"") => false,
        None => false,
        Some(rule) => panic!("teach this lock the {struct_name} wire rule: {rule}"),
    };
    let fields = struct_fields(source, struct_name);
    let (_, body) = source
        .split_once(&format!("pub struct {struct_name} {{"))
        .expect("struct exists");
    // Every key of every field-level `serde(`, not only a leading one, so
    // `#[serde(default, rename = "x")]` fails too. The open response's one
    // `flatten` is asserted by its caller.
    let body = &body[..body.find("\n}").expect("struct closes")];
    for line in body.lines().filter(|line| line.contains("serde(")) {
        let code = line.split("//").next().unwrap_or_default();
        let rules = code[code.find("serde(").expect("filtered") + "serde(".len()..]
            .trim_end()
            .trim_end_matches([')', ']']);
        for key in rules
            .split(',')
            .map(|rule| rule.split('=').next().unwrap_or_default().trim())
        {
            let flatten = key == "flatten" && struct_name == "GlassPdfOpenResponse";
            assert!(
                matches!(key, "default" | "alias") || flatten,
                "{struct_name} uses serde `{key}` on a field: {}; teach this lock what that does to the wire",
                line.trim()
            );
        }
    }
    if camel {
        fields.iter().map(|field| camel_case(field)).collect()
    } else {
        fields
    }
}

/// Whether a mock handler's source sends `field` as an object key: written
/// `field: value`, or shorthand `field,` / `field }`.
fn sends_field(handler: &str, field: &str) -> bool {
    handler.match_indices(field).any(|(start, _)| {
        let before = handler[..start].chars().next_back();
        let after = handler[start + field.len()..].trim_start().chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
            && matches!(after, Some(':' | ',' | '}'))
    })
}

/// DOCX WIRE LOCK — the reader's responses are typed loosely on the frontend
/// (`Record<string, boolean | number>`) and normalized field by field in
/// `glassDocxService.ts`, and the e2e Tauri mock hand-writes the same
/// objects. A capability, limit or structure count added in Rust and
/// forgotten on either side would read as `false`/`0` in the UI and pass
/// every test.
///
/// For each listed struct in the core's `glass_docx/mod.rs`, and the host's
/// `GlassDocxOpenResponse` around them, this lock checks two things:
///
/// - Service: every field name appears in `glassDocxService.ts` as a quoted
///   key (`'field'`) or a whole-name property read (`.field`). The check
///   covers the whole file, so it proves the name is read somewhere, not
///   that the right mapper reads it.
/// - Mock: in each docx mock handler that answers with the struct, at least
///   one object literal has exactly the struct's fields as its own top-level
///   properties: none missing, none the backend never sends. Only that
///   handler's body counts, so another substrate's mock (`code:`,
///   `operations:`, `color:`) or a nested object (an anchor's `text`) cannot
///   stand in for a missing field. Where a handler has several literals of
///   one shape (the three tracked changes), one complete literal satisfies
///   the lock.
///
/// `DocxRun` and `DocxChange` joined when the change model became a struct
/// (kind, author, date); `DocxParagraph` joined when `mark_change` did
/// (`table_ordinal` was the one the mock omitted); `DocxLimitation` joined
/// with the per-document limitations list; `DocxImagePlacement` (with its
/// geometry and size, from `image_placements.rs`) with Change picture;
/// `DocxParagraphLayout` (with `DocxIndent` and `DocxSpacing`, from
/// `formatting.rs`) with paragraph layout; `DocxTable`, `DocxTableRow` and
/// `DocxTableCell` with table editing (the ribbon reads `header_rows`);
/// `DocxSection` and `DocxHeaderFooterRef` (from `sections.rs`) with the
/// header and footer popover, which offers a slot by its `shown`, `part`,
/// `inherited_from` and `replaceable`; `DocxReaderHistory` (from
/// `commands/glass_docx.rs`) with Undo and Redo, which read `can_undo` and
/// `can_redo`.
#[test]
fn docx_wire_fields_agree_across_the_boundary() {
    // The core's wire structs, and the host's open response that wraps them.
    let rust = read("../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/mod.rs")
        + &read(
            "../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/image_placements.rs",
        )
        + &read("../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/formatting.rs")
        + &read("../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/sections.rs")
        + &read("src/commands/glass_docx.rs");
    let service = read("../src/lib/services/glassDocxService.ts");
    let mock = read("../e2e/support/tauri-mock.ts");
    // Which mock handler answers with which struct, as the service maps them:
    // the open response, `fromWireParagraph` on a resolved anchor, and
    // `fromWireStructure` on an apply receipt's verification.
    let answered_by = [
        (
            "glass_docx_open",
            &[
                "GlassDocxOpenResponse",
                "DocxCapabilities",
                "DocxResourceLimits",
                "DocxStructure",
                "DocxParagraph",
                "DocxParagraphLayout",
                "DocxIndent",
                "DocxSpacing",
                "DocxRun",
                "DocxChange",
                "DocxLimitation",
                "DocxImagePlacement",
                "DocxImageGeometry",
                "DocxImageSizeTwips",
                "DocxTable",
                "DocxTableRow",
                "DocxTableCell",
                "DocxSection",
                "DocxHeaderFooterRef",
                "DocxReaderHistory",
            ][..],
        ),
        ("glass_docx_resolve_anchor", &["DocxParagraph"][..]),
        ("glass_docx_apply", &["DocxStructure"][..]),
    ];
    for (handler, struct_names) in answered_by {
        let objects = ts_object_key_sets(&mock_handler(&mock, handler));
        for struct_name in struct_names {
            let fields = struct_fields(&rust, struct_name);
            // DocxLimitation and DocxImageSizeTwips have two fields; every
            // other struct here more. (DocxLineSpacing is an enum: the
            // service maps its one snake_case field, `lines_x100`, and a
            // vitest round-trips it.)
            assert!(
                fields.len() >= 2,
                "parsed only {fields:?} from {struct_name}; its shape changed"
            );
            let missing_in_service: Vec<&String> = fields
                .iter()
                .filter(|field| {
                    !service.contains(&format!("'{field}'")) && !reads_property(&service, field)
                })
                .collect();
            assert!(
                missing_in_service.is_empty(),
                "{struct_name} fields the frontend service never reads, so the UI would show \
                 them as false/0: {missing_in_service:#?}"
            );
            let fields: HashSet<String> = fields.into_iter().collect();
            if objects.contains(&fields) {
                continue;
            }
            let nearest = objects
                .iter()
                .min_by_key(|keys| {
                    (
                        keys.symmetric_difference(&fields).count(),
                        std::cmp::Reverse(keys.intersection(&fields).count()),
                    )
                })
                .unwrap_or_else(|| panic!("the e2e {handler} mock has no object literal"));
            let mut missing: Vec<&String> = fields.difference(nearest).collect();
            let mut extra: Vec<&String> = nearest.difference(&fields).collect();
            missing.sort();
            extra.sort();
            panic!(
                "no object literal in the e2e {handler} mock carries exactly {struct_name}'s \
                 fields, so the reader e2e runs against a response the backend never sends. \
                 Nearest literal lacks {missing:?} and adds {extra:?}"
            );
        }
    }
}

/// DOCX REQUEST LOCK — the reader's command requests and responses are
/// written twice: the Rust structs in `commands/glass_docx.rs` (snake_case
/// on the wire) and the TypeScript interfaces in `lib/ipc/glassDocx.ts`.
/// The service tests mock `invoke` and the e2e bridge is TypeScript, so a
/// field renamed or added on one side (Change picture's required
/// `placement_index`, say, or undo's `to_revision`) would make serde refuse
/// every real call, or the service read `undefined`, while every other gate
/// passes. Every `GlassDocx*Request` and `GlassDocx*Response` struct must
/// have an interface of the same name with the same field names, and
/// `DocxReaderHistory` must match `WireDocxReaderHistory`. The one
/// exception is `GlassDocxOpenResponse`: its TypeScript namesake is the
/// camelCase descriptor the service builds, and the DOCX WIRE LOCK above
/// covers its wire fields.
#[test]
fn docx_request_fields_agree_across_the_boundary() {
    let rust = read("src/commands/glass_docx.rs");
    let ts = read("../src/lib/ipc/glassDocx.ts");
    let names: Vec<&str> = rust
        .match_indices("pub struct GlassDocx")
        .filter_map(|(start, _)| {
            rust[start + "pub struct ".len()..]
                .split_whitespace()
                .next()
        })
        .collect();
    let requests = names
        .iter()
        .filter(|name| name.ends_with("Request"))
        .count();
    let responses: Vec<&&str> = names
        .iter()
        .filter(|name| name.ends_with("Response") && **name != "GlassDocxOpenResponse")
        .collect();
    assert!(
        names.contains(&"GlassDocxReplaceImageRequest")
            && requests >= 9
            && responses.contains(&&"GlassDocxHistoryResponse")
            && responses.len() >= 3,
        "parsed only {names:?}; the request and response structs changed shape"
    );
    let pairs = names
        .iter()
        .filter(|name| name.ends_with("Request"))
        .chain(responses)
        .map(|name| (*name, *name))
        .chain([("DocxReaderHistory", "WireDocxReaderHistory")]);
    for (rust_name, ts_name) in pairs {
        let rust_fields: HashSet<String> = struct_fields(&rust, rust_name).into_iter().collect();
        let ts_fields: HashSet<String> = ts_interface_fields(&ts, ts_name).into_iter().collect();
        assert_eq!(
            ts_fields, rust_fields,
            "{rust_name}: lib/ipc/glassDocx.ts ({ts_name}) and commands/glass_docx.rs declare \
             different fields"
        );
    }
}

/// DOCX SOURCE LOCK — `glass_docx_read_source` answers with the file's raw
/// bytes. Sent as base64 in JSON, a photo-heavy document is encoded, parsed
/// and decoded a character at a time on the thread that draws the page.
/// `commands/glass_docx.rs` tests that the body is raw and equals the file;
/// this holds the signature, the frontend's type and both e2e stand-ins to
/// the same answer, so no spec runs against a shape the host never sends.
#[test]
fn docx_source_crosses_ipc_as_raw_bytes() {
    let rust = read("src/commands/glass_docx.rs");
    let start = rust
        .find("pub async fn glass_docx_read_source(")
        .expect("glass_docx_read_source moved");
    let command = &rust[start..];
    let command = &command[..command.find("\n}\n").expect("the command closes")];
    assert!(
        command.contains("-> Result<tauri::ipc::Response, String> {")
            && command.contains("Ok(tauri::ipc::Response::new(bytes))"),
        "glass_docx_read_source must answer with tauri::ipc::Response::new(bytes)"
    );
    // From `open` through the first `close` after it.
    let slice = |source: &str, open: &str, close: &str| -> String {
        let start = source.find(open).unwrap_or_else(|| panic!("no `{open}`"));
        let end = source[start..]
            .find(close)
            .unwrap_or_else(|| panic!("`{open}` never reaches `{close}`"));
        source[start..start + end + close.len()].to_string()
    };
    let bridge = read("../e2e/support/docx-core-bridge.ts");
    let served = slice(&bridge, "glass_docx_read_source: ({ path })", "\n    },\n");
    let forwarded = slice(&bridge, "glass_docx_read_source: (args", "}),\n");
    for (place, source) in [
        ("the command", command),
        ("the docx core bridge", served.as_str()),
        ("the docx core bridge's page handler", forwarded.as_str()),
    ] {
        for encoded in ["base64", "BASE64", "json"] {
            assert!(
                !source.contains(encoded),
                "{place}: glass_docx_read_source answers with {encoded} again"
            );
        }
    }
    assert!(
        read("../src/lib/tauri.ts")
            .contains("tauriInvoke<ArrayBuffer>('glass_docx_read_source', { request })"),
        "lib/tauri.ts must read glass_docx_read_source as an ArrayBuffer"
    );
    assert!(served.contains("return readFileSync(path);"));
    assert!(forwarded.contains("response.arrayBuffer()"));
    let mock = slice(
        &read("../e2e/support/tauri-mock.ts"),
        "glass_docx_read_source: () =>",
        "\n    ).buffer,\n",
    );
    assert!(
        !mock.contains("source_base64") && !mock.contains("glass_docx_search"),
        "the e2e mock must answer glass_docx_read_source with an ArrayBuffer"
    );
}

/// DOCX EXTENSION LOCK — which extensions GlassDocx opens is written in the
/// reader command, the Workbench routing, and the agent's document tools.
/// `.docm` is the one that drifts: macro-enabled files are retained by the
/// core but a surface that only checks `.docx` silently falls back to the
/// text-preview stub.
#[test]
fn docx_extensions_agree_across_the_boundary() {
    let command = read("src/commands/glass_docx.rs");
    let word_workspace = read("../src/components/workbench/WordWorkspace.tsx");
    let document_tools = read("src/agent/document_tools.rs");
    let verify = read("src/agent/artifact_verify_tool.rs");
    for extension in ["docx", "docm"] {
        assert!(
            command.contains(&format!("eq_ignore_ascii_case(\"{extension}\")")),
            "glass_docx command does not accept .{extension}"
        );
        // Parse the ONE regex that routes a session to the GlassDocx reader.
        // The bare `word_workspace.contains(extension)` this replaced could
        // not fail for "docx": every mention of `glassDocxService`,
        // `GlassDocx` or a `docx`-named import satisfied it.
        let route = word_workspace
            .lines()
            .find(|line| line.contains(".test(session.importModel?.format"))
            .expect("WordWorkspace must route on importModel.format");
        // Anchor on the regex, not the first paren on the line — that one
        // belongs to the enclosing `if (`.
        let group_start = route.find("/^(").expect("route must be an anchored regex") + 3;
        let group_end = group_start
            + route[group_start..]
                .find(")$/")
                .expect("route must be an anchored regex");
        let routed: HashSet<&str> = route[group_start..group_end].split('|').collect();
        assert!(
            routed.contains(extension),
            "WordWorkspace's reader route sends {routed:?} to GlassDocx and omits .{extension}"
        );
        assert!(
            document_tools.contains(&format!("\".{extension}\"")),
            "document_tools does not inspect .{extension} through GlassDocx"
        );
        assert!(
            verify.contains(&format!("\"{extension}\"")),
            "artifact_verify does not treat .{extension} as an OOXML package"
        );
    }
}

// ---------------------------------------------------------------------------
// PROFILE SURFACE LOCKS
//
// `agent::tool_registry::policy_for` is the single owner of "which tools does
// this mode see". These locks CALL it rather than parsing it, so the expected
// value cannot drift from the owner by construction. They exist because the
// answer was retyped in four other places and every copy was wrong: at
// 34fbdf12 seven files put one extra tool (`todo_write`) in Code's list, a
// tool Code has never shipped, and two of those copies were tests that passed.
// ---------------------------------------------------------------------------

/// Whether a TypeScript source reads `.field` as a whole property name, so
/// `supported` cannot be satisfied by `supportsTools` or `supportedPlatforms`.
fn reads_property(source: &str, field: &str) -> bool {
    let needle = format!(".{field}");
    source.match_indices(&needle).any(|(index, _)| {
        match source[index + needle.len()..].chars().next() {
            None => true,
            Some(next) => !next.is_alphanumeric() && next != '_',
        }
    })
}

/// Field names of a Rust struct body whether or not the fields are `pub`.
/// The catalog deserialization structs are private, so `struct_fields`
/// (which keys off `pub `) cannot see them.
fn private_struct_fields(source: &str, struct_name: &str) -> Vec<String> {
    let start = source
        .find(&format!("struct {struct_name} {{"))
        .unwrap_or_else(|| panic!("{struct_name} must exist"));
    let body = &source[start..];
    let end = body.find("\n}").expect("struct must close");
    body[..end]
        .lines()
        .skip(1)
        .filter_map(|line| {
            let line = line.trim();
            if line.starts_with("//") || line.starts_with("#[") {
                return None;
            }
            let field = line.strip_suffix(',')?;
            let (name, _) = field.split_once(':')?;
            Some(name.trim().trim_start_matches("pub ").trim().to_string())
        })
        .collect()
}

/// LOCAL MODEL CATALOG LOCK — `local-model-catalog.v1.json` has three
/// independent readers: the Rust model catalog, the Rust embedding runtime,
/// and the TypeScript picker. Serde ignores unknown fields and the TS side
/// infers the file's shape, so renaming a field in the data file and one
/// reader leaves the others silently reading `None`/`undefined`. Nothing but
/// this lock fails when that happens.
#[test]
fn local_model_catalog_fields_agree_with_every_reader() {
    let catalog_json = read("../src/catalog/local-model-catalog.v1.json");
    let catalog: serde_json::Value =
        serde_json::from_str(&catalog_json).expect("the bundled catalog must be valid JSON");

    let models = catalog["models"]
        .as_array()
        .expect("catalog must list models");
    let embedders = catalog["embeddingModels"]
        .as_array()
        .expect("catalog must list embedding models");
    assert!(!models.is_empty() && !embedders.is_empty());

    for (source_path, struct_name, entries, label, minimum_fields) in [
        (
            "src/commands/local_models.rs",
            "LocalCatalogModelJson",
            models,
            "model",
            10,
        ),
        (
            "src/llm/local_embeddings.rs",
            "CatalogEmbedderJson",
            embedders,
            "embedding model",
            3,
        ),
    ] {
        let rust = read(source_path);
        let fields = private_struct_fields(&rust, struct_name);
        assert!(
            fields.len() >= minimum_fields,
            "parsed only {fields:?} from {struct_name}; its shape changed"
        );
        for field in &fields {
            // Legacy entries default to the Ollama runtime; its tag is
            // optional in the shared parser because native entries have none.
            if field == "aliases" || (struct_name == "CatalogEmbedderJson" && field == "runtime") {
                continue;
            }
            let camel = camel_case(field);
            for entry in entries {
                if struct_name == "CatalogEmbedderJson"
                    && field == "ollama_tag"
                    && entry["runtime"] == "native"
                {
                    assert!(entry.get("ollamaTag").is_none());
                    continue;
                }
                assert!(
                    entry.get(&camel).is_some(),
                    "{struct_name} reads `{camel}` but the {label} entry \
                     `{}` does not carry it, so Rust would fail to parse the bundle",
                    entry["id"]
                );
            }
        }
    }

    // Rust deliberately does not parse the embedder display metadata — the
    // picker reads it straight from this file — so its presence and sanity
    // are this lock's job rather than a serde error's.
    for embedder in embedders {
        for field in [
            "choiceValue",
            "displayName",
            "sizeNote",
            "licenseName",
            "licenseUrl",
            "source",
        ] {
            assert!(
                embedder[field]
                    .as_str()
                    .is_some_and(|value| !value.is_empty()),
                "embedding model `{}` is missing `{field}`, which the picker renders",
                embedder["id"]
            );
        }
        for field in ["dimensions", "contextTokens"] {
            assert!(
                embedder[field].as_u64().unwrap_or(0) > 0,
                "embedding model `{}` needs a positive `{field}`",
                embedder["id"]
            );
        }
    }

    // The TypeScript readers name their fields in source; a rename that
    // skipped them would hand the picker `undefined`.
    let picker = read("../src/lib/grEmbedders.ts");
    for field in [
        "choiceValue",
        "displayName",
        "dimensions",
        "sizeNote",
        "licenseName",
        "licenseUrl",
    ] {
        assert!(
            picker.contains(&format!("embedder.{field}")),
            "grEmbedders.ts stopped reading `{field}` from the catalog"
        );
    }
    let fallback = read("../src/lib/localModelCatalog.ts");
    for field in [
        "id",
        "displayName",
        "model",
        "requiredMemoryGb",
        "supportsVision",
    ] {
        assert!(
            fallback.contains(&format!("model.{field}")),
            "localModelCatalog.ts stopped reading `{field}` from the catalog"
        );
    }

    // The TS narrowing drops unknown hardware classes rather than throwing,
    // so this is the half that fails loudly on a typo.
    let classes = ["small", "balanced", "high"];
    for entry in models {
        for value in entry["recommendedFor"]
            .as_array()
            .expect("every model needs recommendedFor")
        {
            let value = value.as_str().expect("hardware classes are strings");
            assert!(
                classes.contains(&value),
                "model `{}` names unknown hardware class `{value}`; the frontend \
                 would silently drop it",
                entry["id"]
            );
        }
    }
}

/// MODEL NOTICE LOCK — NOTICE states the license of every model weight the
/// app can download or ask Ollama to pull, and THIRD_PARTY_LICENSES.md
/// reproduces it. Each catalog Ollama tag, the native embedder's pinned
/// weights revision and each built-in voice model revision must appear
/// there, so a model added to a catalog without its license line fails.
#[test]
fn notice_names_every_downloadable_model() {
    let notice = read("../../../NOTICE");
    let catalog: serde_json::Value =
        serde_json::from_str(&read("../src/catalog/local-model-catalog.v1.json"))
            .expect("the bundled catalog must be valid JSON");
    let mut names: Vec<String> = Vec::new();
    for model in catalog["models"].as_array().expect("catalog lists models") {
        names.push(model["model"].as_str().expect("model tag").to_string());
    }
    for embedder in catalog["embeddingModels"]
        .as_array()
        .expect("catalog lists embedding models")
    {
        let name = if embedder["runtime"] == "native" {
            &embedder["weights"]["revision"]
        } else {
            &embedder["ollamaTag"]
        };
        names.push(name.as_str().expect("embedder tag or revision").to_string());
    }
    let voice = read("src/voice/catalog.rs");
    let revisions: Vec<&str> = voice
        .lines()
        .filter_map(|line| line.trim().strip_prefix("revision: \""))
        .filter_map(|rest| rest.strip_suffix("\","))
        .collect();
    assert!(!revisions.is_empty(), "parsed no voice model revision");
    names.extend(revisions.into_iter().map(str::to_string));

    let missing: Vec<&String> = names
        .iter()
        .filter(|name| !notice.contains(name.as_str()))
        .collect();
    assert!(
        missing.is_empty(),
        "NOTICE does not name {missing:?}: add each model's license under \
         \"Model weights obtained at runtime\", then run \
         node scripts/third-party-licenses.mjs"
    );
}

/// LOCAL RUNTIME STATUS LOCK — the MLX report and the per-embedder install
/// status shipped once as fields nothing read, which is how the picker came
/// to advertise an embedder as "Available" that was never downloaded.
///
/// The bar is deliberately different per struct. Every
/// `LocalEmbeddingModelStatus` field drives the picker, so all of them must
/// be read. `LocalMlxBackend` carries `supported` and `recommendation` for
/// the user plus the five booleans they are derived from; only the first two
/// have a UI to reach, and the rest are pinned by the mlx_report unit tests.
/// Both structs must be carried whole by the e2e mock, because a mock that
/// omits a field runs the UI against a response the backend never sends.
#[test]
fn local_runtime_status_extras_reach_the_frontend() {
    let rust = read("src/commands/local_models.rs");
    let frontend = frontend_sources();
    let types = read("../src/lib/ipc/models.ts");
    let mock = read("../e2e/support/tauri-mock.ts");

    for (struct_name, must_be_read) in [
        ("LocalEmbeddingModelStatus", &["id", "installed"][..]),
        ("LocalMlxBackend", &["supported", "recommendation"][..]),
    ] {
        let fields = struct_fields(&rust, struct_name);
        assert!(
            fields.len() >= 2,
            "parsed only {fields:?} from {struct_name}; its shape changed"
        );
        let camel: Vec<String> = fields.iter().map(|field| camel_case(field)).collect();

        // Declaring the field in models.ts is not reading it: subtract the
        // type declarations before asking whether any code consumes it.
        let consumers = frontend.replace(&types, "");
        let unread: Vec<&&str> = must_be_read
            .iter()
            .filter(|field| !reads_property(&consumers, field))
            .collect();
        assert!(
            unread.is_empty(),
            "{struct_name} fields that only exist in models.ts, so the backend computes \
             them for nobody: {unread:#?}"
        );
        for field in must_be_read {
            assert!(
                camel.iter().any(|name| name.as_str() == *field),
                "{struct_name} no longer has `{field}`; update this lock with the rename"
            );
        }

        let missing_in_mock: Vec<&String> = camel
            .iter()
            .filter(|field| !mock.contains(&format!("{field}:")))
            .collect();
        assert!(
            missing_in_mock.is_empty(),
            "{struct_name} fields the e2e Tauri mock does not carry, so the picker e2e \
             runs against a response the backend never sends: {missing_in_mock:#?}"
        );
    }
}

use glasswork_lib::agent::tool_registry::tool_names_for_profile;
use glasswork_lib::agent::AgentRunProfile;

/// Wire id -> profile, matching `commands/workroom.rs`'s parse.
fn profiles_by_wire_id() -> Vec<(&'static str, AgentRunProfile)> {
    vec![
        ("workroom", AgentRunProfile::Workroom),
        ("code", AgentRunProfile::Code),
        ("grounded_research", AgentRunProfile::GroundedResearch),
        ("workbench", AgentRunProfile::Workbench),
        ("chat", AgentRunProfile::Chat),
    ]
}

/// Pull `key: [ 'a', 'b' ]` (or `key: ['a','b']`) out of a TS object literal.
fn ts_string_array(source: &str, key: &str) -> Option<Vec<String>> {
    let needle = format!("{key}: [");
    let start = source.find(&needle)? + needle.len();
    let end = start + source[start..].find(']')?;
    Some(
        source[start..end]
            .split('\'')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .filter(|value| !value.is_empty())
            .collect(),
    )
}

/// PROFILE SURFACE LOCK — every tool name a frontend fixture claims a profile
/// ships must be a tool that profile really ships. Code is additionally pinned
/// to EXACT equality: its whole safety story is the exact ceiling, so a fixture
/// that adds a name is a fixture that tests a product we do not ship.
#[test]
fn frontend_fixtures_never_claim_a_tool_a_profile_does_not_ship() {
    let mock = read("../e2e/support/tauri-mock.ts");
    let fixture = read("../src/lib/services/workroomRunService.test.ts");

    let mut problems: Vec<String> = Vec::new();
    // Every (fixture, profile) list this lock read. A fixture that does not
    // list a profile is skipped, and so was one whose key was reformatted
    // past the parser: the lock then asserted nothing. The set read must
    // equal the set the fixtures hold today.
    let mut read_lists: BTreeSet<(&str, &str)> = BTreeSet::new();
    for (wire_id, profile) in profiles_by_wire_id() {
        let real: HashSet<String> = tool_names_for_profile(profile)
            .into_iter()
            .map(str::to_string)
            .collect();

        for (label, source) in [("e2e mock", &mock), ("vitest fixture", &fixture)] {
            let Some(claimed) = ts_string_array(source, wire_id) else {
                continue;
            };
            read_lists.insert((label, wire_id));
            let extra: Vec<&String> = claimed
                .iter()
                .filter(|name| !real.contains(*name))
                .collect();
            if !extra.is_empty() {
                problems.push(format!(
                    "{label} claims {wire_id} ships {extra:?}, which policy_for does not grant \
                     (real surface: {:?})",
                    tool_names_for_profile(profile)
                ));
            }
            // Code's ceiling is exact, not a lower bound.
            if profile == AgentRunProfile::Code {
                let claimed_set: HashSet<String> = claimed.iter().cloned().collect();
                if claimed_set != real {
                    problems.push(format!(
                        "{label} lists Code as {claimed:?} but the registry ships {:?}",
                        tool_names_for_profile(profile)
                    ));
                }
            }
        }
    }

    assert!(
        problems.is_empty(),
        "frontend tool fixtures have drifted from tool_registry::policy_for:\n  {}",
        problems.join("\n  ")
    );
    let expected: BTreeSet<(&str, &str)> = [
        ("e2e mock", "chat"),
        ("e2e mock", "code"),
        ("e2e mock", "grounded_research"),
        ("e2e mock", "workbench"),
        ("e2e mock", "workroom"),
        ("vitest fixture", "code"),
        ("vitest fixture", "workroom"),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        read_lists, expected,
        "the lock could not read a profile's tool list it used to read (reformatted key?), \
         or a fixture gained one: update this list with the fixture"
    );
}

/// Repo files a prose lock should read: product source and shipped docs.
/// Excludes generated output, dependencies, and the gitignored scratch dirs.
fn prose_sources() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<(String, String)>) {
        let skip = [
            "node_modules",
            "target",
            ".git",
            "plans",
            "outputs",
            "dist",
            "resources",
            "fixtures",
        ];
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_string();
            if skip.contains(&name.as_str()) {
                continue;
            }
            if path.is_dir() {
                walk(&path, out);
                continue;
            }
            let is_source = ["rs", "ts", "tsx", "md"]
                .iter()
                .any(|ext| name.ends_with(&format!(".{ext}")));
            if !is_source {
                continue;
            }
            if let Ok(text) = fs::read_to_string(&path) {
                out.push((path.display().to_string(), text));
            }
        }
    }
    let repo_root = crate_root().join("../../..").canonicalize().unwrap();
    let mut out = Vec::new();
    walk(&repo_root, &mut out);
    out
}

fn spelled_number(word: &str) -> Option<usize> {
    match word.to_ascii_lowercase().as_str() {
        "one" => Some(1),
        "two" => Some(2),
        "three" => Some(3),
        "four" => Some(4),
        "five" => Some(5),
        "six" => Some(6),
        "seven" => Some(7),
        "eight" => Some(8),
        "nine" => Some(9),
        "ten" => Some(10),
        other => other.parse().ok(),
    }
}

/// PROFILE COUNT LOCK — prose may not restate how many tools a mode ships
/// unless the number is right.
///
/// This is the lock the repo actually needed. At 34fbdf12 SEVEN files
/// overstated Code's ceiling by one tool — including `docs/tools.md`, the copy
/// a user reads — while `policy_for` shipped five. A count in prose is one fact
/// guaranteed to rot, because nothing recomputes it. Either state it correctly
/// or name the owner (`tool_registry::policy_for`) instead of the number.
#[test]
fn no_prose_restates_a_profile_tool_count_wrongly() {
    let modes: Vec<(&str, AgentRunProfile)> = vec![
        ("code", AgentRunProfile::Code),
        ("chat", AgentRunProfile::Chat),
        ("workbench", AgentRunProfile::Workbench),
        ("grounded research", AgentRunProfile::GroundedResearch),
    ];

    let mut wrong: Vec<String> = Vec::new();
    for (path, text) in prose_sources() {
        for (number, line) in text.lines().enumerate() {
            let lower = line.to_ascii_lowercase();
            // Only phrasings that assert the count AS THE POLICY. A sentence
            // that merely mentions a number of tools ("it runs three tools
            // rather than Code's five") is prose about one run, not a
            // restatement of the ceiling, and must not trip this lock.
            let asserts_a_ceiling = lower.contains("ceiling")
                || lower.contains("tool surface")
                || lower.contains("tools only");
            if !asserts_a_ceiling {
                continue;
            }
            let Some(position) = lower.find("-tool").or_else(|| lower.find(" tools")) else {
                continue;
            };
            let claimed = lower[..position]
                .rsplit(|c: char| !c.is_ascii_alphanumeric())
                .find(|token| !token.is_empty())
                .and_then(spelled_number);
            let Some(claimed) = claimed else { continue };
            for (mode, profile) in &modes {
                if !lower.contains(mode) {
                    continue;
                }
                let real = tool_names_for_profile(*profile).len();
                if claimed != real {
                    wrong.push(format!(
                        "{path}:{} says {mode} has {claimed} tools; policy_for ships {real} \
                         ({:?})\n      {}",
                        number + 1,
                        tool_names_for_profile(*profile),
                        line.trim()
                    ));
                }
            }
        }
    }

    assert!(
        wrong.is_empty(),
        "prose restates a tool count that no longer matches tool_registry::policy_for. \
         Fix the number, or name the owner instead of counting:\n  - {}",
        wrong.join("\n  - ")
    );
}

/// POSTURE LOCK — what asks under each Auto-apply position is written three
/// times: the Code prompt's `<approvals>` blocks in `profile_prompts.rs`
/// (which `tool_gate`'s `code_prompts_state_the_approvals_the_gate_applies`
/// checks against the gate), the Code switch description in
/// `WorkroomInput.tsx`, and the Work switch description in
/// `WorkToolsMenu.tsx`. Both switches once said the opposite of the gate. The
/// Code descriptions repeat the prompt's sentence word for word, and Work's
/// Ask-first description names spreadsheet writes and connector calls, then
/// Code's Ask-first list, so a change to what asks fails here until all three
/// agree. Work's Auto-apply description says raw execution and connector
/// writes ask and other tools run; `tool_gate`'s
/// `work_auto_apply_asks_for_raw_execution_and_keeps_bounded_work` reads it
/// and checks that against the gate.
#[test]
fn auto_apply_descriptions_state_the_prompts_approvals() {
    let prompts = read("src/agent/profile_prompts.rs");
    let code_switch = read("../src/components/workroom/WorkroomInput.tsx");
    let work_switch = read("../src/components/conversation/WorkToolsMenu.tsx");
    let continuation = regex::Regex::new(r"\\\n\s*").unwrap();
    // The sentence inside `const <name>: &str = "<approvals>…</approvals>";`,
    // with Rust's line continuations undone, from "asks before" on.
    let approvals = |name: &str| -> String {
        let literal = prompts
            .split(&format!("const {name}: &str = \""))
            .nth(1)
            .unwrap_or_else(|| panic!("profile_prompts.rs defines {name} as a string"))
            .split("\";")
            .next()
            .expect("the literal closes");
        continuation
            .replace_all(literal, "")
            .strip_prefix("<approvals>\nThe host ")
            .and_then(|text| text.strip_suffix("\n</approvals>"))
            .unwrap_or_else(|| panic!("{name} is one <approvals> sentence about the host"))
            .to_string()
    };

    for name in ["CODE_DEFAULT_APPROVALS", "CODE_ACCEPT_EDITS_APPROVALS"] {
        let sentence = format!("'GlassWork {}'", approvals(name));
        assert!(
            code_switch.contains(&sentence),
            "WorkroomInput.tsx's Code description must state {name} word for word: {sentence}"
        );
    }

    let ask_first = approvals("CODE_DEFAULT_APPROVALS");
    let code_asks = ask_first
        .strip_prefix("asks before ")
        .and_then(|text| text.split_once("; it does not ask before "))
        .map(|(asks, _)| asks)
        .expect("CODE_DEFAULT_APPROVALS says what asks, then what does not");
    assert_eq!(code_asks.matches("every shell command").count(), 1);
    // Work also exposes Python; Code's ceiling intentionally excludes it.
    let work_code_asks = code_asks.replace(
        "every shell command",
        "every shell command or Python script",
    );
    let work_asks =
        format!("'GlassWork asks before spreadsheet writes, connector calls, {work_code_asks}; ");
    assert!(
        work_switch.contains(&work_asks),
        "WorkToolsMenu.tsx's Ask-first description must list Code's Ask-first \
         approvals after spreadsheet writes and connector calls: {work_asks}"
    );
}

/// PROGRAMS LOCK: a program the Code agent left running ends with the app,
/// its thread and its run, and the Workroom hears that it did. Each is one
/// call in a file no unit test drives, and each is silent when it goes missing.
#[test]
fn programs_end_with_the_app_the_thread_and_the_run() {
    let runtime = read("src/app_runtime.rs");
    let exit = runtime
        .split("if matches!(event, tauri::RunEvent::Exit) {")
        .nth(1)
        .expect("on_run_event handles Exit");
    assert!(
        exit.contains("programs.shutdown();"),
        "quitting must stop them"
    );
    assert!(runtime.contains("app.manage(programs.clone());"));
    for file in ["src/commands/conversation.rs", "src/commands/sessions.rs"] {
        assert!(
            read(file).contains("commands::agent::stop_thread(&agent_state, &programs, "),
            "{file} must stop the deleted thread's programs"
        );
    }
    let event = r#"PROGRAMS_CHANGED_EVENT: &str = "programs:changed";"#;
    assert!(runtime.contains(event));
    assert!(
        read("../src/lib/ipc/programs.ts").contains("PROGRAMS_CHANGED_EVENT = 'programs:changed';")
    );
}

/// The page opens the waiting thread on the event the host sends when the
/// hidden window comes back; a renamed one would be heard by nobody.
#[test]
fn the_waiting_session_event_agrees_across_the_boundary() {
    let event = "WAITING_SESSION_EVENT: &str = \"keep-working:waiting-session\";";
    assert!(read("src/keep_working.rs").contains(event));
    let page = read("../src/lib/waitingThread.ts");
    assert!(page.contains("WAITING_SESSION_EVENT = 'keep-working:waiting-session';"));
    assert!(page.contains("tauriListen<{ sessionId: string }>(WAITING_SESSION_EVENT"));
}

/// RUN COPY LOCK: the page prepares the copy a run works in and hands it to
/// the engine, and the engine hands back what the run left there. A field only
/// one side names would fail the run's start, or draw a review with no files.
#[test]
fn a_run_copy_and_its_review_agree_across_the_boundary() {
    let page = read("../src/lib/ipc/git.ts");
    for (file, name) in [
        ("src/git/mod.rs", "GitWorktreeRunCopy"),
        ("src/git/mod.rs", "FileChange"),
        ("src/commands/run_copy.rs", "RunCopyReview"),
    ] {
        let rust: BTreeSet<String> = struct_fields(&read(file), name)
            .iter()
            .map(|field| camel_case(field))
            .collect();
        let typescript: BTreeSet<String> = ts_interface_fields(&page, name).into_iter().collect();
        assert!(!rust.is_empty());
        assert_eq!(rust, typescript, "{name} fields differ");
    }
}

/// LIVE RUNS LOCK: the page draws its lanes and approval cards from the
/// engine's record after a reload. A field only one side names would be a
/// card that lacks its reason, or a lane nobody can place.
#[test]
fn the_live_run_record_agrees_across_the_boundary() {
    let record = read("src/agent/live_runs.rs");
    let page = read("../src/lib/ipc/liveRuns.ts");
    for name in ["PendingApproval", "LiveRun", "LiveRunsSnapshot"] {
        let rust: BTreeSet<String> = struct_fields(&record, name)
            .iter()
            .map(|field| camel_case(field))
            .collect();
        let typescript: BTreeSet<String> = ts_interface_fields(&page, name).into_iter().collect();
        assert!(!rust.is_empty());
        assert_eq!(rust, typescript, "{name} fields differ");
    }

    // The union on the line of `declared` holds exactly `values`.
    let quoted = regex::Regex::new(r"'([a-z_]+)'").unwrap();
    let union = |declared: &str| -> BTreeSet<String> {
        let line = page
            .lines()
            .find(|line| line.trim_start().starts_with(declared))
            .unwrap_or_else(|| panic!("liveRuns.ts declares `{declared}`"));
        quoted
            .captures_iter(line)
            .map(|found| found[1].to_string())
            .collect()
    };
    let variants = |source: &str, name: &str| -> BTreeSet<String> {
        source
            .split(&format!("pub enum {name} {{\n"))
            .nth(1)
            .and_then(|body| body.split("\n}").next())
            .unwrap_or_else(|| panic!("{name} must exist"))
            .lines()
            .map(|line| snake_case(line.trim().trim_end_matches(',')))
            .collect()
    };
    assert_eq!(
        union("export type LiveRunState ="),
        variants(&record, "LiveRunState")
    );
    assert_eq!(
        union("category:"),
        variants(&read("src/agent/types.rs"), "ToolCategory")
    );
    // Every (surface, mode) pair `LiveRun::starting` gives.
    let pair = regex::Regex::new(r#"\("([a-z]+)", "([a-z_]+)"\)"#).unwrap();
    let starting = record
        .split("pub fn starting(")
        .nth(1)
        .and_then(|body| body.split("\n        Self {").next())
        .expect("LiveRun::starting names each profile's surface and mode");
    let (surfaces, modes): (BTreeSet<String>, BTreeSet<String>) = pair
        .captures_iter(starting)
        .map(|found| (found[1].to_string(), found[2].to_string()))
        .unzip();
    assert_eq!(union("surface:"), surfaces);
    assert_eq!(union("mode:"), modes);

    // The event that raises a card sends the record's own card.
    assert!(read("src/agent/tauri_approval.rs")
        .contains("#[serde(flatten)]\n    card: PendingApproval,"));
    assert!(read("../src/stores/agent/events.ts")
        .contains("tauriListen<PendingApproval & { sessionId: string }>("));
    let changed = "tauriListen<{ number: number }>('agent:live_runs_changed'";
    assert!(read("../src/lib/services/liveRuns.ts").contains(changed));
    assert!(read("src/app_runtime.rs").contains(r#"json!({ "number": number })"#));
}

/// CHAT START LOCK: the page starts a Chat with one request. A field the
/// engine reads and the page leaves out would fail every Chat in the built
/// app alone, because the e2e mock takes whatever it is sent. Both sides also
/// name the run's session id the same way, or the page would hear none of the
/// run's events.
#[test]
fn the_chat_start_request_agrees_across_the_boundary() {
    let engine = read("src/commands/general_chat.rs");
    let page = read("../src/lib/services/generalChatService.ts");
    let sent = page
        .split("'general_chat_start', {\n      request: {")
        .nth(1)
        .and_then(|rest| rest.split("\n      },").next())
        .expect("the page sends general_chat_start an object literal");
    let sent: BTreeSet<String> = sent
        .lines()
        .filter_map(|line| line.trim().split([':', ',']).next())
        .filter(|field| !field.is_empty())
        .map(str::to_string)
        .collect();
    let taken: BTreeSet<String> = serde_wire_fields(&engine, "GeneralChatStartRequest")
        .into_iter()
        .collect();
    assert_eq!(sent, taken);
    assert!(engine.contains("RUNTIME_PREFIX: &str = \"general-chat:\";"));
    assert!(read("../src/lib/services/threadRuntime.ts")
        .contains("CHAT_RUNTIME_PREFIX = 'general-chat:';"));
}

/// A tool's input can hold secrets, so the record of live runs keeps it in
/// memory alone: no log, no file, no database, and no `Debug` through which a
/// log line elsewhere could print it.
#[test]
fn the_live_run_record_never_writes_a_tools_input() {
    let record = production_source::production_source(
        &read("src/agent/live_runs.rs"),
        "src/agent/live_runs.rs",
    );
    for writer in [
        "tracing",
        "println!",
        "std::fs",
        "crate::storage",
        "crate::conversation",
    ] {
        assert!(
            !record.contains(writer),
            "live_runs.rs must not use {writer}"
        );
    }
    let event = read("src/agent/tauri_approval.rs");
    for (source, name) in [
        (record.as_str(), "pub struct PendingApproval"),
        (record.as_str(), "pub struct LiveRun "),
        (record.as_str(), "pub struct LiveRunsSnapshot"),
        (event.as_str(), "struct ApprovalNeededPayload"),
    ] {
        let before = source
            .split(name)
            .next()
            .filter(|before| before.len() < source.len())
            .unwrap_or_else(|| panic!("{name} must exist"));
        let derives = before.rsplit("#[derive(").next().unwrap();
        assert!(!derives.contains("Debug"), "{name} must not derive Debug");
    }
}

/// EXIT LOCK: a failed shell command's run row says how it ended only when
/// `COMMAND_EXIT_PATTERN` in `runEventPresentation.ts` matches what
/// `failed_command_ending` in `shell_tools.rs` writes; otherwise the row falls
/// back to "Couldn't run <command>". Every literal that function
/// returns, with sample numbers in its placeholders, must match the pattern,
/// bare and as the `error: ` line a tool row records.
#[test]
fn command_exit_pattern_matches_the_shell_tool_endings() {
    let shell = read("src/agent/shell_tools.rs");
    let body = shell
        .split("fn failed_command_ending(")
        .nth(1)
        .and_then(|rest| rest.split("\n}\n").next())
        .expect("shell_tools.rs defines failed_command_ending");
    let literal = regex::Regex::new(r#""([^"]*)""#).unwrap();
    let endings: Vec<String> = literal
        .captures_iter(body)
        .map(|capture| capture[1].replace("{code}", "1").replace("{signal}", "9"))
        .collect();
    assert!(
        endings.len() == 3 && endings.iter().all(|ending| !ending.contains('{')),
        "update this lock for failed_command_ending's endings: {endings:?}"
    );
    let presentation = read("../src/lib/workroom/runEventPresentation.ts");
    let source = presentation
        .split("const COMMAND_EXIT_PATTERN =")
        .nth(1)
        .and_then(|rest| rest.trim_start().strip_prefix('/'))
        .and_then(|rest| rest.split_once("/;"))
        .map(|(pattern, _)| pattern)
        .expect("runEventPresentation.ts defines COMMAND_EXIT_PATTERN as a regex literal");
    let pattern = regex::Regex::new(source).expect("COMMAND_EXIT_PATTERN compiles as a Rust regex");
    for ending in &endings {
        for recorded in [ending.clone(), format!("error: {ending}\nstderr")] {
            assert!(
                pattern.is_match(&recorded),
                "COMMAND_EXIT_PATTERN misses the shell tool's ending: {recorded:?}"
            );
        }
    }
}

/// Members of a TS string-literal union field: `field: 'a' | 'b' | 'c';`
fn ts_union_members(source: &str, field: &str) -> Option<Vec<String>> {
    let needle = format!("{field}: '");
    let start = source.find(&needle)? + field.len() + 2;
    let end = start + source[start..].find(';')?;
    Some(
        source[start..end]
            .split('\'')
            .filter(|token| !token.trim().is_empty() && *token != " | ")
            .map(str::to_string)
            .collect(),
    )
}

/// Variants of a Rust enum, lowercased to match `#[serde(rename_all = "lowercase")]`.
fn rust_enum_variants(source: &str, name: &str) -> Vec<String> {
    let start = source
        .find(&format!("pub enum {name} {{"))
        .unwrap_or_else(|| panic!("{name} must exist"));
    let body_start = start + source[start..].find('{').unwrap() + 1;
    let body_end = body_start + source[body_start..].find('}').unwrap();
    source[body_start..body_end]
        .lines()
        .map(str::trim)
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("//")
                && !line.starts_with("#[")
                && line.ends_with(',')
        })
        .map(|line| line.trim_end_matches(',').to_ascii_lowercase())
        .collect()
}

/// SESSION VOCABULARY LOCK — a session's `status` and `sessionType` are
/// declared once in Rust and once in TypeScript, and `update_session` takes the
/// WHOLE session struct. So a value only one side knows is not a cosmetic
/// mismatch: serde rejects the payload at the IPC boundary and the write is
/// lost. That is what happened to `'done'`, which the PTY status monitor has
/// been writing since before the Rust enum had the variant — renaming or
/// starring a finished terminal session silently did nothing, because the
/// rename posts the session's current status back with it.
#[test]
fn session_status_and_type_vocabularies_agree_across_the_boundary() {
    let core = read("../src/lib/ipc/core.ts");
    let sessions = read("src/storage/sessions.rs");

    for (field, enum_name) in [("status", "SessionStatus"), ("sessionType", "SessionType")] {
        let ts: HashSet<String> = ts_union_members(&core, field)
            .unwrap_or_else(|| panic!("core.ts must declare Session.{field}"))
            .into_iter()
            .collect();
        let rust: HashSet<String> = rust_enum_variants(&sessions, enum_name)
            .into_iter()
            .collect();
        assert!(
            ts.len() > 2,
            "parsed only {ts:?} for {field}; its shape changed"
        );
        assert_eq!(
            ts, rust,
            "Session.{field} in lib/ipc/core.ts and {enum_name} in storage/sessions.rs disagree. \
             Every value one side can produce must deserialize on the other, or update_session \
             drops the write."
        );
    }
}

/// SESSION FIELD LOCK — `update_session` posts the WHOLE session back, so a
/// field only one side declares is dropped on the round trip. The explicit
/// model pick (`providerPinned`) is such a field: a TypeScript session that
/// did not carry it would silently unpin the task on every rename or star.
#[test]
fn session_fields_agree_across_the_boundary() {
    let core = read("../src/lib/ipc/core.ts");
    let sessions = read("src/storage/sessions.rs");
    let rust: HashSet<String> = struct_fields(&sessions, "Session")
        .iter()
        .map(|field| camel_case(field))
        .collect();
    let ts: HashSet<String> = ts_interface_fields(&core, "Session").into_iter().collect();
    assert!(
        rust.contains("providerPinned") && rust.contains("providerFollowsApp"),
        "parsed only {rust:?}; the Session shape changed"
    );
    assert_eq!(
        ts, rust,
        "Session in lib/ipc/core.ts and storage/sessions.rs declare different fields; \
         update_session round-trips the whole struct and drops the difference."
    );
}

/// RUN FILES LOCK — `artifact_version_latest_for_runs` takes a `files` view
/// that `storage::artifact_versions::RunFiles` deserializes and `lib/tauri.ts`
/// types as a string union. A value only one side knows fails at the IPC
/// boundary, and the transcript's chips (or Workbench export promotion) load
/// nothing.
#[test]
fn run_files_views_agree_across_the_boundary() {
    let tauri = read("../src/lib/tauri.ts");
    let storage = read("src/storage/artifact_versions.rs");
    let enum_start = storage
        .find("pub enum RunFiles {")
        .expect("RunFiles must exist");
    let attributes = &storage[storage[..enum_start].rfind("#[derive").unwrap()..enum_start];
    assert!(
        attributes.contains("#[serde(rename_all = \"camelCase\")]"),
        "RunFiles' serde naming changed; update this lock's variant mapping"
    );
    // camelCase of a one-word variant is its lowercase spelling.
    let rust: HashSet<String> = rust_enum_variants(&storage, "RunFiles")
        .into_iter()
        .collect();
    let signature_start = tauri
        .find("artifactVersionLatestForRuns: (request: {")
        .expect("tauri.ts must declare artifactVersionLatestForRuns");
    let signature = &tauri[signature_start..];
    let signature = &signature[..signature.find("}) =>").expect("request type ends")];
    let ts: HashSet<String> = ts_union_members(&format!("{signature};"), "files")
        .expect("the request must carry a files union")
        .into_iter()
        .collect();
    assert!(
        rust.len() >= 2,
        "parsed only {rust:?}; RunFiles' shape changed"
    );
    assert_eq!(
        ts, rust,
        "artifactVersionLatestForRuns' files union in lib/tauri.ts and RunFiles in \
         storage/artifact_versions.rs disagree; serde rejects the value one side lacks."
    );
}

/// The body of one command handler in the Playwright Tauri mock: up to the
/// first line that closes a top-level handler, `  },` for a block or an
/// object, `  ],` for a handler that returns an array literal.
fn mock_handler(mock: &str, command: &str) -> String {
    let start = mock
        .find(&format!("  {command}: ("))
        .unwrap_or_else(|| panic!("tauri-mock.ts has no {command} handler"));
    let body = &mock[start..];
    let end = ["\n  },\n", "\n  ],\n"]
        .iter()
        .filter_map(|close| body[1..].find(close))
        .min()
        .unwrap_or_else(|| panic!("{command} handler must close"));
    body[..end + 1].to_string()
}

/// REBUILD CONSENT WIRE LOCK — when a spreadsheet export would drop parts of
/// the user's workbook, the host answers with a `RebuildConsent` instead of a
/// file and the confirm dialog reads its fields. The TypeScript types and the
/// e2e mock the dialog's spec runs against must carry exactly what the Rust
/// structs send, or the dialog is tested against an answer the host never
/// gives.
#[test]
fn rebuild_consent_fields_agree_across_the_boundary() {
    let camel = |fields: Vec<String>| -> HashSet<String> {
        fields.iter().map(|field| camel_case(field)).collect()
    };
    let consent = camel(struct_fields(
        &read("src/spreadsheet/export.rs"),
        "RebuildConsent",
    ));
    let response = camel(struct_fields(
        &read("src/artifact_export.rs"),
        "ArtifactModeExportResponse",
    ));
    assert!(
        consent.len() >= 3 && response.contains("rebuildConsent"),
        "parsed {consent:?} / {response:?}; the structs changed shape"
    );
    let ipc = read("../src/lib/ipc/artifacts.ts");
    for (name, rust) in [
        ("RebuildConsent", &consent),
        ("ArtifactModeExportResponse", &response),
    ] {
        let ts: HashSet<String> = ts_interface_fields(&ipc, name).into_iter().collect();
        assert_eq!(
            &ts, rust,
            "{name}: TypeScript fields differ from the Rust struct"
        );
    }
    let mock = mock_handler(
        &read("../e2e/support/tauri-mock.ts"),
        "artifact_mode_export",
    );
    for field in consent.iter().chain(&response) {
        assert!(
            mock.lines().map(str::trim).any(|line| {
                line.starts_with(&format!("{field}:")) || line == format!("{field},")
            }),
            "the e2e artifact_mode_export mock never sends `{field}`:\n{mock}"
        );
    }
}

/// ENSURE THREAD MOCK LOCK — the e2e mock of `conversation_ensure_thread`
/// claims to mirror the store: an existing thread keeps its mode and title
/// (restoring a task is a read), and only a new thread adopts the requested
/// mode. The mode restore every Workroom e2e exercises is only as honest as
/// that claim, so the store's behaviour and the mock's source are read here.
#[test]
fn e2e_ensure_thread_mock_follows_the_store() {
    use glasswork_lib::conversation::store::{ensure_thread, EnsureThreadInput};
    let _ = glasswork_lib::storage::db::init_with_connection(
        rusqlite::Connection::open_in_memory().expect("open db"),
    );
    let ensure = |mode: &str, title: Option<&str>| {
        ensure_thread(EnsureThreadInput {
            id: "contract-lock-thread".to_string(),
            project_id: None,
            title: title.map(str::to_string),
            mode: Some(mode.to_string()),
        })
        .expect("ensure thread")
    };
    let created = ensure("code", Some("Lock task"));
    assert_eq!(
        created.mode, "code",
        "a new thread adopts the requested mode"
    );
    let restored = ensure("work", None);
    assert_eq!(restored.mode, "code", "an existing thread keeps its mode");
    assert_eq!(
        restored.title, "Lock task",
        "no title given keeps the title"
    );
    assert_eq!(
        restored.updated_at, created.updated_at,
        "a restore is a read"
    );

    let handler = mock_handler(
        &read("../e2e/support/tauri-mock.ts"),
        "conversation_ensure_thread",
    );
    assert!(
        handler.contains("if (existing) {") && handler.contains("return existing;"),
        "the mock must hand an existing thread back as it is:\n{handler}"
    );
    assert!(
        !handler.contains("existing.mode ="),
        "the mock must never overwrite an existing thread's mode:\n{handler}"
    );
}

/// ARTIFACT VERSION MOCK LOCK — the e2e mock's saved-file rows feed the chip
/// row the same way the Rust records do; a field the mock left out would be
/// a field no e2e could ever see used.
#[test]
fn e2e_artifact_version_mock_carries_every_record_field() {
    let rust = struct_fields(
        &read("src/storage/artifact_versions.rs"),
        "ArtifactVersionRecord",
    );
    let mock = read("../e2e/support/tauri-mock.ts");
    let start = mock
        .find("__TAURI_MOCK_RECORD_ARTIFACT_VERSION__ = (")
        .expect("tauri-mock.ts records artifact versions");
    let builder = &mock[start..];
    let builder = &builder[builder.find("const record = {").expect("record literal")..];
    let builder = &builder[..builder.find("};").expect("record closes")];
    assert!(
        rust.len() > 10,
        "parsed only {rust:?}; the struct shape changed"
    );
    for field in rust.iter().map(|field| camel_case(field)) {
        assert!(
            [":", ","]
                .iter()
                .any(|end| builder.contains(&format!("\n        {field}{end}"))),
            "the mock's artifact version record lacks `{field}`:\n{builder}"
        );
    }
}

/// ROUTINES AVAILABILITY LOCK — the Routines scheduler is a Rust background
/// task and the Routines UI is gated by a TypeScript constant. When only the
/// frontend knew the flag, turning the UI off hid the dialog while the
/// scheduler kept firing saved routines as real agent runs: unattended work
/// with no way to see or stop it. Flip both together.
#[test]
fn the_routines_scheduler_ships_exactly_when_its_ui_does() {
    let availability = read("../src/lib/productAvailability.ts");
    let routines = read("src/routines.rs");

    let ui = availability
        .lines()
        .find_map(|line| line.trim().strip_prefix("routinesUi:"))
        .map(|value| value.trim().trim_end_matches(',').to_string())
        .expect("productAvailability.ts must declare routinesUi");
    let scheduler = routines
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("pub(crate) const ROUTINES_ENABLED: bool =")
        })
        .map(|value| value.trim().trim_end_matches(';').to_string())
        .expect("routines.rs must declare ROUTINES_ENABLED");

    assert_eq!(
        ui, scheduler,
        "productAvailability.ts says routinesUi = {ui} but routines.rs says ROUTINES_ENABLED = \
         {scheduler}. A scheduler running behind a hidden dialog is automation nobody can stop."
    );
}

/// ACCOUNT AVAILABILITY LOCK — the sign-in UI is gated by a TypeScript
/// constant, but the account token lives in the keychain and Rust reads it.
/// When only the frontend knew the flag, hiding sign-in left a token an
/// earlier build saved in use: a stored GlassWork Pro default kept sending
/// chats and Grounded Research answers through the account service. Flip
/// both together.
#[test]
fn the_account_token_is_read_exactly_when_sign_in_ships() {
    let availability = read("../src/lib/productAvailability.ts");
    let cloud = read("src/commands/cloud.rs");

    let ui = availability
        .lines()
        .find_map(|line| line.trim().strip_prefix("cloudAccountUi:"))
        .map(|value| value.trim().trim_end_matches(',').to_string())
        .expect("productAvailability.ts must declare cloudAccountUi");
    let service = cloud
        .lines()
        .find_map(|line| {
            line.trim()
                .strip_prefix("pub(crate) const ACCOUNT_SERVICE_ENABLED: bool =")
        })
        .map(|value| value.trim().trim_end_matches(';').to_string())
        .expect("commands/cloud.rs must declare ACCOUNT_SERVICE_ENABLED");

    assert_eq!(
        ui, service,
        "productAvailability.ts says cloudAccountUi = {ui} but commands/cloud.rs says \
         ACCOUNT_SERVICE_ENABLED = {service}. A token used behind a hidden sign-in spends \
         credits nobody can see."
    );

    // Every reader of the token goes through the gate: only cloud.rs may
    // name its keychain entry.
    fn readers(dir: &Path, out: &mut Vec<String>) {
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                readers(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs")
                && !path.ends_with("commands/cloud.rs")
                && fs::read_to_string(&path)
                    .unwrap_or_default()
                    .contains("\"glasswork_cloud_token\"")
            {
                out.push(path.display().to_string());
            }
        }
    }
    let mut offenders = Vec::new();
    readers(&crate_root().join("src"), &mut offenders);
    assert!(
        offenders.is_empty(),
        "these files read the account token themselves; call cloud::stored_account_token: \
         {offenders:?}"
    );
}

/// STOP CLASSIFICATION LOCK — nothing may recognise a cancellation by reading
/// its message.
///
/// `"Run stopped by user"` is produced in exactly one place
/// (`SimpleLoop::emit_user_stop`). It used to be the actual cross-boundary
/// protocol: the loop re-read its own sentence, the Tauri host grepped it to
/// choose a ledger status, and the Grounded Research path ran
/// `/stopped by user/i` over it — so rewording it would silently reclassify
/// every user stop as a failure with nothing failing. The typed replacements
/// are `RunOutcome::error_code` in Rust and `errorCode` on `agent:error` in
/// TypeScript, read through `isUserStopError`.
///
/// Producing the sentence for DISPLAY is fine. Matching on it is not.
#[test]
fn nothing_classifies_a_stop_by_matching_its_message() {
    let matchers = ["stopped by user", "Run stopped by user"];
    let mut offenders: Vec<String> = Vec::new();

    for (path, text) in prose_sources() {
        // The lock's own explanation, and the one function allowed to produce
        // the sentence, are not matchers.
        if path.ends_with("contract_locks.rs") || path.ends_with("threadRuntime.ts") {
            continue;
        }
        for (number, line) in text.lines().enumerate() {
            let lower = line.to_ascii_lowercase();
            if !matchers
                .iter()
                .any(|needle| lower.contains(&needle.to_ascii_lowercase()))
            {
                continue;
            }
            // A comparison, not an assignment: these are the shapes that read
            // the sentence to make a decision.
            let is_match = lower.contains(".contains(")
                || lower.contains(".includes(")
                || lower.contains(".test(")
                || lower.contains("starts_with")
                || lower.contains("startswith")
                || lower.contains("=~")
                || lower.contains("/stopped by user");
            let is_comment = lower.trim_start().starts_with("//")
                || lower.trim_start().starts_with("///")
                || lower.trim_start().starts_with('*');
            if is_match && !is_comment {
                offenders.push(format!("{path}:{}  {}", number + 1, line.trim()));
            }
        }
    }

    assert!(
        offenders.is_empty(),
        "a cancellation is classified by `RunOutcome::error_code` / the `errorCode` on \
         `agent:error`, never by matching the message. Read the code, not the prose:\n  - {}",
        offenders.join("\n  - ")
    );
}

/// The SDK ships its own corpus so a relocated package needs no host source.
/// Both copies must hold the same corpus files, byte for byte, including
/// native Word saves: a file in only one copy fails as surely as drift.
#[test]
fn independent_docx_corpus_matches_host_corpus() {
    /// The host's gitignored confidential corpus and Python's caches are
    /// not corpus files.
    const NOT_CORPUS: [&str; 2] = ["private", "__pycache__"];
    fn corpus_files(root: &Path, dir: &Path, files: &mut Vec<PathBuf>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                if !NOT_CORPUS.iter().any(|name| path.ends_with(name)) {
                    corpus_files(root, &path, files);
                }
            } else if matches!(
                path.extension().and_then(|value| value.to_str()),
                Some("docx" | "docm" | "json" | "py" | "md")
            ) {
                files.push(path.strip_prefix(root).unwrap().to_path_buf());
            }
        }
    }
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let host = manifest.join("fixtures/docx");
    let sdk = manifest.join("../../../packages/glassdocx/crates/glassdocx-core/fixtures/docx");
    let listed = |root: &Path| {
        let mut files = Vec::new();
        corpus_files(root, root, &mut files);
        files.sort();
        files
    };
    let (host_files, sdk_files) = (listed(&host), listed(&sdk));
    let only_host: Vec<_> = host_files
        .iter()
        .filter(|f| !sdk_files.contains(f))
        .collect();
    let only_sdk: Vec<_> = sdk_files
        .iter()
        .filter(|f| !host_files.contains(f))
        .collect();
    assert!(
        only_host.is_empty() && only_sdk.is_empty(),
        "SDK corpus drift: only in the host copy {only_host:?}, only in the SDK copy {only_sdk:?}"
    );
    for file in &host_files {
        assert!(
            fs::read(host.join(file)).unwrap() == fs::read(sdk.join(file)).unwrap(),
            "SDK corpus drift: {}",
            file.display()
        );
    }
}

/// PDF CORPUS COPY LOCK — the GlassPDF SDK owns the PDF corpus
/// (`packages/glasspdf/crates/glasspdf-core/fixtures/pdf`); GlassWork's
/// tests read a copy of its `generated/`, `real/` and `one-off/` here. Both
/// directories must hold the same `.pdf` and `.json` files, byte for byte,
/// in both directions: a probe regenerated on one side only, or added to
/// one side only, fails here.
#[test]
fn independent_pdf_corpus_matches_host_corpus() {
    fn corpus(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("read {}: {error}", dir.display()))
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                matches!(
                    path.extension().and_then(|value| value.to_str()),
                    Some("pdf" | "json")
                )
            })
            .map(|path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, fs::read(&path).unwrap())
            })
            .collect()
    }
    let host = crate_root().join("fixtures/pdf");
    let sdk = crate_root().join("../../../packages/glasspdf/crates/glasspdf-core/fixtures/pdf");
    // Each directory's floor: a copy that lost its files fails here too.
    for (dir, floor) in [("generated", 20), ("real", 1), ("one-off", 3)] {
        let (host_files, sdk_files) = (corpus(&host.join(dir)), corpus(&sdk.join(dir)));
        assert!(
            host_files.len() >= floor,
            "the host's {dir}/ looks empty: {:?}",
            host_files.keys().collect::<Vec<_>>()
        );
        let names = |files: &std::collections::BTreeMap<String, Vec<u8>>| {
            files.keys().cloned().collect::<Vec<_>>()
        };
        assert_eq!(
            names(&host_files),
            names(&sdk_files),
            "fixtures/pdf/{dir}/ lists different files in GlassWork and the GlassPDF SDK"
        );
        for (name, bytes) in &host_files {
            assert!(
                &sdk_files[name] == bytes,
                "SDK corpus drift: fixtures/pdf/{dir}/{name} differs between GlassWork and the \
                 GlassPDF SDK; regenerate both with the SDK's generate.py (one-off/: make.py)"
            );
        }
    }
}

/// The `path` of `pdfium-render` in `[patch.crates-io]` of the manifest at
/// `manifest`, resolved against the manifest's directory.
fn pdfium_render_patch(manifest: &Path) -> PathBuf {
    let text = fs::read_to_string(manifest)
        .unwrap_or_else(|error| panic!("read {}: {error}", manifest.display()));
    let patch = text
        .split_once("\n[patch.crates-io]\n")
        .unwrap_or_else(|| panic!("{} has no [patch.crates-io]", manifest.display()))
        .1;
    let patch = patch.split("\n[").next().unwrap();
    let line = patch
        .lines()
        .find(|line| line.starts_with("pdfium-render"))
        .unwrap_or_else(|| panic!("{} patches no pdfium-render", manifest.display()));
    let path = line
        .split_once("path = \"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .unwrap_or_else(|| panic!("no path in `{line}`"))
        .0;
    manifest.parent().unwrap().join(path)
}

/// SINGLE-FORK LOCK — a `[patch]` applies only in the workspace that
/// declares it, so each workspace that links glasspdf-core patches
/// pdfium-render: GlassWork, the GlassPDF workspace, the SDK's clean-room
/// consumer and its latency bench. All four must name the one fork in
/// `packages/glasspdf/vendor/pdfium-render`; two directories would let the
/// checkbox click path, the annotation close fix and the rest diverge
/// silently between the SDK's tests, the app that ships, the consumer
/// that proves the SDK works relocated and the bench that times it.
#[test]
fn pdfium_render_patch_points_at_one_fork() {
    let root = crate_root();
    let fork = root
        .join("../../../packages/glasspdf/vendor/pdfium-render")
        .canonicalize()
        .expect("the pdfium-render fork");
    for manifest in [
        root.join("Cargo.toml"),
        root.join("../../../packages/glasspdf/Cargo.toml"),
        root.join("../../../packages/glasspdf/examples/consumer/Cargo.toml"),
        root.join("../../../packages/glasspdf/bench/Cargo.toml"),
    ] {
        let patched = pdfium_render_patch(&manifest);
        let patched = patched.canonicalize().unwrap_or_else(|error| {
            panic!(
                "{} patches pdfium-render to {}, which does not resolve: {error}",
                manifest.display(),
                patched.display()
            )
        });
        assert_eq!(
            patched,
            fork,
            "{} patches pdfium-render somewhere other than the GlassPDF fork",
            manifest.display()
        );
    }
    let fork_manifest = fs::read_to_string(fork.join("Cargo.toml")).unwrap();
    assert!(
        fork_manifest.contains("name = \"pdfium-render\"")
            && fork_manifest.contains("version = \"0.9.1\""),
        "the fork directory is not pdfium-render 0.9.1"
    );
}

/// The names of `package`'s dependencies in a Cargo.lock, which lists
/// normal, dev, build and target-specific dependencies alike, by crate
/// name however the manifest spelled or renamed them. The version suffix
/// Cargo adds when two versions coexist is dropped.
fn locked_dependencies(lock: &str, package: &str) -> Vec<String> {
    let header = format!("name = \"{package}\"\n");
    let entry = lock
        .split("[[package]]\n")
        .find(|entry| entry.starts_with(&header))
        .unwrap_or_else(|| panic!("Cargo.lock has no package {package}"));
    let Some((_, list)) = entry.split_once("dependencies = [\n") else {
        return Vec::new();
    };
    list.split("\n]")
        .next()
        .unwrap()
        .lines()
        .map(|line| {
            let name = line.trim().trim_end_matches(',').trim_matches('"');
            name.split(' ').next().unwrap().to_string()
        })
        .collect()
}

/// PDFium belongs to glasspdf-core (decision 8): it owns the one binding
/// and the one lock every call takes. In GlassWork's resolved graph
/// (Cargo.lock) pdfium-render is a dependency of glasspdf-core and never of
/// GlassWork itself, however a manifest might name it (renamed, as a
/// `[dependencies.pdfium-render]` table, target-specific or dev-only), so
/// no host file can compile a pdfium-render path, bind a second library or
/// read a PDF around the core's lock. GlassWork's manifest names the fork
/// only in its `[patch]` (pdfium_render_patch_points_at_one_fork). This
/// replaced the core's source lock over host files when the core left the
/// desktop crate.
#[test]
fn only_glasspdf_core_depends_on_pdfium_render() {
    let lock = read("Cargo.lock");
    let host = locked_dependencies(&lock, "glasswork");
    assert!(
        host.iter().any(|name| name == "glasspdf-core"),
        "GlassWork must read PDFs through glasspdf-core: {host:?}"
    );
    assert!(
        !host.iter().any(|name| name == "pdfium-render"),
        "GlassWork depends on pdfium-render directly; only glasspdf-core may"
    );
    assert!(
        locked_dependencies(&lock, "glasspdf-core")
            .iter()
            .any(|name| name == "pdfium-render"),
        "glasspdf-core must depend on pdfium-render itself"
    );
}

/// glasspdf-core's `test-support` feature hands out the process's one
/// PDFium lock (`glasspdf_core::testing::operation_guard`), which no
/// production caller may hold (decision 8). GlassWork enables it for its
/// tests only: `test-support` appears in the manifest only under a
/// dev-dependencies table, never in `[dependencies]`, a target table, a
/// `[dependencies.glasspdf-core]` table or `[features]`. (Resolver 2, the
/// 2021 edition's, keeps a dev-dependency's features out of release
/// builds.)
#[test]
fn glasspdf_test_support_is_enabled_for_tests_only() {
    let manifest = read("Cargo.toml");
    let mut section = "";
    let mut outside_dev = Vec::new();
    let mut in_dev = 0;
    for line in manifest.lines() {
        let line = line.trim_start();
        if line.starts_with('[') {
            section = line;
        } else if !line.starts_with('#') && line.contains("test-support") {
            if section.contains("dev-dependencies") {
                in_dev += 1;
            } else {
                outside_dev.push(section);
            }
        }
    }
    assert!(
        outside_dev.is_empty(),
        "glasspdf-core's test-support is enabled outside dev-dependencies in {outside_dev:?}"
    );
    assert_eq!(
        in_dev, 1,
        "GlassWork's tests enable test-support in exactly one dev-dependencies entry"
    );
}

/// SERVICE USAGE LOCK: provider receipts remain a separate typed live/replay
/// contract, including every nullable token/cost field instead of assumed zero.
#[test]
fn service_usage_fields_are_carried_to_the_frontend() {
    let backend = read("src/agent/service_usage.rs");
    let fields = backend
        .split("pub struct ServiceUsage {")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    let frontend = read("../src/stores/agent/types.ts");
    let shape = frontend
        .split("export interface ServiceUsage {")
        .nth(1)
        .unwrap()
        .split("\n}")
        .next()
        .unwrap();
    let mut count = 0;
    for line in fields.lines() {
        let Some(field) = line
            .trim()
            .strip_prefix("pub ")
            .and_then(|s| s.split(':').next())
        else {
            continue;
        };
        let mut parts = field.split('_');
        let mut camel = parts.next().unwrap().to_string();
        for part in parts {
            let mut chars = part.chars();
            if let Some(first) = chars.next() {
                camel.extend(first.to_uppercase());
            }
            camel.extend(chars);
        }
        assert!(
            shape.contains(&format!("{camel}:")) || shape.contains(&format!("{camel}?:")),
            "ServiceUsage field {field} lost in frontend"
        );
        count += 1;
    }
    assert!(count >= 14, "service receipt extraction drifted");
    let listener = read("../src/stores/agent/events.ts");
    assert!(listener.contains("'agent:service_usage'"));
    assert!(listener.contains("serviceUsage: payload.usage"));
    let presentation = read("../src/lib/workroom/runEventPresentation.ts");
    assert!(presentation.contains("event.eventType === 'service_usage'"));
    assert!(presentation.contains("case 'service_usage':"));
}

/// SERVICE USAGE STATUS LOCK: the frontend `usageStatus` union names exactly
/// the wire values of the Rust enum, derived from its variants and its serde
/// rename rule — a status added on one side only fails here.
#[test]
fn service_usage_status_values_match_the_frontend_union() {
    let backend = read("src/agent/service_usage.rs");
    let (attributes, body) = backend
        .split_once("pub enum ServiceUsageStatus {")
        .expect("ServiceUsageStatus enum moved");
    let rename = attributes
        .lines()
        .rev()
        .take_while(|line| line.trim_start().starts_with("#["))
        .find(|line| line.contains("rename_all"))
        .expect("ServiceUsageStatus lost its serde rename rule");
    assert!(
        rename.contains("rename_all = \"camelCase\""),
        "update this lock for the new wire rule: {rename}"
    );
    let mut rust = HashSet::new();
    for line in body.split('}').next().unwrap().lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("//") {
            continue;
        }
        assert!(
            !line.starts_with("#["),
            "per-variant attributes need this lock updated: {line}"
        );
        let variant = line.trim_end_matches(',');
        let mut chars = variant.chars();
        let first = chars.next().unwrap().to_ascii_lowercase();
        rust.insert(format!("{first}{}", chars.as_str()));
    }
    let frontend = read("../src/stores/agent/types.ts");
    let union = frontend
        .split("export interface ServiceUsage {")
        .nth(1)
        .and_then(|shape| shape.split("usageStatus:").nth(1))
        .and_then(|rest| rest.split(';').next())
        .expect("ServiceUsage.usageStatus union moved");
    let typescript: HashSet<String> = union
        .split('|')
        .map(|value| value.trim().trim_matches('\'').to_string())
        .collect();
    assert!(rust.len() >= 3, "status extraction drifted: {rust:?}");
    assert_eq!(rust, typescript);
}

#[test]
fn docx_anchor_fields_include_the_text_version_and_revision_on_both_sides() {
    let rust = read("../../../packages/glassdocx/crates/glassdocx-core/src/glass_docx/mod.rs");
    let wire = read("../src/lib/ipc/glassDocx.ts");
    assert_eq!(
        struct_fields(&rust, "DocxAnchor"),
        ts_interface_fields(&wire, "WireDocxAnchor")
    );
    let service = read("../src/lib/services/glassDocxService.ts");
    assert!(service.contains("textVersion: anchor.text_version"));
    assert!(service.contains("wire.text_version = anchor.textVersion"));
    assert!(service.contains("revision: anchor.revision"));
    assert!(service.contains("wire.revision = anchor.revision"));
}

/// FILE SANDBOX DOC LOCK — `docs/configuration.md` enumerates the three
/// blocklist constants (`security/sandbox.rs`) in full and tells users the
/// list is complete, so a change on one side must change the other. The two
/// "File Access" bullet lines below are contract-bound: the credential
/// folders line names exactly `DIR_BLOCKLIST`, and the key/secret files
/// line names exactly `FILE_BLOCKLIST` plus every `EXT_BLOCKLIST` extension
/// as `.<ext>`. Keep both anchor phrases if you reword the section.
#[test]
fn configuration_docs_name_every_file_sandbox_blocklist_entry() {
    let sandbox = read("src/security/sandbox.rs");
    let docs = read("../../../docs/configuration.md");

    // The quoted entries of `const <name>: &[&str] = &[ … ];`.
    let const_entries = |name: &str| -> HashSet<String> {
        let interior = sandbox
            .split(&format!("const {name}: &[&str] = &["))
            .nth(1)
            .unwrap_or_else(|| panic!("{name} is defined as a &[&str]"))
            .split(']')
            .next()
            .expect("array has a closing bracket");
        interior
            .split('"')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    };

    // The backticked tokens of the one bullet line holding `anchor`.
    let doc_backticks = |anchor: &str| -> HashSet<String> {
        let line = docs
            .lines()
            .find(|line| line.contains(anchor))
            .unwrap_or_else(|| panic!("configuration.md has a bullet naming {anchor:?}"));
        line.split('`')
            .skip(1)
            .step_by(2)
            .map(str::to_string)
            .collect()
    };

    assert_eq!(
        doc_backticks("Credential folders in your home directory"),
        const_entries("DIR_BLOCKLIST"),
        "the credential-folders bullet in docs/configuration.md must name exactly DIR_BLOCKLIST"
    );

    let mut files = const_entries("FILE_BLOCKLIST");
    for ext in const_entries("EXT_BLOCKLIST") {
        files.insert(format!(".{ext}"));
    }
    assert_eq!(
        doc_backticks("Key and secret files anywhere"),
        files,
        "the key/secret-files bullet in docs/configuration.md must name exactly \
         FILE_BLOCKLIST plus each EXT_BLOCKLIST extension as .<ext>"
    );
}

/// Every path `git ls-files` lists, relative to the repository root.
fn tracked_paths() -> Vec<String> {
    let listed = std::process::Command::new("git")
        .args(["ls-files", "-z"])
        .current_dir(crate_root().join("../../.."))
        .output()
        .expect("git runs in the checkout");
    assert!(
        listed.status.success(),
        "git ls-files failed: {}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let paths: Vec<String> = listed
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8(path.to_vec()).expect("tracked paths are UTF-8"))
        .collect();
    assert!(
        paths.len() > 1000,
        "git ls-files listed only {}",
        paths.len()
    );
    paths
}

/// Whether an exemption list names `path`; a trailing `/` exempts
/// everything under it. Each entry carries why it is exempt.
fn is_exempt(path: &str, exempt: &[(&str, &str)]) -> bool {
    exempt.iter().any(|(exempt, _why)| {
        if exempt.ends_with('/') {
            path.starts_with(exempt)
        } else {
            path == *exempt
        }
    })
}

/// A tracked file's bytes, or `None` when it is deleted in the working tree
/// and not yet staged: it then cites nothing.
fn tracked_bytes(path: &str) -> Option<Vec<u8>> {
    match fs::read(crate_root().join("../../..").join(path)) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("could not read {path}: {error}"),
    }
}

/// How a tracked file can cite the gitignored local evidence directory: by
/// its path from the repository root, or by a relative path that resolves
/// there from the citing file's own directory (`testing/x.md` written in a
/// file under `docs/`).
struct LocalEvidenceCitation {
    spelled: regex::bytes::Regex,
    relative: regex::bytes::Regex,
}

impl LocalEvidenceCitation {
    // Spelled in two parts so this file does not cite what it forbids.
    const DIR: &'static str = concat!("docs/", "testing");

    fn new() -> Self {
        Self {
            // The name with more letters after it is another name; followed
            // by `/`, a quote, punctuation or the end of the file, it is a
            // citation.
            spelled: regex::bytes::Regex::new(&format!(
                "{}(?:[^A-Za-z0-9_-]|$)",
                regex::escape(Self::DIR)
            ))
            .unwrap(),
            // `testing/` as a path's first named component, after any `./`
            // and `../` steps.
            relative: regex::bytes::Regex::new(r"(?:^|[^A-Za-z0-9_/.-])((?:\.\.?/)*)testing/")
                .unwrap(),
        }
    }

    fn cited_by(&self, path: &str, bytes: &[u8]) -> bool {
        if self.spelled.is_match(bytes) {
            return true;
        }
        self.relative.captures_iter(bytes).any(|found| {
            let mut dir: Vec<&str> = path.split('/').collect();
            dir.pop();
            for step in found[1].split(|byte| *byte == b'/') {
                match step {
                    b"" | b"." => {}
                    b".." if dir.pop().is_some() => {}
                    // Above the repository root: not this directory.
                    _ => return false,
                }
            }
            dir.push("testing");
            dir.join("/") == Self::DIR
        })
    }
}

/// LOCAL EVIDENCE LOCK — test evidence and protocols stay local: the
/// directory is gitignored (`.gitignore`), so a tracked file that cites a
/// path in it points at nothing in a fresh checkout. Cite the test or e2e
/// spec that proves a claim, state the fact inline, or keep the record a
/// doc quotes beside it (`packages/glasspdf/docs/evidence/`,
/// `packages/glassslides/docs/evidence/`).
#[test]
fn no_tracked_file_cites_the_local_test_evidence_directory() {
    const EXEMPT: [(&str, &str); 3] = [
        (".gitignore", "it ignores the directory"),
        ("plans/", "gitignored planning notes about future work"),
        (
            "apps/desktop/src-tauri/evals/gr_semantic_retrieval.json",
            "a frozen corpus: its provenance names each captured source path \
             at `capturedSourceCommit`, where the path exists",
        ),
    ];
    let citation = LocalEvidenceCitation::new();
    // The matcher itself: each spelling a citation takes, and what is not one.
    let dir = LocalEvidenceCitation::DIR;
    for (path, text, cites) in [
        ("README.md", format!("see {dir}/evidence/x.md"), true),
        ("README.md", format!("`{dir}`"), true),
        ("README.md", dir.to_string(), true),
        (
            "docs/faq.md",
            "[record](testing/evidence/x.md)".into(),
            true,
        ),
        ("docs/faq.md", "[record](./testing/x.md)".into(), true),
        ("docs/sub/a.md", "`../testing/code-eval.md`".into(), true),
        ("README.md", format!("{dir}-notes.md"), false),
        ("docs/faq.md", "`../testing/code-eval.md`".into(), false),
        ("apps/x.md", "excluded testing/local".into(), false),
        (
            "docs/faq.md",
            "unit-testing/ and docs-testing/".into(),
            false,
        ),
    ] {
        assert_eq!(
            citation.cited_by(path, text.as_bytes()),
            cites,
            "{path}: {text}"
        );
    }
    let mut citing = Vec::new();
    for path in tracked_paths() {
        if is_exempt(&path, &EXEMPT) {
            continue;
        }
        if let Some(bytes) = tracked_bytes(&path) {
            if citation.cited_by(&path, &bytes) {
                citing.push(path);
            }
        }
    }
    assert!(
        citing.is_empty(),
        "these tracked files cite {dir}/, which is gitignored: {citing:#?}"
    );
}

/// RUN RECORD LOCK — a GlassWork run record is named for its date and slice
/// (`2026-09-28-pdf-05-hostile-input.json`). Most stay local; the few a doc
/// quotes are kept beside it. A tracked file that names a record nobody
/// tracks points at nothing, whatever directory it spells or leaves out, so
/// every record name a tracked file mentions must be a tracked file's name.
#[test]
fn every_run_record_a_tracked_file_names_is_tracked() {
    const EXEMPT: [(&str, &str); 3] = [
        ("plans/", "gitignored planning notes about future work"),
        (
            "apps/desktop/src-tauri/evals/gr_semantic_retrieval.json",
            "a frozen corpus: its provenance names each captured source path \
             at `capturedSourceCommit`, where the path exists",
        ),
        (
            "packages/glassslides/scripts/test_interop_check.py",
            "a test that has interop-check.py write a record under a made-up \
             date into a temporary directory",
        ),
    ];
    let record = regex::bytes::Regex::new(
        r"(?-u:\b)[0-9]{4}-[0-9]{2}-[0-9]{2}-[A-Za-z0-9._-]+\.(?:md|json|py|sh|swift)(?-u:\b)",
    )
    .unwrap();
    // The matcher itself, on names built at run time so this file names
    // no record.
    const DATE: &str = "2026-09-28";
    for (text, name) in [
        (
            format!("`{DATE}-pdf-05.json`"),
            Some(format!("{DATE}-pdf-05.json")),
        ),
        (
            format!("docs/evidence/{DATE}-a.md."),
            Some(format!("{DATE}-a.md")),
        ),
        (
            format!("run {DATE}-compare.py"),
            Some(format!("{DATE}-compare.py")),
        ),
        (format!("{DATE}-open-followups/{{run.sh}}"), None),
        (format!("{DATE}-notes.mdx"), None),
        (DATE.to_string(), None),
    ] {
        assert_eq!(
            record.find(text.as_bytes()).map(|found| found.as_bytes()),
            name.as_deref().map(str::as_bytes),
            "{text}"
        );
    }
    let paths = tracked_paths();
    let names: HashSet<&str> = paths
        .iter()
        .map(|path| path.rsplit('/').next().unwrap())
        .collect();
    let mut dangling = Vec::new();
    for path in &paths {
        if is_exempt(path, &EXEMPT) {
            continue;
        }
        let Some(bytes) = tracked_bytes(path) else {
            continue;
        };
        for found in record.find_iter(&bytes) {
            let name = String::from_utf8_lossy(found.as_bytes());
            if !names.contains(name.as_ref()) {
                dangling.push(format!("{path} names {name}"));
            }
        }
    }
    dangling.sort();
    dangling.dedup();
    assert!(
        dangling.is_empty(),
        "these run records are named but not tracked; cite the test that proves \
         the claim, state it inline, or keep the record beside the doc that \
         quotes it: {dangling:#?}"
    );
}

/// PDF EVIDENCE LOCK — the GlassPDF docs quote a few GlassWork run records,
/// kept as excerpts in `packages/glasspdf/docs/evidence/`. Every record a
/// doc names is there, and every record there is named by a doc: one no doc
/// quotes is evidence that should have stayed local.
#[test]
fn glasspdf_docs_name_exactly_the_run_records_kept_beside_them() {
    let docs = crate_root().join("../../../packages/glasspdf/docs");
    let files_in = |dir: &Path, extension: Option<&str>| -> Vec<(String, PathBuf)> {
        let mut files: Vec<_> = fs::read_dir(dir)
            .unwrap_or_else(|error| panic!("could not list {}: {error}", dir.display()))
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .filter(|path| extension.is_none_or(|ext| path.extension().is_some_and(|e| e == ext)))
            .map(|path| {
                (
                    path.file_name().unwrap().to_string_lossy().into_owned(),
                    path,
                )
            })
            .collect();
        files.sort();
        files
    };
    let kept: HashSet<String> = files_in(&docs.join("evidence"), None)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    // A doc names a record relative to docs/ (`evidence/<file>`, `./evidence/`)
    // or from the workspace (`docs/evidence/<file>`).
    let named =
        regex::Regex::new(r"(?:^|[^\w.-])(?:docs/|\./)?evidence/([A-Za-z0-9._-]+\.(?:md|json))")
            .unwrap();
    for (text, name) in [
        ("[pdf-05 record](evidence/a.json)", "a.json"),
        ("`docs/evidence/b.md`", "b.md"),
        ("[here](./evidence/c.md)", "c.md"),
    ] {
        assert_eq!(
            named.captures(text).map(|found| found[1].to_string()),
            Some(name.to_string()),
            "{text}"
        );
    }
    let mut cited = HashSet::new();
    for (name, path) in files_in(&docs, Some("md")) {
        let text = fs::read_to_string(&path).unwrap();
        for found in named.captures_iter(&text) {
            assert!(
                kept.contains(&found[1]),
                "{name} names evidence/{}, which is not in packages/glasspdf/docs/evidence/",
                &found[1]
            );
            cited.insert(found[1].to_string());
        }
    }
    let uncited: Vec<_> = kept.difference(&cited).collect();
    assert!(
        uncited.is_empty(),
        "no GlassPDF doc names these kept records, so they should stay local: {uncited:?}"
    );
    assert!(kept.len() >= 9, "only {} records kept", kept.len());
}

/// CHATGPT PLAN LOCK: the window picks the plan's picker group, setup message
/// and limit buttons by the provider id and the stop code, and reads the
/// sign-in's status by field name. A drifted id would show the plan as an API
/// key provider; a drifted code would end a run at the limit with no way on.
#[test]
fn the_chatgpt_plan_agrees_across_the_boundary() {
    let host = read("src/chatgpt/mod.rs");
    let window = read("../src/lib/chatgptPlan.ts");
    let id = host
        .split_once("pub(crate) const PROVIDER_ID: &str = \"")
        .and_then(|(_, rest)| rest.split('"').next())
        .expect("chatgpt/mod.rs declares PROVIDER_ID");
    assert!(
        window.contains(&format!("export const CHATGPT_PROVIDER_ID = '{id}';")),
        "chatgptPlan.ts must name the host's provider id {id:?}"
    );
    let code = glasswork_lib::agent::simple_loop::RunLimit::ChatGptPlan.code();
    assert!(
        window.contains(&format!("export const CHATGPT_LIMIT_CODE = '{code}';")),
        "chatgptPlan.ts must name the host's stop code {code:?}"
    );
    assert!(
        read("../src/lib/runStopReason.ts").contains(&format!("\n  {code}: '")),
        "runStopReason.ts must label {code:?} as a pause, not a failure"
    );

    let session = read("src/chatgpt/session.rs");
    let wire = read("src/chatgpt/wire.rs");
    let ts = read("../src/lib/ipc/chatgpt.ts");
    for (source, name, interface) in [
        (&session, "Status", "ChatGptStatus"),
        (&session, "SignedOut", "ChatGptSignedOut"),
        (&session, "ModelList", "ChatGptModelList"),
        (&wire, "PlanModel", "ChatGptModel"),
    ] {
        let (attributes, _) = source
            .split_once(&format!("struct {name} {{"))
            .unwrap_or_else(|| panic!("{name} must exist"));
        assert!(
            attributes
                .trim_end_matches("pub(crate) ")
                .ends_with("#[serde(rename_all = \"camelCase\")]\n"),
            "{name} must cross as camelCase"
        );
        let rust: BTreeSet<String> = private_struct_fields(source, name)
            .iter()
            .map(|field| camel_case(field.trim_start_matches("pub(crate) ")))
            .collect();
        let window: BTreeSet<String> = ts_interface_fields(&ts, interface).into_iter().collect();
        assert!(!rust.is_empty());
        assert_eq!(rust, window, "{name} and {interface} differ");
    }

    let (_, states) = session
        .split_once("pub(crate) enum SignInState {\n")
        .expect("session.rs declares SignInState");
    let rust: BTreeSet<String> = states
        .split('}')
        .next()
        .unwrap()
        .lines()
        .filter_map(|line| line.trim().strip_suffix(','))
        .map(snake_case)
        .collect();
    let window: BTreeSet<String> = ts_union_members(&ts, "state")
        .expect("ChatGptStatus.state is a union")
        .into_iter()
        .collect();
    assert_eq!(rust, window, "SignInState and ChatGptStatus.state differ");
}

/// OPENROUTER LOCK: the window reads, replaces and removes the key under the
/// provider id the host saves it for.
#[test]
fn connect_openrouter_saves_the_key_the_window_reads() {
    let host = read("src/openrouter.rs");
    let id = host
        .split_once("const PROVIDER_ID: &str = \"")
        .and_then(|(_, rest)| rest.split('"').next())
        .expect("openrouter.rs declares PROVIDER_ID");
    assert!(
        read("../src/lib/openrouter.ts")
            .contains(&format!("export const OPENROUTER_PROVIDER_ID = '{id}';")),
        "openrouter.ts must name the host's provider id {id:?}"
    );
}

/// FIRST-RUN KEY LOCK: the e2e mock's `bypassOnboarding` writes the
/// localStorage key the app's first-run gate reads (`src/lib/firstRun.ts`);
/// drift would open every spec whose mock stores no provider key on the
/// "Connect a model" screen instead of Workroom.
#[test]
fn e2e_first_run_bypass_writes_the_key_the_app_reads() {
    fn quoted_after(source: &str, marker: &str) -> String {
        let at = source
            .find(marker)
            .unwrap_or_else(|| panic!("missing `{marker}`"));
        let rest = &source[at + marker.len()..];
        let start = rest.find('\'').expect("a quoted key") + 1;
        let end = start + rest[start..].find('\'').expect("a closing quote");
        rest[start..end].to_string()
    }
    let app = quoted_after(
        &read("../src/lib/firstRun.ts"),
        "export const FIRST_RUN_KEY =",
    );
    let mock = quoted_after(
        &read("../e2e/support/tauri-mock.ts"),
        "export const FIRST_RUN_STORAGE_KEY =",
    );
    assert_eq!(mock, app);
}

// ---- MODEL NAME LOCK ----

/// Files that may name a model, and why. Everything else asks the catalog.
const MODEL_NAME_EXCEPTIONS: &[(&str, &str)] = &[
    ("eval_budget.rs", "eval runner: pins the model it bills"),
    ("desktop_eval.rs", "eval runner: the models it accepts"),
    (
        "agent/pdf_transcript_cassette.rs",
        "recorded eval transcript",
    ),
    ("agent/code_mode_runner.rs", "eval runner default"),
    ("llm/mod.rs", "eval runner: routes its pinned model"),
    ("p0_safety/", "safety evals name the models they probe"),
    (
        "chatgpt/fake_openai.rs",
        "tests only: the fake plan's model list",
    ),
    (
        "gr/embed.rs",
        "a stored vector space is tied to its embedder",
    ),
    ("storage/gr_eval/", "embedding benchmark"),
];

/// Local names GlassRouter does not describe: the bundled llama.cpp program
/// and the Ollama defaults.
const LOCAL_MODEL_NAMES: &[&str] = &["llama-server", "llama.cpp-", "llama3.1", "gemma4:e4b"];

/// GlassRouter decides what each model is and does. A string literal in
/// shipped Rust or TypeScript that starts a catalog model id ("gpt-5.6",
/// "claude", "kimi-") is a guess that goes stale when a model ships, so the
/// fact belongs in GlassRouter's catalog instead.
#[test]
fn shipped_code_names_no_catalog_model() {
    let catalog: serde_json::Value =
        serde_json::from_str(&read("../src/catalog/model-catalog.v1.json")).unwrap();
    let texts = |value: &serde_json::Value| -> Vec<String> {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|entry| entry.as_str().map(str::to_string))
            .collect()
    };
    let mut providers = HashSet::new();
    for provider in catalog["catalog_providers"].as_array().unwrap() {
        providers.insert(provider["id"].as_str().unwrap().to_string());
        providers.extend(texts(&provider["client_aliases"]));
    }
    // "claude-opus" and "gpt-5.6" are families; "claude" and "gpt" are what a
    // name-guessing rule would match on.
    let first_word = |text: &str| -> String {
        text.rsplit('/')
            .next()
            .unwrap()
            .chars()
            .take_while(char::is_ascii_alphabetic)
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let families: BTreeSet<String> = catalog["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|model| first_word(model["family"].as_str().unwrap()))
        // "text-embedding" would make every "text" a model.
        .filter(|word| word != "text")
        .collect();
    let model_name = regex::Regex::new(r"^([a-z0-9_-]+/)?[a-z]+([0-9.-][a-z0-9.:-]*)?$").unwrap();
    let names_a_model = |literal: &str| {
        let literal = literal.to_ascii_lowercase();
        model_name.is_match(&literal)
            && !providers.contains(&literal)
            && !LOCAL_MODEL_NAMES
                .iter()
                .any(|name| literal.starts_with(name))
            && families.contains(&first_word(&literal))
    };
    assert!(names_a_model("gpt-5.6") && names_a_model("claude") && names_a_model("kimi-"));
    assert!(
        names_a_model("moonshotai/kimi-k3") && !names_a_model("mistral") && !names_a_model("text")
    );

    let literal = regex::Regex::new(r#""([^"\s]+)"|'([^'\s]+)'"#).unwrap();
    let mut found = Vec::new();
    let mut scanned = 0;
    for (root, extensions) in [("src", &["rs"][..]), ("../src", &["ts", "tsx"][..])] {
        let base = crate_root().join(root);
        let mut pending = vec![base.clone()];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    pending.push(path);
                    continue;
                }
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                let shipped = path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| extensions.contains(&extension))
                    && !name.ends_with("tests.rs")
                    && !name.contains(".test.");
                if !shipped {
                    continue;
                }
                let relative = path
                    .strip_prefix(&base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if root == "src"
                    && MODEL_NAME_EXCEPTIONS
                        .iter()
                        .any(|(prefix, _)| relative.starts_with(prefix))
                {
                    continue;
                }
                let source = fs::read_to_string(&path).unwrap();
                let source = if root == "src" {
                    production_source::production_source(&source, &relative)
                } else {
                    source
                };
                scanned += 1;
                for (index, line) in source.lines().enumerate() {
                    let trimmed = line.trim_start();
                    if ["//", "*", "/*"]
                        .iter()
                        .any(|mark| trimmed.starts_with(mark))
                    {
                        continue;
                    }
                    for capture in literal.captures_iter(line) {
                        let text = capture.get(1).or(capture.get(2)).unwrap().as_str();
                        if names_a_model(text) {
                            found.push(format!("{root}/{relative}:{}: {text}", index + 1));
                        }
                    }
                }
            }
        }
    }
    assert!(scanned > 300, "only {scanned} files scanned");
    assert!(
        found.is_empty(),
        "these name a model; put the fact in GlassRouter's catalog and read it \
         through model_catalog.rs or glassrouterCatalog.ts:\n{}",
        found.join("\n")
    );
}

/// The evaluator uses shared setup without installing the deep-link plugin.
/// Looking up missing plugin state panics on Linux and Windows. Installing it
/// in the evaluator could redirect the user's glasswork:// URLs.
#[test]
fn only_the_desktop_app_registers_deep_links() {
    let desktop = read("src/lib.rs");
    assert!(desktop.contains(".plugin(tauri_plugin_deep_link::init())"));
    assert!(desktop.contains(".deep_link().register_all()"));
    for path in ["src/app_runtime.rs", "src/desktop_eval.rs"] {
        let source = read(path);
        assert!(!source.contains(".deep_link()"), "{path}");
        assert!(!source.contains("tauri_plugin_deep_link::init()"), "{path}");
    }
}

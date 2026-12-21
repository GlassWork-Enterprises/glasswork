//! Locks between the public repository text and what it describes.
//!
//! The repository is the product's front page. A contact address nobody
//! owns, a shortcut nothing binds or a variable nothing reads is a promise
//! the app breaks. Each lock reads the owner of the fact (the code, the e2e
//! suite, the repository's settings) and fails when the text drifts from it.

#[path = "support/production_source.rs"]
mod production_source;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const REPO: &str = "GlassWork-Enterprises/glasswork";

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read(relative: &str) -> String {
    let path = repo_root().join(relative);
    fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("could not read {}: {error}", path.display()))
}

/// Every tracked UTF-8 file as (path from the repository root, text).
/// Binary files, and files deleted but not yet staged, are skipped.
fn tracked_texts() -> &'static [(String, String)] {
    static TEXTS: OnceLock<Vec<(String, String)>> = OnceLock::new();
    TEXTS.get_or_init(|| {
        let listed = std::process::Command::new("git")
            .args(["ls-files", "-z"])
            .current_dir(repo_root())
            .output()
            .expect("git runs in the checkout");
        assert!(listed.status.success(), "git ls-files failed");
        let texts: Vec<_> = listed
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .map(|path| String::from_utf8(path.to_vec()).expect("tracked paths are UTF-8"))
            .filter_map(|path| {
                let text = String::from_utf8(fs::read(repo_root().join(&path)).ok()?).ok()?;
                Some((path, text))
            })
            .collect();
        assert!(texts.len() > 1000, "only {} tracked texts", texts.len());
        texts
    })
}

/// Whether `path` is one an exemption list names; a trailing `/` exempts
/// everything under it. Each entry carries why.
fn exempt(path: &str, list: &[(&str, &str)]) -> bool {
    list.iter().any(|(entry, _why)| {
        if entry.ends_with('/') {
            path.starts_with(entry)
        } else {
            path == *entry
        }
    })
}

/// Every file under `dir` (repository-relative), recursively.
fn files_under(dir: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![repo_root().join(dir)];
    while let Some(next) = pending.pop() {
        for entry in fs::read_dir(&next).unwrap_or_else(|e| panic!("{}: {e}", next.display())) {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found
}

/// CONTACT LOCK: every mail address at a GlassWork domain is a mailbox on
/// glasswork.app, the domain the company owns (its MX record answers), and
/// every mailbox listed here is one the repository gives out. glasswork.cloud
/// is not registered, so mail sent there would reach whoever buys it. A new
/// address needs its mailbox created first, then a row here.
const MAILBOXES: [&str; 3] = [
    "legal@glasswork.app",
    "privacy@glasswork.app",
    "security@glasswork.app",
];

#[test]
fn every_glasswork_contact_is_a_mailbox_the_company_runs() {
    let address = regex::Regex::new(r"[A-Za-z0-9._%+-]+@glasswork\.[A-Za-z]+").unwrap();
    let mut used = BTreeSet::new();
    let mut stray = Vec::new();
    for (path, text) in tracked_texts() {
        for found in address.find_iter(text) {
            if MAILBOXES.contains(&found.as_str()) {
                used.insert(found.as_str().to_string());
            } else {
                stray.push(format!("{path}: {}", found.as_str()));
            }
        }
    }
    assert!(stray.is_empty(), "addresses outside MAILBOXES: {stray:#?}");
    let listed: BTreeSet<String> = MAILBOXES.iter().map(|m| m.to_string()).collect();
    assert_eq!(
        used, listed,
        "a mailbox nothing gives out should leave MAILBOXES"
    );
}

/// SECURITY POLICY LOCK: GitHub shows the root SECURITY.md as the
/// repository's policy. It names both private routes, and every SDK's
/// security doc sends reporters there instead of to a route nobody set up.
#[test]
fn the_security_policy_names_private_routes_and_every_sdk_points_at_it() {
    let policy = read("SECURITY.md");
    for route in [
        format!("https://github.com/{REPO}/security/advisories/new"),
        "security@glasswork.app".to_string(),
    ] {
        assert!(policy.contains(&route), "SECURITY.md must name {route}");
    }
    assert!(
        policy.contains("docs/safety.md"),
        "SECURITY.md must link the safety model it scopes reports against"
    );
    let link = format!("https://github.com/{REPO}/blob/main/SECURITY.md");
    for sdk in ["glassdocx", "glasspdf", "glassslides"] {
        let doc = read(&format!("packages/{sdk}/docs/security.md"));
        assert!(
            doc.contains(&link),
            "packages/{sdk}/docs/security.md must link {link}"
        );
    }
}

/// DISCUSSIONS LOCK: GitHub Discussions is off for the repository, so a
/// link to it is a 404 and a discussion template is never offered.
/// Questions go to the issue forms. Turning Discussions on is the owner's
/// call, and it retires this lock.
#[test]
fn nothing_links_the_disabled_discussions_page() {
    let page = format!("{REPO}/discussions");
    let offenders: Vec<&str> = tracked_texts()
        .iter()
        .filter(|(path, text)| {
            path.starts_with(".github/DISCUSSION_TEMPLATE/") || text.contains(&page)
        })
        .map(|(path, _)| path.as_str())
        .collect();
    assert!(
        offenders.is_empty(),
        "these files point at Discussions: {offenders:#?}"
    );
}

/// SHORTCUT DOC LOCK: a shortcut the docs promise is one an e2e spec
/// presses. Commit dc26e124 retired the global Cmd+N, Cmd+, and Cmd+1
/// handlers, and three tables kept promising them. Every backticked
/// `Cmd+…`/`Ctrl+…` chord in README.md and docs/*.md must appear, spelled
/// the Playwright way (`Meta+…`/`Control+…`), in a `keyboard.press` call.
#[test]
fn every_documented_shortcut_is_pressed_by_an_e2e_spec() {
    let chord = regex::Regex::new(r"`((?:Cmd|Ctrl)\+[^`]+)`").unwrap();
    let pressed: String = files_under("apps/desktop/e2e")
        .iter()
        .filter(|path| path.to_string_lossy().ends_with(".spec.ts"))
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    let mut docs = vec!["README.md".to_string()];
    for entry in fs::read_dir(repo_root().join("docs")).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        if name.ends_with(".md") {
            docs.push(format!("docs/{name}"));
        }
    }
    let mut unproven = Vec::new();
    for doc in &docs {
        for found in chord.captures_iter(&read(doc)) {
            let playwright = found[1]
                .replacen("Cmd+", "Meta+", 1)
                .replacen("Ctrl+", "Control+", 1);
            if !pressed.contains(&format!("press('{playwright}')")) {
                unproven.push(format!("{doc}: {}", &found[1]));
            }
        }
    }
    assert!(unproven.is_empty(), "no e2e spec presses: {unproven:#?}");
}

/// ENV VAR DOC LOCK: every variable docs/configuration.md lists is one the
/// app reads; its name appears quoted in the desktop's Rust source.
/// GLASSWORK_DATA_DIR and GLASSWORK_LOG_LEVEL were listed and never read.
#[test]
fn every_documented_environment_variable_is_read_by_the_app() {
    let docs = read("docs/configuration.md");
    let section = docs
        .split("## Environment Variables")
        .nth(1)
        .expect("configuration.md has an Environment Variables section")
        .split("\n## ")
        .next()
        .unwrap();
    let row = regex::Regex::new(r"(?m)^\| `([A-Z][A-Z0-9_]*)` \|").unwrap();
    let names: Vec<String> = row
        .captures_iter(section)
        .map(|f| f[1].to_string())
        .collect();
    assert!(!names.is_empty(), "the section lists no variables");
    let source: String = files_under("apps/desktop/src-tauri/src")
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "rs"))
        .map(|path| fs::read_to_string(path).unwrap())
        .collect();
    let unread: Vec<_> = names
        .iter()
        .filter(|name| !source.contains(&format!("\"{name}\"")))
        .collect();
    assert!(unread.is_empty(), "documented but never read: {unread:?}");
}

/// LEGAL LINK LOCK: the Terms bind users who can find them, and a privacy
/// notice must be reachable. The README links both.
#[test]
fn the_readme_links_the_privacy_policy_and_terms() {
    let readme = read("README.md");
    for doc in ["docs/legal/PRIVACY.md", "docs/legal/TERMS.md"] {
        assert!(
            readme.contains(&format!("]({doc})")),
            "README.md must link {doc}"
        );
    }
}

/// PRIVACY DESTINATIONS LOCK: the Privacy Policy names every host the
/// agent's default web search sends a query to (the request URLs in
/// `agent/web_research.rs`) and the host the model catalog downloads from
/// (`lib/glassrouterCatalog.ts`). A new search endpoint needs a policy line.
#[test]
fn the_privacy_policy_names_every_search_and_catalog_host() {
    let policy = read("docs/legal/PRIVACY.md");
    let search = read("apps/desktop/src-tauri/src/agent/web_research.rs");
    let shipped = &production_source::production_source(&search, "web_research.rs");
    // A query URL template (`…?q={}…`) or a POSTed search endpoint.
    let request = regex::Regex::new(
        r#""https://([a-z0-9.-]+)/[^"]*\?q=\{\}|\.post\("https://([a-z0-9.-]+)/"#,
    )
    .unwrap();
    let mut hosts: BTreeSet<String> = request
        .captures_iter(shipped)
        .map(|f| f.get(1).or(f.get(2)).unwrap().as_str().to_string())
        .collect();
    assert!(hosts.len() >= 4, "found only {hosts:?} in web_research.rs");
    let catalog = read("apps/desktop/src/lib/glassrouterCatalog.ts");
    let url = regex::Regex::new(r"DEFAULT_CATALOG_URL = 'https://([a-z0-9.-]+)/")
        .unwrap()
        .captures(&catalog)
        .expect("glassrouterCatalog.ts defines DEFAULT_CATALOG_URL")[1]
        .to_string();
    hosts.insert(url);
    let unnamed: Vec<_> = hosts
        .iter()
        .filter(|host| !policy.contains(host.as_str()))
        .collect();
    assert!(unnamed.is_empty(), "PRIVACY.md does not name: {unnamed:?}");
}

/// RETIRED OFFER LOCK: GlassRouter credits, the starter grant, GlassWork Pro
/// and credit packs are off, and no public text or shipped source names
/// them. The exemptions implement or record the old offer, or prove its
/// absence.
#[test]
fn no_public_text_names_the_retired_offer() {
    const EXEMPT: [(&str, &str); 6] = [
        (
            "apps/cloud-api/",
            "the dormant account service that implemented it",
        ),
        (
            "apps/web/app/admin/",
            "the operator dashboard over that service's data",
        ),
        (
            "docs/release/release-notes.md",
            "release history of earlier builds",
        ),
        (
            "apps/desktop/e2e/",
            "specs that assert the words are absent",
        ),
        (
            "apps/desktop/src-tauri/tests/",
            "locks that assert the words are absent",
        ),
        ("plans/", "gitignored planning notes"),
    ];
    let retired = regex::Regex::new(
        r"(?i)\b(?:glasswork pro|starter grant|credit packs?|ai credits|included credits|glassrouter credits)\b",
    )
    .unwrap();
    let mut named = Vec::new();
    for (path, text) in tracked_texts() {
        let test_source = path.ends_with(".test.ts") || path.ends_with(".test.tsx");
        if exempt(path, &EXEMPT) || test_source {
            continue;
        }
        for found in retired.find_iter(text) {
            named.push(format!("{path}: {}", found.as_str()));
        }
    }
    assert!(
        named.is_empty(),
        "the retired offer is named in: {named:#?}"
    );
}

/// PLANS CITATION LOCK: `plans/` is gitignored, so a tracked file that
/// cites a dated plan points public readers at nothing. State the reason
/// in place instead.
#[test]
fn no_tracked_file_cites_a_gitignored_plan() {
    assert!(read(".gitignore").lines().any(|line| line == "plans/"));
    const EXEMPT: [(&str, &str); 1] = [(
        "apps/desktop/src/components/common/markdownText.test.ts",
        "a plan path as link-rendering test input",
    )];
    let citation = regex::Regex::new(r"plans/[0-9]{4}-[0-9]{2}").unwrap();
    let citing: Vec<&str> = tracked_texts()
        .iter()
        .filter(|(path, text)| !exempt(path, &EXEMPT) && citation.is_match(text))
        .map(|(path, _)| path.as_str())
        .collect();
    assert!(citing.is_empty(), "these files cite plans/: {citing:#?}");
}

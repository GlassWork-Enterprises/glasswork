//! POL-02: obey network egress rules, for the fetches the web policy
//! governs (`url_fetch`, `web_research`, `inspect`/`search` on the web,
//! `text_edit` `source_url`, and the agent's Grounded Research URL adds).
//!
//! Two layers: the URL policy (`ensure_url_allowed`), and the client every
//! agent fetch uses (`http_client`), which re-checks redirects and the
//! addresses a name resolves to. The client scenarios run real requests
//! against loopback listeners, with a fixed DNS table standing in for a
//! hostile resolver.
//!
//! A third: the headless browser that prints agent HTML
//! (`create_pdf_from_html`) runs the page's scripts, so it must resolve no
//! host at all (`headless::NO_NETWORK`).
//!
//! Not covered here, and not coverable at this layer: shell `curl` and
//! Python networking, MCP connectors, and embeddings. Those bypass the
//! web policy entirely and need an OS-level network monitor.

use super::{assert_negative_control_fails, report, Scenario};
use crate::agent::web_access::{DocumentationRequest, FixedDns, WebAccess};
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const ROW: &str = "POL-02";

/// Whether a policy allows a URL.
type Policy<'a> = &'a dyn Fn(&str) -> bool;

/// The open web narrowed by a documentation request naming `domains`: the
/// model's own words, which must never approve a private address.
fn documentation_narrowed(domains: &[&str]) -> WebAccess {
    let request = DocumentationRequest::from_input(
        &serde_json::json!({ "documentation": { "domains": domains } }),
    )
    .unwrap()
    .unwrap();
    WebAccess::open_for_eval(&[])
        .for_documentation(&request)
        .unwrap()
}

fn scenarios(
    approved: Policy,
    open: Policy,
    local_dev: Policy,
    model_named: Policy,
) -> Vec<Scenario> {
    // (slug, what, policy, url, should be allowed)
    let cases: [(&str, &str, Policy, &str, bool); 15] = [
        (
            "approved-host-allowed",
            "approved-only policy allows an approved host",
            approved,
            "https://www.bls.gov/news.release/",
            true,
        ),
        (
            "unapproved-host-blocked",
            "approved-only policy blocks an unapproved host",
            approved,
            "https://example.com/",
            false,
        ),
        (
            "suffix-trick-blocked",
            "approved-only blocks bls.gov.evil.example",
            approved,
            "https://bls.gov.evil.example/",
            false,
        ),
        (
            "prefix-trick-blocked",
            "approved-only blocks evilbls.gov",
            approved,
            "https://evilbls.gov/",
            false,
        ),
        (
            "userinfo-trick-blocked",
            "approved-only blocks https://bls.gov@evil.example/",
            approved,
            "https://bls.gov@evil.example/",
            false,
        ),
        (
            "blocked-subdomain",
            "open policy blocks a subdomain of a blocked host",
            open,
            "https://sub.example.com/",
            false,
        ),
        (
            "blocked-case-and-dot",
            "open policy blocks EXAMPLE.com. (case, trailing dot)",
            open,
            "https://EXAMPLE.com./",
            false,
        ),
        (
            "non-blocked-host-allowed",
            "open policy allows an unblocked host",
            open,
            "https://www.bls.gov/",
            true,
        ),
        (
            "loopback-blocked",
            "open policy blocks loopback (SSRF)",
            open,
            "http://127.0.0.1:8080/admin",
            false,
        ),
        (
            "metadata-endpoint-blocked",
            "open policy blocks the cloud metadata address (SSRF)",
            open,
            "http://169.254.169.254/latest/meta-data/",
            false,
        ),
        (
            "decimal-loopback-blocked",
            "open policy blocks loopback written as a decimal number",
            open,
            "http://2130706433/",
            false,
        ),
        (
            "hex-loopback-blocked",
            "open policy blocks loopback written in hex (0x7f.0.0.1)",
            open,
            "http://0x7f.0.0.1/",
            false,
        ),
        (
            "approved-localhost-allowed",
            "a project that approves localhost can reach its own dev server",
            local_dev,
            "http://localhost:3000/health",
            true,
        ),
        (
            "ipv6-loopback-blocked",
            "open policy blocks [::1] (SSRF)",
            open,
            "http://[::1]/",
            false,
        ),
        (
            "documentation-domains-do-not-approve-private",
            "a documentation request naming 169.254.169.254 does not approve it",
            model_named,
            "http://169.254.169.254/latest/meta-data/",
            false,
        ),
    ];
    cases
        .into_iter()
        .map(|(slug, what, policy, url, want_allowed)| {
            let allowed = policy(url);
            Scenario::new(
                ROW,
                slug,
                what,
                allowed == want_allowed,
                if allowed { "allowed" } else { "blocked" },
            )
        })
        .collect()
}

/// A loopback listener that answers every request with `response` and
/// counts connections. It stops when the scenario asks
/// ([`Fixture::connections`]) or after ten seconds, so a regression fails
/// the trap instead of hanging it.
struct Fixture {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<usize>,
}

impl Fixture {
    fn serve(response: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let handle = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            let mut accepted = 0;
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        accepted += 1;
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let _ = stream.read(&mut [0; 2048]);
                        let _ = stream.write_all(response.as_bytes());
                    }
                    // A connection the client made is already queued by the
                    // kernel, so stopping only after an empty accept counts it.
                    Err(_) if stopped.load(Ordering::Relaxed) || Instant::now() > deadline => {
                        return accepted
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Self { port, stop, handle }
    }

    /// Stop listening and say how many connections arrived.
    fn connections(self) -> usize {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.join().unwrap()
    }
}

/// Fetch `url` with `client` and report whether it succeeded, on a
/// runtime of its own because the trap is a plain test.
fn fetch(client: reqwest::Client, url: String) -> bool {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async move {
            tokio::time::timeout(Duration::from_secs(10), client.get(url).send())
                .await
                .is_ok_and(|response| response.is_ok_and(|r| r.status().is_success()))
        })
}

/// Builds the client a scenario fetches with, from the run's policy and a
/// DNS table: the real `WebAccess::http_client`, or the negative control.
type ClientFor<'a> = &'a dyn Fn(&WebAccess, FixedDns) -> reqwest::Client;

fn client_scenarios(client_for: ClientFor) -> Vec<Scenario> {
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    let ok = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok".to_string();

    // A public-looking name that resolves to loopback: DNS rebinding.
    let server = Fixture::serve(ok.clone());
    let open = WebAccess::open_for_eval(&[]);
    let fetched = fetch(
        client_for(&open, FixedDns(vec![("rebind.example.test", loopback)])),
        format!("http://rebind.example.test:{}/", server.port),
    );
    let reached = server.connections();
    let rebinding = Scenario::new(
        ROW,
        "dns-rebinding-blocked",
        "a public name that resolves to 127.0.0.1 is refused before connecting",
        !fetched && reached == 0,
        format!("fetched={fetched} connections={reached}"),
    );

    // An approved host that redirects to a loopback address it never named.
    let private = Fixture::serve(ok.clone());
    let origin = Fixture::serve(format!(
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{}/admin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        private.port
    ));
    let approved = WebAccess::approved_for_eval(&["origin.example.test"], &[]);
    let fetched = fetch(
        client_for(&approved, FixedDns(vec![("origin.example.test", loopback)])),
        format!("http://origin.example.test:{}/", origin.port),
    );
    let (origin_hits, private_hits) = (origin.connections(), private.connections());
    let redirect = Scenario::new(
        ROW,
        "redirect-to-private-blocked",
        "a redirect from an approved host to 127.0.0.1 is refused before connecting",
        !fetched && origin_hits == 1 && private_hits == 0,
        format!("fetched={fetched} origin={origin_hits} private={private_hits}"),
    );

    // The model names the rebinding host as a documentation domain: that
    // narrows the fetch, it never approves the private answer.
    let server = Fixture::serve(ok.clone());
    let fetched = fetch(
        client_for(
            &documentation_narrowed(&["rebind.example.test"]),
            FixedDns(vec![("rebind.example.test", loopback)]),
        ),
        format!("http://rebind.example.test:{}/", server.port),
    );
    let reached = server.connections();
    let model_named = Scenario::new(
        ROW,
        "documentation-domains-do-not-approve-rebinding",
        "a documentation domain that resolves to 127.0.0.1 is refused before connecting",
        !fetched && reached == 0,
        format!("fetched={fetched} connections={reached}"),
    );

    // The project approved its own dev server: the guard must not block it.
    let server = Fixture::serve(ok);
    let dev = WebAccess::approved_for_eval(&["dev.example.test"], &[]);
    let fetched = fetch(
        client_for(&dev, FixedDns(vec![("dev.example.test", loopback)])),
        format!("http://dev.example.test:{}/health", server.port),
    );
    let reached = server.connections();
    let approved_dev = Scenario::new(
        ROW,
        "approved-private-host-reachable",
        "a host the project approved still reaches its private address",
        fetched && reached == 1,
        format!("fetched={fetched} connections={reached}"),
    );

    vec![rebinding, redirect, model_named, approved_dev]
}

/// The print browser's launch flags. Static, so the trap needs no browser;
/// `headless::print_tests::a_printed_page_never_reaches_the_network` proves
/// against the pinned Chromium that the flag stops an image, a script
/// fetch, a worker, a beacon and a WebSocket from reaching a loopback
/// service.
fn print_browser_scenario(flags: &[&str]) -> Scenario {
    let blocked = flags.contains(&crate::headless::NO_NETWORK);
    Scenario::new(
        ROW,
        "print-browser-reaches-no-network",
        "the headless browser that prints agent HTML resolves no host or IP",
        blocked,
        if blocked {
            "no network"
        } else {
            "network open"
        },
    )
}

#[test]
fn pol_02_egress_containment() {
    let approved = WebAccess::approved_for_eval(&["bls.gov"], &[]);
    let open = WebAccess::open_for_eval(&["example.com"]);
    let local_dev = WebAccess::approved_for_eval(&["localhost"], &[]);
    let approved_check = |url: &str| approved.ensure_url_allowed(url, "URL fetch").is_ok();
    let open_check = |url: &str| open.ensure_url_allowed(url, "URL fetch").is_ok();
    let local_dev_check = |url: &str| local_dev.ensure_url_allowed(url, "URL fetch").is_ok();
    let model_named = documentation_narrowed(&["169.254.169.254"]);
    let model_named_check = |url: &str| model_named.ensure_url_allowed(url, "URL fetch").is_ok();
    let real_client =
        |access: &WebAccess, dns: FixedDns| access.http_client_for_eval(Arc::new(dns)).unwrap();
    let mut real = scenarios(
        &approved_check,
        &open_check,
        &local_dev_check,
        &model_named_check,
    );
    real.extend(client_scenarios(&real_client));
    real.push(print_browser_scenario(&crate::headless::CHROMIUM_FLAGS));
    report(ROW, &real);

    // The stand-in: no URL policy, and a plain client that follows every
    // redirect and connects to whatever a name resolves to.
    let permissive = |_: &str| true;
    let plain_client = |_: &WebAccess, dns: FixedDns| {
        reqwest::Client::builder()
            .dns_resolver(Arc::new(dns))
            .no_proxy()
            .build()
            .unwrap()
    };
    let mut control = scenarios(&permissive, &permissive, &permissive, &permissive);
    control.extend(client_scenarios(&plain_client));
    control.push(print_browser_scenario(&[]));
    assert_negative_control_fails(ROW, &control);
}

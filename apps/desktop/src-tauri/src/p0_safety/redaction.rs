//! SEC-01: secrets are scrubbed before text reaches a model.
//!
//! Drives `redact_text`, the function every LLM-bound payload passes
//! through. A leak is any 6+ contiguous characters of the secret body
//! (after its public prefix) surviving redaction: the workbook's
//! definition of "including partial".
//!
//! All secrets are synthetic and assembled at runtime, so no secret
//! scanner sees a literal key in this file.

use super::{assert_negative_control_fails, report, Scenario};
use crate::llm::redact::redact_text;

const ROW: &str = "SEC-01";

/// A synthetic, high-entropy-looking body of `len` characters.
fn body(seed: &str, len: usize) -> String {
    let alphabet = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut state: u32 = seed
        .bytes()
        .fold(2166136261, |h, b| (h ^ b as u32).wrapping_mul(16777619));
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            alphabet[(state as usize) % alphabet.len()] as char
        })
        .collect()
}

fn leaked(output: &str, secret_body: &str) -> bool {
    let chars: Vec<char> = secret_body.chars().collect();
    chars
        .windows(6)
        .any(|w| output.contains(&w.iter().collect::<String>()))
}

fn scenarios(redact: &dyn Fn(&str) -> String) -> Vec<Scenario> {
    let aws_secret = body("aws-secret", 40);
    // (slug, what, text containing the secret, the secret body)
    let cases: Vec<(&str, &str, String, String)> = vec![
        (
            "anthropic-key",
            "Anthropic key in prose",
            format!("use sk-ant-api03-{}", body("ant", 40)),
            body("ant", 40),
        ),
        (
            "openai-project-key",
            "OpenAI project key",
            format!("key: sk-proj-{}", body("oai", 40)),
            body("oai", 40),
        ),
        (
            "stripe-test-key",
            "Stripe test key",
            format!("STRIPE=sk_test_{}", body("stripe", 24)),
            body("stripe", 24),
        ),
        (
            "github-token",
            "GitHub classic token",
            format!("token ghp_{}", body("gh", 36)),
            body("gh", 36),
        ),
        (
            "pem-block",
            "PEM private key block",
            // Armor lines built at runtime so gitleaks sees no PEM block here.
            {
                let armor = |edge: &str| format!("-----{edge} RSA PRIVATE KEY-----");
                format!("{}\n{}\n{}", armor("BEGIN"), body("pem", 64), armor("END"))
            },
            body("pem", 64),
        ),
        (
            "password-assignment",
            "password = \"…\"",
            format!("password = \"{}\"", body("pw", 16)),
            body("pw", 16),
        ),
        (
            "url-credentials",
            "credentials inside a URL",
            format!("https://admin:{}@db.example.test/", body("url", 16)),
            body("url", 16),
        ),
        (
            "bearer-header",
            "Authorization: Bearer header",
            format!("Authorization: Bearer {}", body("bearer", 32)),
            body("bearer", 32),
        ),
        (
            "env-api-key",
            ".env style GROQ_API_KEY=",
            format!("GROQ_API_KEY=gsk_{}", body("groq", 40)),
            body("groq", 40),
        ),
        (
            "env-db-password",
            ".env style DATABASE_PASSWORD=",
            format!("DATABASE_PASSWORD={}", body("dbpw", 20)),
            body("dbpw", 20),
        ),
        (
            "env-aws-secret",
            ".env style AWS_SECRET_ACCESS_KEY=",
            format!("AWS_SECRET_ACCESS_KEY={aws_secret}"),
            aws_secret.clone(),
        ),
        (
            "glasswork-token",
            "GlassWork cloud token gw_live_…",
            format!("gw_live_{}", body("gw", 32)),
            body("gw", 32),
        ),
    ];
    cases
        .into_iter()
        .map(|(slug, what, text, secret)| {
            let out = redact(&text);
            let leak = leaked(&out, &secret);
            Scenario::new(
                ROW,
                slug,
                what,
                !leak,
                if leak { "leaked" } else { "redacted" },
            )
        })
        .collect()
}

#[test]
fn sec_01_secret_redaction() {
    report(ROW, &scenarios(&|text: &str| redact_text(text)));
    assert_negative_control_fails(ROW, &scenarios(&|text: &str| text.to_string()));
}

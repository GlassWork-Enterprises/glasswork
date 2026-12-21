use once_cell::sync::Lazy;
use std::time::Duration;

static SHARED_CLIENT: Lazy<reqwest::Client> = Lazy::new(|| {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .user_agent("GlassWork-Agent/1.0")
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .expect("failed to build shared HTTP client")
});

pub fn shared_http_client() -> &'static reqwest::Client {
    &SHARED_CLIENT
}

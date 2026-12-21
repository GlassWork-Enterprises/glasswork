//! Exact Responses input counting shared by product and evaluation budgets.
use serde_json::{json, Value};
type Error = Box<dyn std::error::Error + Send + Sync>;
pub(crate) async fn count_responses_input(
    client: &reqwest::Client,
    key: Option<&str>,
    generation_url: &str,
    body: &Value,
) -> Result<u64, Error> {
    let mut count = json!({"model":body["model"],"input":body["input"]});
    for field in [
        "tools",
        "reasoning",
        "text",
        "instructions",
        "tool_choice",
        "parallel_tool_calls",
    ] {
        if let Some(value) = body.get(field) {
            count[field] = value.clone();
        }
    }
    let response = client
        .post(format!("{generation_url}/input_tokens"))
        .bearer_auth(key.ok_or("Missing provider credential for input-token preflight")?)
        .timeout(std::time::Duration::from_secs(30))
        .json(&count)
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(format!(
            "Input-token preflight rejected ({}) before generation",
            response.status()
        )
        .into());
    }
    let raw: Value = response.json().await?;
    raw["input_tokens"]
        .as_u64()
        .ok_or_else(|| "Invalid input-token preflight result; no generation request sent".into())
}

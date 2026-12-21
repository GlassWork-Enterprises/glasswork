//! Receipts for auxiliary paid work a tool performs, separate from the
//! primary model/context usage. The agent loop counts them against the run's
//! spend cap and publishes each one live and to the run ledger. No shipped
//! tool reports one since provider web search was removed; runs recorded
//! before then still carry their receipts.
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceUsageStatus {
    Estimated,
    KnownNoCharge,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceUsage {
    pub provider: String,
    pub service: String,
    pub model: Option<String>,
    /// The host may attach a non-secret account/configuration identity.
    pub account_id: Option<String>,
    pub request_id: Option<String>,
    pub input_tokens: Option<u64>,
    pub cached_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub search_calls: Option<u32>,
    /// Unknown status can retain a known subtotal; it is not a complete bill.
    pub estimated_cost_usd: Option<f64>,
    pub pricing_basis: Option<String>,
    pub usage_status: ServiceUsageStatus,
}

use async_trait::async_trait;

#[derive(Debug, Clone)]
pub struct TurnSummary {
    pub session_id: String,
    pub iteration: u32,
    pub tool_call_count: usize,
    pub assistant_content: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopDecision {
    Continue,
    Stop { reason: String },
}

#[async_trait]
pub trait StopPolicy: Send + Sync {
    async fn should_stop_after_turn(&self, summary: &TurnSummary) -> StopDecision;
}

pub struct NoopStopPolicy;

#[async_trait]
impl StopPolicy for NoopStopPolicy {
    async fn should_stop_after_turn(&self, _summary: &TurnSummary) -> StopDecision {
        StopDecision::Continue
    }
}

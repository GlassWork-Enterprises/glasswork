use async_trait::async_trait;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueDrainMode {
    Steer,
    FollowUp,
}

impl QueueDrainMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Steer => "steer",
            Self::FollowUp => "follow_up",
        }
    }
}

#[async_trait]
pub trait AgentRunQueue: Send + Sync {
    async fn drain(&self, session_id: &str, mode: QueueDrainMode) -> Vec<String>;

    /// The user asked a waiting steer message to land now: the loop drops
    /// the model turn in flight instead of waiting for its tool boundary.
    fn interrupt_requested(&self) -> bool {
        false
    }
}

pub struct NoopAgentRunQueue;

#[async_trait]
impl AgentRunQueue for NoopAgentRunQueue {
    async fn drain(&self, _session_id: &str, _mode: QueueDrainMode) -> Vec<String> {
        Vec::new()
    }
}

//! `session/prompt` as core sends it when it wants the answer's token counts.
//!
//! The SDK's v1 `PromptResponse` stopped carrying `usage` when schema 1.26
//! moved token counts to `token_usage` updates and
//! `usage_update.cumulativeUsage`. The pinned adapters still answer a turn with
//! the older `usage` object, and codex-acp moves to the new updates only for a
//! client that advertises `session.tokenUsage`, which core does not. So core
//! sends the prompt through these types and reads `usage` itself.

use agent_client_protocol::v1::schema::{PromptRequest, StopReason};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, agent_client_protocol::JsonRpcRequest)]
#[request(method = "session/prompt", response = PromptAnswer)]
pub(super) struct PromptForUsage {
    #[serde(flatten)]
    request: PromptRequest,
}

impl PromptForUsage {
    pub(super) fn new(request: PromptRequest) -> Self {
        Self { request }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, agent_client_protocol::JsonRpcResponse)]
#[serde(rename_all = "camelCase")]
pub(super) struct PromptAnswer {
    pub(super) stop_reason: StopReason,
    /// Kept raw so a malformed `usage` loses the counts, not the answer, as
    /// the SDK's own default-on-error field did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    usage: Option<Value>,
    #[serde(default, rename = "_meta", skip_serializing_if = "Option::is_none")]
    pub(super) meta: Option<Value>,
}

impl PromptAnswer {
    pub(super) fn usage(&self) -> Option<AnswerUsage> {
        serde_json::from_value(self.usage.clone()?).ok()
    }
}

/// The answer's `usage`, in the shape schema 1.25 defined it: input and output
/// are required, and their sum need not equal the total. As there, a malformed
/// optional count is dropped rather than failing the whole object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AnswerUsage {
    pub(super) total_tokens: u64,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    #[serde(default, deserialize_with = "count_or_none")]
    pub(super) thought_tokens: Option<u64>,
    #[serde(default, deserialize_with = "count_or_none")]
    pub(super) cached_read_tokens: Option<u64>,
    #[serde(default, deserialize_with = "count_or_none")]
    pub(super) cached_write_tokens: Option<u64>,
}

fn count_or_none<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<u64>, D::Error> {
    Ok(Option::<Value>::deserialize(deserializer)?.and_then(|value| value.as_u64()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{ContentBlock, TextContent};

    #[test]
    fn the_request_serializes_as_the_sdk_prompt() {
        let request = PromptRequest::new(
            "session",
            vec![ContentBlock::Text(TextContent::new("hi"))],
        );
        assert_eq!(
            serde_json::to_value(PromptForUsage::new(request.clone())).unwrap(),
            serde_json::to_value(request).unwrap()
        );
    }

    #[test]
    fn a_malformed_usage_keeps_the_answer() {
        let answer: PromptAnswer = serde_json::from_value(serde_json::json!({
            "stopReason": "end_turn",
            "usage": {"totalTokens": "lots"},
        }))
        .unwrap();
        assert_eq!(answer.stop_reason, StopReason::EndTurn);
        assert_eq!(answer.usage(), None);
    }

    #[test]
    fn a_malformed_optional_count_keeps_the_rest_of_the_usage() {
        let answer: PromptAnswer = serde_json::from_value(serde_json::json!({
            "stopReason": "end_turn",
            "usage": {
                "totalTokens": 1_500,
                "inputTokens": 1_200,
                "outputTokens": 300,
                "thoughtTokens": "n/a",
                "cachedReadTokens": 40,
            },
        }))
        .unwrap();
        assert_eq!(
            answer.usage(),
            Some(AnswerUsage {
                total_tokens: 1_500,
                input_tokens: 1_200,
                output_tokens: 300,
                thought_tokens: None,
                cached_read_tokens: Some(40),
                cached_write_tokens: None,
            })
        );
    }
}

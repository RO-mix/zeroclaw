//! Pre-iteration history maintenance: orphaned tool-message removal and
//! system-message normalization. No preemptive token-budget trimming runs
//! here; context trimming is reactive and turn-bounded (see
//! `trim_to_recent_turns`).

use crate::agent::history::normalize_system_messages;
use crate::agent::history_pruner::OrphanSweepSource;
use zeroclaw_providers::ChatMessage;

pub(crate) fn preflight_history_maintenance(
    history: &mut Vec<ChatMessage>,
    source: OrphanSweepSource,
) {
    // Remove orphaned tool-role messages whose assistant (tool_calls)
    // counterpart was dropped by turn-boundary trimming or session history
    // reloading. Without this, model_providers like MiniMax reject the
    // request with "tool result's tool id not found".
    //
    // Only the orphaned tool-role half is removed here. Repairing the other
    // half — an assistant tool_call whose result is missing — is deliberately
    // left to the provider adapters, which have the pairing context this flat,
    // shared pass lacks: the OpenAI-compatible adapter borrows the preceding
    // call id for an id-less result, and the Anthropic adapter backfills an
    // interrupted call. Stripping the assistant call here — on flat provider
    // JSON that cannot tell a native `AssistantToolCalls` from a model-authored
    // answer that merely contains a `tool_calls` array — would defeat both and
    // could rewrite an ordinary assistant answer. Restored ACP transcripts are
    // instead repaired earlier, while still typed `ConversationMessage` data
    // (see `repair_incomplete_tool_calls` on the ACP `session/load` path).
    let pruned_in_loop = crate::agent::history_pruner::remove_orphaned_tool_messages(history);
    if !pruned_in_loop.is_empty() {
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Delete)
                .with_category(::zeroclaw_log::EventCategory::Agent)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({
                    "removed": pruned_in_loop.removed,
                    "orphan_tool_call_ids": pruned_in_loop.orphan_tool_call_ids,
                    "source": source.as_str(),
                })),
            "remove_orphaned_tool_messages fired inside run_tool_call_loop: \
             assistant tool_use blocks and/or tool_results were stripped from \
             the live history. If this fires mid-conversation the model loses \
             the in-flight tool work and acts like it just woke up."
        );
    }
    normalize_system_messages(history);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(role: &str, content: &str) -> ChatMessage {
        ChatMessage {
            role: role.to_string(),
            content: content.to_string(),

            origin: None,
        }
    }

    // An assistant native call followed by an id-less tool result is a shape the
    // OpenAI-compatible adapter repairs by borrowing the preceding call id. The
    // shared preflight must leave both halves in place so that fallback stays
    // reachable — it must not strip the assistant call on this flat history.
    #[test]
    fn preflight_keeps_call_and_idless_result_for_adapter_fallback() {
        let assistant =
            r#"{"content":null,"tool_calls":[{"id":"fc_123","name":"shell","arguments":"{}"}]}"#;
        let idless_result = r#"{"content":"pwd output"}"#;
        let mut history = vec![
            msg("user", "run pwd"),
            msg("assistant", assistant),
            msg("tool", idless_result),
        ];

        preflight_history_maintenance(&mut history, OrphanSweepSource::Preflight);

        assert_eq!(
            history.len(),
            3,
            "neither the assistant call nor the id-less result may be removed: {history:?}"
        );
        assert!(
            history[1].content.contains("fc_123"),
            "assistant native call must survive for the adapter fallback: {}",
            history[1].content
        );
        assert_eq!(history[2].content, idless_result);
    }

    // Ordinary model-authored assistant JSON that merely contains a `tool_calls`
    // array (no tool results at all) must pass through untouched — the shared
    // preflight can no longer rewrite or delete it based on JSON shape.
    #[test]
    fn preflight_leaves_ordinary_assistant_json_untouched() {
        let assistant_json =
            r#"{"answer":"here","tool_calls":[{"id":"x","name":"noop","arguments":"{}"}]}"#;
        let mut history = vec![msg("user", "hi"), msg("assistant", assistant_json)];

        preflight_history_maintenance(&mut history, OrphanSweepSource::Preflight);

        assert_eq!(history.len(), 2, "no message may be dropped: {history:?}");
        assert_eq!(
            history[1].content, assistant_json,
            "ordinary assistant JSON must not be rewritten"
        );
    }

    #[tokio::test]
    async fn session_reload_keeps_interrupted_trailing_call_for_adapter_backfill() {
        use wiremock::{Mock, MockServer, matchers::method};
        use zeroclaw_providers::{ChatRequest, ModelProvider};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        let interrupted_call =
            r#"{"content":null,"tool_calls":[{"id":"call_open","name":"shell","arguments":"{}"}]}"#;
        let state = crate::agent::history::InteractiveSessionState {
            version: 2,
            history: vec![
                ChatMessage::system("sys"),
                ChatMessage::user("inspect the workspace"),
                ChatMessage::assistant(interrupted_call),
            ],
            history_has_trim_breadcrumb: false,
        };
        std::fs::write(&path, serde_json::to_string(&state).unwrap()).unwrap();

        let (mut restored, crumb) =
            crate::agent::history::load_interactive_session_history_with_crumb(&path, "fallback")
                .unwrap();
        preflight_history_maintenance(&mut restored, OrphanSweepSource::Preflight);

        assert!(!crumb);
        assert_eq!(restored.len(), 3);
        assert_eq!(restored[2].role, "assistant");
        assert!(restored[2].content.contains("call_open"));

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "model": "claude-sonnet-4-5",
                    "content": [{"type": "text", "text": "done"}],
                    "stop_reason": "end_turn",
                    "usage": {"input_tokens": 10, "output_tokens": 2},
                })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let provider =
            zeroclaw_providers::anthropic::AnthropicModelProvider::builder("anthropic.reload-test")
                .credential(Some("synthetic-key"))
                .base_url(&server.uri())
                .build();
        provider
            .chat(ChatRequest::new(&restored), "claude-sonnet-4-5", None)
            .await
            .expect("restored history must reach the provider");

        let requests = server.received_requests().await.expect("recorded requests");
        let wire: serde_json::Value =
            serde_json::from_slice(&requests[0].body).expect("JSON request body");
        let wire_text = wire.to_string();
        assert!(
            wire_text.contains("call_open") && wire_text.contains("tool_result"),
            "adapter backfill must pair the restored trailing call: {wire}"
        );
    }

    struct ClearBroadcastHookOnDrop;

    impl Drop for ClearBroadcastHookOnDrop {
        fn drop(&mut self) {
            zeroclaw_log::clear_broadcast_hook();
        }
    }

    #[test]
    fn preflight_removes_unknown_tool_id_and_logs_source_without_content() {
        let _writer_guard = zeroclaw_log::__private_test_writer_lock();
        let _hook_guard = zeroclaw_log::__private_test_hook_lock();
        let _clear_hook = ClearBroadcastHookOnDrop;
        zeroclaw_log::try_install_capture_subscriber();
        let mut rx = zeroclaw_log::subscribe_or_install();
        while rx.try_recv().is_ok() {}

        let mut history = vec![
            msg("system", "sys"),
            msg("user", "sensitive user question"),
            msg(
                "tool",
                r#"{"tool_call_id":"call_unknown","content":"sensitive orphan tool output"}"#,
            ),
            msg("assistant", "sensitive assistant reply"),
        ];

        preflight_history_maintenance(&mut history, OrphanSweepSource::Preflight);

        assert_eq!(history.len(), 3);
        assert!(history.iter().all(|m| m.role != "tool"));
        let logged = std::iter::from_fn(|| rx.try_recv().ok())
            .find(|v| {
                v.get("attributes")
                    .and_then(|a| a.get("source"))
                    .and_then(|s| s.as_str())
                    == Some("preflight")
            })
            .expect("preflight must log the orphan sweep");
        let attrs = &logged["attributes"];
        assert_eq!(attrs["removed"], 1);
        assert_eq!(
            attrs["orphan_tool_call_ids"],
            serde_json::json!(["call_unknown"])
        );
        let serialized = logged.to_string();
        assert!(!serialized.contains("sensitive orphan tool output"));
        assert!(!serialized.contains("sensitive user question"));
        assert!(!serialized.contains("sensitive assistant reply"));
    }
}

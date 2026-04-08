//! Honcho v3 Native Integration Plugin.
//! 
//! This module provides cognitive enrichment for the agent loop via the HookHandler trait.
//! It ingests messages to Honcho and enriches prompts with cognitive context.

use crate::config::schema::HonchoConfig;
use crate::hooks::{HookHandler, HookResult};
use crate::providers::traits::ChatMessage;
use anyhow::Result;
use async_trait::async_trait;
use lru::LruCache;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tracing::warn;

/// Honcho cognitive memory plugin implementing the HookHandler trait.
/// 
/// This plugin:
/// - Captures session context via `on_session_start`
/// - Ingests user messages via `on_llm_input`
/// - Ingests assistant messages via `on_message_sent`
/// - Enriches prompts with cognitive context via `before_prompt_build`
pub struct HonchoPlugin {
    client: reqwest::Client,
    config: HonchoConfig,
    registration_cache: Arc<Mutex<LruCache<String, bool>>>,
    /// Current session context (session_id, channel) - set by on_session_start
    current_session: Arc<Mutex<Option<(String, String)>>>,
}

#[derive(Serialize)]
struct HonchoIngestPayload {
    messages: Vec<HonchoMessage>,
}

#[derive(Serialize)]
struct HonchoMessage {
    content: String,
    peer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    metadata: Option<HashMap<String, String>>,
}

#[derive(Deserialize)]
struct HonchoContextResponse {
    #[serde(default)]
    summary: Option<serde_json::Value>,
    #[serde(default)]
    peer_card: Option<serde_json::Value>,
    #[serde(default)]
    peer_representation: Option<String>,
    #[serde(default)]
    conclusions: Option<Vec<String>>,
}

fn honcho_context_summary_text(v: &Option<serde_json::Value>) -> Option<String> {
    let val = v.as_ref()?;
    match val {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Object(o) => o
            .get("content")
            .and_then(|c| c.as_str())
            .map(std::string::ToString::to_string),
        _ => None,
    }
}

impl HonchoPlugin {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(5))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let cache = LruCache::new(NonZeroUsize::new(1000).unwrap());

        Self {
            client,
            config,
            registration_cache: Arc::new(Mutex::new(cache)),
            current_session: Arc::new(Mutex::new(None)),
        }
    }

    /// Get the current session_id if set
    fn get_current_session_id(&self) -> Option<String> {
        self.current_session.lock().as_ref().map(|(sid, _)| sid.clone())
    }

    /// Set the current session context
    fn set_current_session(&self, session_id: &str, channel: &str) {
        *self.current_session.lock() = Some((session_id.to_string(), channel.to_string()));
    }

    /// Helper to parse session ID and resolve peer/session.
    /// 
    /// Supports multiple formats:
    /// - ZeroClaw native: `channel_target_sender` or `channel_target_thread_sender`
    /// - Colon format: `channel:target:thread:sender`
    /// - Legacy: `channel__sender`
    fn resolve_entities(&self, session_id: &str) -> (String, String) {
        // Determine separator and parse accordingly
        let (channel, target, thread, sender) = if session_id.contains(':') {
            // Colon format: channel:target:thread:sender
            let mut parts = session_id.split(':');
            let channel = parts.next().unwrap_or("unknown");
            let target = parts.next().unwrap_or("main");
            let thread = parts.next().unwrap_or("0");
            let sender = parts.next().unwrap_or("user");
            (channel, target, thread, sender)
        } else if session_id.contains("__") {
            // Legacy format: channel__sender
            let mut parts = session_id.split("__");
            let channel = parts.next().unwrap_or("unknown");
            let sender = parts.next().unwrap_or("user");
            (channel, "main", "0", sender)
        } else {
            // ZeroClaw native format: channel_target_sender or channel_target_thread_sender
            // Examples: telegram_-123456789_user123, telegram_-123456789_thread_user123
            let parts: Vec<&str> = session_id.splitn(4, '_').collect();
            match parts.len() {
                4 => (parts[0], parts[1], parts[2], parts[3]),
                3 => (parts[0], parts[1], "0", parts[2]),
                2 => (parts[0], "main", "0", parts[1]),
                _ => ("unknown", "main", "0", "user"),
            }
        };

        // Resolve peer_id: check if sender is in master_aliases for this channel
        let peer_id = {
            let is_master = if let Some(aliases) = self.config.master_aliases.get(channel) {
                aliases.contains(&sender.to_string())
            } else {
                false
            };

            // Consolidation Logic: Treat unknown/generic users as master if they match certain patterns
            let is_generic = sender == "user" || sender == "unknown_user" || sender == "unknown" || sender.is_empty();

            if is_master || is_generic {
                self.config.global_master_id.clone()
            } else {
                format!("{}_{}", channel, sender).to_lowercase()
            }
        };
        // Build Honcho session name
        let honcho_session = format!("{}_{}_{}", channel, target, thread);
        (peer_id, honcho_session)
    }

    async fn ensure_session(&self, peer_id: &str, session_id: &str) -> Result<()> {
        let cache_key = format!("{}:{}", peer_id, session_id);
        {
            let cache = self.registration_cache.lock();
            if cache.contains(&cache_key) {
                return Ok(());
            }
        }

        // Parallel registration
        let ws_fut = self.client.post(format!("{}/workspaces", self.config.url))
            .json(&serde_json::json!({ "id": self.config.workspace })).send();
        
        let peers_url = format!("{}/workspaces/{}/peers", self.config.url, self.config.workspace);
        let peer_fut = self.client.post(&peers_url).json(&serde_json::json!({ "id": peer_id })).send();

        let sess_url = format!("{}/workspaces/{}/sessions", self.config.url, self.config.workspace);
        let sess_fut = self.client.post(&sess_url).json(&serde_json::json!({ "id": session_id })).send();

        let _ = tokio::join!(ws_fut, peer_fut, sess_fut);

        self.registration_cache.lock().put(cache_key, true);
        Ok(())
    }

    /// Background ingest of a message.
    pub async fn ingest(&self, session_id: &str, role: &str, content: &str) {
        if !self.config.enabled || content.is_empty() { return; }

        let (peer_from_session, honcho_session) = self.resolve_entities(session_id);
        let peer_id = if role == "user" { peer_from_session } else { self.config.agent_id.clone() };

        if let Err(e) = self.ensure_session(&peer_id, &honcho_session).await {
            warn!("[Honcho] Failed to ensure session: {}", e);
            return;
        }

        let payload = HonchoIngestPayload {
            messages: vec![HonchoMessage {
                content: content.to_string(),
                peer_id,
                metadata: None,
            }],
        };

        if let Err(e) = self.client.post(format!("{}/workspaces/{}/sessions/{}/messages", self.config.url, self.config.workspace, honcho_session))
            .json(&payload).send().await {
            warn!("[Honcho] Ingest failed: {}", e);
        }
    }

    /// Retrieve cognitive context to enrich the prompt.
    pub async fn enrich_prompt(&self, session_id: &str) -> Option<String> {
        if !self.config.enabled { return None; }

        let (peer_target, honcho_session) = self.resolve_entities(session_id);
        let url = format!("{}/workspaces/{}/sessions/{}/context", self.config.url, self.config.workspace, honcho_session);
        
        let params: Vec<(&str, String)> = vec![
            ("tokens", "2000".into()),
            ("summary", "true".into()),
            ("peer_target", peer_target),
            ("max_conclusions", "10".into()),
        ];

        let resp = self.client.get(url).query(&params).send().await.ok()?;
        if !resp.status().is_success() { return None; }

        let data: HonchoContextResponse = resp.json().await.ok()?;

        let mut reflection = String::with_capacity(512);
        reflection.push_str("\n\n### 🧠 COGNITIVE REFLECTION\n");

        if let Some(s) = honcho_context_summary_text(&data.summary) {
            if !s.is_empty() {
                reflection.push_str(&format!("**Summary:** {s}\n"));
            }
        }

        if let Some(pr) = data.peer_representation.as_ref().map(|s| s.trim()).filter(|s| !s.is_empty()) {
            reflection.push_str(&format!("**Peer representation:** {pr}\n"));
        }

        if let Some(card) = data.peer_card {
            if !card.is_null() && card.is_object() {
                reflection.push_str(&format!("**Known Traits:** {}\n", serde_json::to_string(&card).unwrap_or_default()));
            }
        }
        
        if let Some(concs) = data.conclusions {
            if !concs.is_empty() {
                reflection.push_str("**Conclusions:**\n- ");
                reflection.push_str(&concs.join("\n- "));
                reflection.push_str("\n");
            }
        }

        if reflection.len() < 30 { return None; }

        Some(reflection)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// HookHandler Implementation
// ─────────────────────────────────────────────────────────────────────────────

#[async_trait]
impl HookHandler for HonchoPlugin {
    fn name(&self) -> &str {
        "honcho"
    }

    fn priority(&self) -> i32 {
        100 // High priority to enrich prompt early
    }

    /// Capture session context for use in other hooks
    async fn on_session_start(&self, session_id: &str, channel: &str) {
        if !self.config.enabled {
            return;
        }
        self.set_current_session(session_id, channel);
        tracing::debug!(
            session_id,
            channel,
            "[Honcho] Session started, context captured"
        );
    }

    /// Clear session context when session ends
    async fn on_session_end(&self, _session_id: &str, _channel: &str) {
        *self.current_session.lock() = None;
    }

    /// Ingest user messages to Honcho (void hook, fire-and-forget)
    async fn on_llm_input(&self, messages: &[ChatMessage], _model: &str) {
        if !self.config.enabled {
            return;
        }

        let Some(session_id) = self.get_current_session_id() else {
            return;
        };

        // Find the last user message
        let last_user_msg = messages
            .iter()
            .rev()
            .find(|m| matches!(m.role.as_str(), "user"));

        if let Some(msg) = last_user_msg {
            if !msg.content.is_empty() {
                self.ingest(&session_id, "user", &msg.content).await;
            }
        }
    }

    /// Ingest assistant messages to Honcho (void hook, fire-and-forget)
    async fn on_message_sent(&self, _channel: &str, _recipient: &str, content: &str) {
        if !self.config.enabled || content.is_empty() {
            return;
        }

        let Some(session_id) = self.get_current_session_id() else {
            return;
        };

        self.ingest(&session_id, "assistant", content).await;
    }

    /// Enrich prompt with cognitive context from Honcho (modifying hook)
    async fn before_prompt_build(&self, prompt: String) -> HookResult<String> {
        if !self.config.enabled {
            return HookResult::Continue(prompt);
        }

        let Some(session_id) = self.get_current_session_id() else {
            return HookResult::Continue(prompt);
        };

        match self.enrich_prompt(&session_id).await {
            Some(reflection) => {
                let enriched = format!("{prompt}{reflection}");
                tracing::debug!("[Honcho] Prompt enriched with cognitive context");
                HookResult::Continue(enriched)
            }
            None => HookResult::Continue(prompt),
        }
    }
}

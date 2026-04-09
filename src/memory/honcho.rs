//! Honcho v3 cognitive memory backend.
//!
//! Interacts with the Honcho v3 API to store conversation history
//! and retrieve intelligent context (summary, conclusions, user traits).

use super::traits::{Memory, MemoryCategory, MemoryEntry, ProceduralMessage};
use crate::config::schema::HonchoConfig;
use anyhow::Result;
use async_trait::async_trait;
use lru::LruCache;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::Arc;
use tracing::{debug, info, warn};

// ── Shared v3 wire types (used by memory and integration layers) ─────────────

#[derive(serde::Serialize)]
pub(crate) struct HonchoIngestPayload {
    pub messages: Vec<HonchoMessage>,
}

#[derive(serde::Serialize)]
pub(crate) struct HonchoMessage {
    pub content: String,
    pub peer_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metadata: Option<std::collections::HashMap<String, String>>,
}

pub(crate) struct HonchoContextResponse {
    pub summary: Option<HonchoSummary>,
    pub peer_card: Option<Vec<String>>,
    pub peer_representation: Option<String>,
}

impl<'de> serde::Deserialize<'de> for HonchoContextResponse {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(serde::Deserialize)]
        struct Raw {
            #[serde(default)]
            summary: Option<HonchoSummary>,
            #[serde(default)]
            peer_card: Option<Vec<String>>,
            #[serde(default)]
            peer_representation: Option<String>,
        }
        let r = Raw::deserialize(d)?;
        Ok(Self {
            summary: r.summary,
            peer_card: r.peer_card,
            peer_representation: r.peer_representation,
        })
    }
}

#[derive(serde::Deserialize)]
pub(crate) struct HonchoSummary {
    #[serde(default)]
    pub content: Option<String>,
}

// ─────────────────────────────────────────────────────────────────────────────

/// Honcho v3 API client for memory.
pub struct HonchoMemory {
    client: reqwest::Client,
    config: HonchoConfig,
    /// Cache for registered sessions/peers to avoid redundant HTTP calls.
    /// Key: "peer_id:session_id"
    registration_cache: Arc<Mutex<LruCache<String, bool>>>,
}

impl HonchoMemory {
    pub fn new(config: HonchoConfig) -> Self {
        // Use a direct client to avoid automatic API key requirements for local Honcho
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(10))
            .build()
            .unwrap_or_default();
        let cache = LruCache::new(NonZeroUsize::new(1000).unwrap());

        Self {
            client,
            config,
            registration_cache: Arc::new(Mutex::new(cache)),
        }
    }

    /// Resolve ZeroClaw session ID to Honcho entities (Peer, Session, Channel).
    ///
    /// Supports multiple formats:
    /// - ZeroClaw native: `channel_target_sender` or `channel_target_thread_sender`
    /// - Colon format: `channel:target:thread:sender`
    /// - Legacy: `channel__sender`
    fn resolve_entities(&self, session_id: Option<&str>) -> (String, String, String) {
        let default_peer = &self.config.global_master_id;
        let default_session = &self.config.session;

        let Some(sid) = session_id else {
            return (
                default_peer.clone(),
                default_session.clone(),
                "unknown".to_string(),
            );
        };

        // Determine separator and parse accordingly
        let (channel, target, thread, sender) = if sid.contains(':') {
            // Colon format: channel:target:thread:sender
            let mut parts = sid.split(':');
            let channel = parts.next().unwrap_or("unknown");
            let target = parts.next().unwrap_or("main");
            let thread = parts.next().unwrap_or("0");
            let sender = parts.next().unwrap_or("user");
            (channel, target, thread, sender)
        } else if sid.contains("__") {
            // Legacy format: channel__sender
            let mut parts = sid.split("__");
            let channel = parts.next().unwrap_or("unknown");
            let sender = parts.next().unwrap_or("user");
            (channel, "main", "0", sender)
        } else {
            // ZeroClaw native format: channel_target_sender or channel_target_thread_sender
            // Examples: telegram_-123456789_user123, telegram_-123456789_thread_user123
            let parts: Vec<&str> = sid.splitn(4, '_').collect();
            match parts.len() {
                4 => (parts[0], parts[1], parts[2], parts[3]),
                3 => (parts[0], parts[1], "0", parts[2]),
                2 => (parts[0], "main", "0", parts[1]),
                _ => return (default_peer.clone(), sid.to_string(), "unknown".to_string()),
            }
        };

        // Peer Resolution: Check master aliases
        let peer_id = if let Some(aliases) = self.config.master_aliases.get(channel) {
            if aliases.contains(&sender.to_string()) {
                default_peer.clone()
            } else {
                format!("{}_{}", channel, sender)
            }
        } else {
            format!("{}_{}", channel, sender)
        };

        let honcho_session = format!("{}_{}_{}", channel, target, thread);
        (peer_id, honcho_session, channel.to_string())
    }

    fn resolve_peer_id_from_key(&self, key: &str, session_peer: &str) -> String {
        if key.starts_with("user_msg_") {
            session_peer.to_string()
        } else {
            self.config.agent_id.clone()
        }
    }

    async fn is_online(&self) -> bool {
        if !self.config.enabled {
            return false;
        }
        let url = format!("{}/", self.config.url.trim_end_matches("/v3"));
        self.client
            .get(url)
            .timeout(std::time::Duration::from_millis(500))
            .send()
            .await
            .is_ok()
    }

    /// Initialize Honcho infrastructure.
    pub async fn init(&self) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        if !self.is_online().await {
            warn!("[Honcho] Cognitive layer is offline at {}", self.config.url);
            return Ok(());
        }

        info!(
            "[Honcho] Initializing SOTA workspace: {}",
            self.config.workspace
        );

        let ws_url = format!("{}/workspaces", self.config.url);
        let _ = self
            .client
            .post(&ws_url)
            .json(&serde_json::json!({ "id": self.config.workspace }))
            .send()
            .await;

        let peers_url = format!(
            "{}/workspaces/{}/peers",
            self.config.url, self.config.workspace
        );
        for peer in &[&self.config.agent_id, &self.config.global_master_id] {
            let _ = self
                .client
                .post(&peers_url)
                .json(&serde_json::json!({ "id": peer }))
                .send()
                .await;
        }

        Ok(())
    }

    /// JIT registration with caching for performance.
    /// Creates session if needed and adds peer to it (v3: POST /sessions/{id}/peers).
    async fn ensure_session(&self, peer_id: &str, session_id: &str) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        let cache_key = format!("{}:{}", peer_id, session_id);
        {
            let cache = self.registration_cache.lock();
            if cache.contains(&cache_key) {
                return Ok(());
            }
        }

        debug!(
            "[Honcho] JIT Registering peer {} in session {}",
            peer_id, session_id
        );

        // Create session (idempotent)
        let sess_url = format!(
            "{}/workspaces/{}/sessions",
            self.config.url, self.config.workspace
        );
        let _ = self
            .client
            .post(&sess_url)
            .json(&serde_json::json!({ "id": session_id }))
            .send()
            .await;

        // Add peer to session — v3 API auto-creates peer if it doesn't exist
        let sess_peers_url = format!(
            "{}/workspaces/{}/sessions/{}/peers",
            self.config.url, self.config.workspace, session_id
        );
        let _ = self
            .client
            .post(&sess_peers_url)
            .json(&serde_json::json!({ peer_id: {} }))
            .send()
            .await;

        let mut cache = self.registration_cache.lock();
        cache.put(cache_key, true);

        Ok(())
    }
}

#[async_trait]
impl Memory for HonchoMemory {
    fn name(&self) -> &str {
        "honcho"
    }

    async fn store(
        &self,
        key: &str,
        content: &str,
        category: MemoryCategory,
        session_id: Option<&str>,
    ) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        let (peer_id_from_session, honcho_session, channel) = self.resolve_entities(session_id);
        let peer_id = self.resolve_peer_id_from_key(key, &peer_id_from_session);

        self.ensure_session(&peer_id, &honcho_session).await?;

        let mut metadata = HashMap::new();
        metadata.insert("key".to_string(), key.to_string());
        metadata.insert("channel".to_string(), channel);
        metadata.insert("category".to_string(), format!("{:?}", category));

        let payload = HonchoIngestPayload {
            messages: vec![HonchoMessage {
                content: content.to_string(),
                peer_id,
                metadata: Some(metadata),
            }],
        };

        self.client
            .post(format!(
                "{}/workspaces/{}/sessions/{}/messages",
                self.config.url, self.config.workspace, honcho_session
            ))
            .json(&payload)
            .send()
            .await?
            .error_for_status()?;

        Ok(())
    }

    async fn recall(
        &self,
        query: &str,
        _limit: usize,
        session_id: Option<&str>,
        _since: Option<&str>,
        _until: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        if !self.config.enabled {
            return Ok(vec![]);
        }

        let (peer_target, honcho_session, _) = self.resolve_entities(session_id);
        let peer_label = peer_target.clone();

        let url = format!(
            "{}/workspaces/{}/sessions/{}/context",
            self.config.url, self.config.workspace, honcho_session
        );
        let mut params: Vec<(&str, String)> = vec![
            ("tokens", "3000".into()),
            ("summary", "true".into()),
            ("peer_target", peer_target),
            ("max_conclusions", "15".into()),
        ];
        if !query.is_empty() {
            params.push(("search_query", query.to_string()));
            params.push(("search_top_k", self.config.search_top_k.to_string()));
            if self.config.limit_to_session {
                params.push(("limit_to_session", "true".into()));
            }
        }

        let resp = self.client.get(url).query(&params).send().await?;
        if !resp.status().is_success() {
            return Ok(vec![]);
        }

        let data: HonchoContextResponse = resp.json().await?;

        let mut parts = Vec::new();
        parts.push("### 🧠 COGNITIVE REFLECTION (Honcho v3)".to_string());
        if let Some(s) = data
            .summary
            .as_ref()
            .and_then(|s| s.content.as_deref())
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("**Context Summary:** {s}"));
        }
        if let Some(pr) = data
            .peer_representation
            .as_ref()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("**Peer representation ({peer_label}):** {pr}"));
        }
        if let Some(card) = data.peer_card {
            if !card.is_empty() {
                let list = card.join("\n- ");
                parts.push(format!("**Known Traits:**\n- {list}"));
            }
        }

        if parts.len() <= 1 {
            return Ok(vec![]);
        }

        Ok(vec![MemoryEntry {
            id: format!("honcho:context:{}", honcho_session),
            key: "cognitive_layer".into(),
            content: parts.join("\n\n"),
            category: MemoryCategory::Core,
            timestamp: chrono::Utc::now().to_rfc3339(),
            session_id: Some(honcho_session),
            score: Some(1.2),
            namespace: "honcho".into(),
            importance: Some(1.0),
            superseded_by: None,
        }])
    }

    async fn store_procedural(
        &self,
        messages: &[ProceduralMessage],
        session_id: Option<&str>,
    ) -> Result<()> {
        if !self.config.enabled {
            return Ok(());
        }

        let (session_peer, honcho_session, channel) = self.resolve_entities(session_id);
        self.ensure_session(&session_peer, &honcho_session).await?;

        let honcho_messages: Vec<HonchoMessage> = messages
            .iter()
            .map(|m| {
                let mut metadata = HashMap::new();
                metadata.insert("channel".to_string(), channel.clone());
                metadata.insert("role".to_string(), m.role.clone());

                HonchoMessage {
                    content: m.content.clone(),
                    peer_id: if m.role == "user" {
                        session_peer.clone()
                    } else {
                        self.config.agent_id.clone()
                    },
                    metadata: Some(metadata),
                }
            })
            .collect();

        if !honcho_messages.is_empty() {
            self.client
                .post(format!(
                    "{}/workspaces/{}/sessions/{}/messages",
                    self.config.url, self.config.workspace, honcho_session
                ))
                .json(&HonchoIngestPayload {
                    messages: honcho_messages,
                })
                .send()
                .await?
                .error_for_status()?;
        }
        Ok(())
    }

    async fn purge_session(&self, session_id: &str) -> Result<usize> {
        if !self.config.enabled {
            return Ok(0);
        }
        let (_, honcho_session, _) = self.resolve_entities(Some(session_id));
        let url = format!(
            "{}/workspaces/{}/sessions/{}",
            self.config.url, self.config.workspace, honcho_session
        );
        let _ = self.client.delete(url).send().await;
        Ok(1)
    }

    async fn purge_namespace(&self, _namespace: &str) -> Result<usize> {
        Ok(0)
    }

    async fn get(&self, _key: &str) -> Result<Option<MemoryEntry>> {
        Ok(None)
    }
    async fn list(
        &self,
        _category: Option<&MemoryCategory>,
        _session_id: Option<&str>,
    ) -> Result<Vec<MemoryEntry>> {
        Ok(vec![])
    }
    async fn forget(&self, _key: &str) -> Result<bool> {
        Ok(false)
    }
    async fn count(&self) -> Result<usize> {
        Ok(0)
    }
    async fn health_check(&self) -> bool {
        self.is_online().await
    }
}

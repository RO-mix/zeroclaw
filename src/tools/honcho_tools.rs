//! Honcho v3 API tools (workspaces list, cognitive context retrieval).
//! Registered only when `[memory.honcho] enabled = true`.

use super::traits::{Tool, ToolResult};
use crate::config::schema::HonchoConfig;
use crate::memory::honcho::HonchoMemory;
use crate::memory::traits::Memory;
use async_trait::async_trait;
use serde_json::json;
use std::fmt::Write;
use std::sync::Arc;

/// List workspaces via `POST /v3/workspaces/list`.
pub struct HonchoWorkspacesListTool {
    config: HonchoConfig,
    client: reqwest::Client,
}

impl HonchoWorkspacesListTool {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    fn base_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }
}

#[async_trait]
impl Tool for HonchoWorkspacesListTool {
    fn name(&self) -> &str {
        "honcho_workspaces_list"
    }

    fn description(&self) -> &str {
        "List Honcho v3 workspaces (cognitive memory namespaces). Uses configured Honcho URL. Optional pagination."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "page": {
                    "type": "integer",
                    "description": "Page number (default 1)"
                },
                "size": {
                    "type": "integer",
                    "description": "Page size (default 50, max 100)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("[memory.honcho] enabled = false".into()),
            });
        }

        let page = args
            .get("page")
            .and_then(|v| v.as_u64())
            .unwrap_or(1)
            .max(1);
        let size = args
            .get("size")
            .and_then(|v| v.as_u64())
            .unwrap_or(50)
            .clamp(1, 100);

        let url = format!("{}/workspaces/list", self.base_url());
        let body = json!({
            "page": page,
            "size": size,
        });

        let resp = match self.client.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho request failed: {e}")),
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho response body: {e}")),
                });
            }
        };

        if !status.is_success() {
            return Ok(ToolResult {
                success: false,
                output: text,
                error: Some(format!("HTTP {status}")),
            });
        }

        let pretty: String = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or(text),
            Err(_) => text,
        };

        Ok(ToolResult {
            success: true,
            output: pretty,
            error: None,
        })
    }
}

/// Retrieve cognitive context (summary, peer card, conclusions) from Honcho for the configured workspace.
pub struct HonchoRetrieveTool {
    honcho: Arc<HonchoMemory>,
}

impl HonchoRetrieveTool {
    pub fn new(honcho: Arc<HonchoMemory>) -> Self {
        Self { honcho }
    }
}

#[async_trait]
impl Tool for HonchoRetrieveTool {
    fn name(&self) -> &str {
        "honcho_retrieve"
    }

    fn description(&self) -> &str {
        "Retrieve cognitive context from Honcho (summary, peer traits, conclusions) for the configured workspace. Use optional session_id to scope to a ZeroClaw conversation; optional query filters via Honcho search_query on context."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Optional semantic filter; leave empty for full context bundle for the session."
                },
                "session_id": {
                    "type": "string",
                    "description": "ZeroClaw session id (e.g. gateway or channel key). Omit for default session from config."
                },
                "limit": {
                    "type": "integer",
                    "description": "Max entries (Honcho recall returns one merged entry; reserved for future use, default 5)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        let query = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
        let session_id = args
            .get("session_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty());
        #[allow(clippy::cast_possible_truncation)]
        let limit = args
            .get("limit")
            .and_then(serde_json::Value::as_u64)
            .map_or(5, |v| v as usize);

        match self
            .honcho
            .recall(query, limit, session_id, None, None)
            .await
        {
            Ok(entries) if entries.is_empty() => Ok(ToolResult {
                success: true,
                output: "No Honcho cognitive context returned (empty or API error).".into(),
                error: None,
            }),
            Ok(entries) => {
                let mut output = String::new();
                for entry in &entries {
                    let _ = writeln!(
                        output,
                        "[{}] {}:\n{}",
                        entry.namespace, entry.key, entry.content
                    );
                }
                Ok(ToolResult {
                    success: true,
                    output,
                    error: None,
                })
            }
            Err(e) => Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some(format!("honcho_retrieve failed: {e}")),
            }),
        }
    }
}

/// Dialectic Chat: Ask Honcho to reason about a user using accumulated knowledge.
/// Uses Honcho's internal LLM for agentic search and reasoning.
pub struct HonchoChatTool {
    config: HonchoConfig,
    client: reqwest::Client,
}

impl HonchoChatTool {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    fn base_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }
}

#[async_trait]
impl Tool for HonchoChatTool {
    fn name(&self) -> &str {
        "honcho_chat"
    }

    fn description(&self) -> &str {
        "Ask Honcho to reason about a user using all accumulated knowledge. Honcho performs agentic search and LLM reasoning to answer questions like 'What does this user prefer?' or 'What patterns does the user follow?'. Use for deep analysis requiring multi-step reasoning about user preferences, beliefs, or patterns."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Natural language question about the user (max 10000 chars)"
                },
                "peer_id": {
                    "type": "string",
                    "description": "Peer to ask about (default: master user from config)"
                },
                "session_id": {
                    "type": "string",
                    "description": "Scope reasoning to a specific session"
                },
                "reasoning_level": {
                    "type": "string",
                    "enum": ["minimal", "low", "medium", "high", "max"],
                    "description": "Reasoning depth - higher = more thorough but slower (default: low)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("[memory.honcho] enabled = false".into()),
            });
        }

        let query = match args.get("query").and_then(|v| v.as_str()) {
            Some(q) if !q.trim().is_empty() => q,
            _ => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("Missing required parameter: query".into()),
                });
            }
        };

        let peer_id = args
            .get("peer_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.config.global_master_id);

        let reasoning_level = args
            .get("reasoning_level")
            .and_then(|v| v.as_str())
            .unwrap_or("low");

        let url = format!(
            "{}/workspaces/{}/peers/{}/chat",
            self.base_url(),
            self.config.workspace,
            peer_id
        );

        let mut body = json!({
            "query": query,
            "reasoning_level": reasoning_level,
            "stream": false,
        });

        if let Some(session_id) = args.get("session_id").and_then(|v| v.as_str()) {
            if !session_id.trim().is_empty() {
                body["session_id"] = json!(session_id);
            }
        }

        let resp = match self.client.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho chat request failed: {e}")),
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho chat response body: {e}")),
                });
            }
        };

        if !status.is_success() {
            return Ok(ToolResult {
                success: false,
                output: text,
                error: Some(format!("HTTP {status}")),
            });
        }

        let pretty: String = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => {
                if let Some(content) = v.get("content").and_then(|c| c.as_str()) {
                    content.to_string()
                } else {
                    serde_json::to_string_pretty(&v).unwrap_or(text)
                }
            }
            Err(_) => text,
        };

        Ok(ToolResult {
            success: true,
            output: pretty,
            error: None,
        })
    }
}

/// Query Honcho conclusions: semantic search over derived facts about users.
pub struct HonchoConclusionsTool {
    config: HonchoConfig,
    client: reqwest::Client,
}

impl HonchoConclusionsTool {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    fn base_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }
}

#[async_trait]
impl Tool for HonchoConclusionsTool {
    fn name(&self) -> &str {
        "honcho_conclusions"
    }

    fn description(&self) -> &str {
        "Search Honcho's derived conclusions (facts learned about users) using semantic search. Use to find specific learned facts or check what Honcho knows about a topic."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Semantic search query for conclusions"
                },
                "limit": {
                    "type": "integer",
                    "description": "Number of results to return (default 10)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("[memory.honcho] enabled = false".into()),
            });
        }

        let query = match args.get("query").and_then(|v| v.as_str()) {
            Some(q) if !q.trim().is_empty() => q,
            _ => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("Missing required parameter: query".into()),
                });
            }
        };

        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(10)
            .clamp(1, 100);

        let url = format!(
            "{}/workspaces/{}/conclusions/query",
            self.base_url(),
            self.config.workspace
        );

        let body = json!({
            "query": query,
            "top_k": limit,
        });

        let resp = match self.client.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho conclusions request failed: {e}")),
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho conclusions response body: {e}")),
                });
            }
        };

        if !status.is_success() {
            return Ok(ToolResult {
                success: false,
                output: text,
                error: Some(format!("HTTP {status}")),
            });
        }

        let pretty: String = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or(text),
            Err(_) => text,
        };

        Ok(ToolResult {
            success: true,
            output: pretty,
            error: None,
        })
    }
}

/// Search all messages in a Honcho workspace.
pub struct HonchoSearchTool {
    config: HonchoConfig,
    client: reqwest::Client,
}

impl HonchoSearchTool {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    fn base_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }
}

#[async_trait]
impl Tool for HonchoSearchTool {
    fn name(&self) -> &str {
        "honcho_search"
    }

    fn description(&self) -> &str {
        "Search all messages in the Honcho workspace. Use to find past conversations about a topic across all sessions."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "required": ["query"],
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Search query"
                },
                "limit": {
                    "type": "integer",
                    "description": "Number of results to return (default 10)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("[memory.honcho] enabled = false".into()),
            });
        }

        let query = match args.get("query").and_then(|v| v.as_str()) {
            Some(q) if !q.trim().is_empty() => q,
            _ => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some("Missing required parameter: query".into()),
                });
            }
        };

        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .unwrap_or(10)
            .clamp(1, 100);

        let url = format!(
            "{}/workspaces/{}/search",
            self.base_url(),
            self.config.workspace
        );

        let body = json!({
            "query": query,
            "limit": limit,
        });

        let resp = match self.client.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho search request failed: {e}")),
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho search response body: {e}")),
                });
            }
        };

        if !status.is_success() {
            return Ok(ToolResult {
                success: false,
                output: text,
                error: Some(format!("HTTP {status}")),
            });
        }

        let pretty: String = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or(text),
            Err(_) => text,
        };

        Ok(ToolResult {
            success: true,
            output: pretty,
            error: None,
        })
    }
}

/// Get a peer's card (structured user traits/facts) from Honcho.
pub struct HonchoPeerCardTool {
    config: HonchoConfig,
    client: reqwest::Client,
}

impl HonchoPeerCardTool {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    fn base_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }
}

#[async_trait]
impl Tool for HonchoPeerCardTool {
    fn name(&self) -> &str {
        "honcho_peer_card"
    }

    fn description(&self) -> &str {
        "Get a peer's card containing structured user traits and facts from Honcho. Use to retrieve the current known attributes about a user."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "peer_id": {
                    "type": "string",
                    "description": "Peer ID to get card for (default: master user from config)"
                },
                "target": {
                    "type": "string",
                    "description": "Get card for another peer from this peer's perspective"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("[memory.honcho] enabled = false".into()),
            });
        }

        let peer_id = args
            .get("peer_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&self.config.global_master_id);

        let mut url = format!(
            "{}/workspaces/{}/peers/{}/card",
            self.base_url(),
            self.config.workspace,
            peer_id
        );

        if let Some(target) = args.get("target").and_then(|v| v.as_str()) {
            if !target.trim().is_empty() {
                url = format!("{}?target={}", url, urlencoding::encode(target));
            }
        }

        let resp = match self.client.get(&url).send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho peer card request failed: {e}")),
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho peer card response body: {e}")),
                });
            }
        };

        if !status.is_success() {
            return Ok(ToolResult {
                success: false,
                output: text,
                error: Some(format!("HTTP {status}")),
            });
        }

        let pretty: String = match serde_json::from_str::<serde_json::Value>(&text) {
            Ok(v) => serde_json::to_string_pretty(&v).unwrap_or(text),
            Err(_) => text,
        };

        Ok(ToolResult {
            success: true,
            output: pretty,
            error: None,
        })
    }
}

/// Trigger Honcho's "dream" process: consolidation of messages into conclusions.
pub struct HonchoDreamTool {
    config: HonchoConfig,
    client: reqwest::Client,
}

impl HonchoDreamTool {
    pub fn new(config: HonchoConfig) -> Self {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(300))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { config, client }
    }

    fn base_url(&self) -> String {
        self.config.url.trim_end_matches('/').to_string()
    }
}

#[async_trait]
impl Tool for HonchoDreamTool {
    fn name(&self) -> &str {
        "honcho_dream"
    }

    fn description(&self) -> &str {
        "Trigger Honcho's memory consolidation ('dream') process. This analyzes accumulated messages and derives new conclusions about users. Use for manual maintenance or after bulk imports. Typically runs automatically via cron."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "dream_type": {
                    "type": "string",
                    "enum": ["messages", "conclusions", "both"],
                    "description": "What to consolidate: messages only, conclusions only, or both (default: both)"
                },
                "collection": {
                    "type": "string",
                    "description": "Specific collection to dream about (optional)"
                }
            }
        })
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if !self.config.enabled {
            return Ok(ToolResult {
                success: false,
                output: String::new(),
                error: Some("[memory.honcho] enabled = false".into()),
            });
        }

        let dream_type = args
            .get("dream_type")
            .and_then(|v| v.as_str())
            .unwrap_or("both");

        let url = format!(
            "{}/workspaces/{}/schedule_dream",
            self.base_url(),
            self.config.workspace
        );

        let mut body = json!({
            "dream_type": dream_type,
        });

        if let Some(collection) = args.get("collection").and_then(|v| v.as_str()) {
            if !collection.trim().is_empty() {
                body["collection"] = json!(collection);
            }
        }

        let resp = match self.client.post(&url).json(&body).send().await {
            Ok(r) => r,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho dream request failed: {e}")),
                });
            }
        };

        let status = resp.status();
        let text = match resp.text().await {
            Ok(t) => t,
            Err(e) => {
                return Ok(ToolResult {
                    success: false,
                    output: String::new(),
                    error: Some(format!("Honcho dream response body: {e}")),
                });
            }
        };

        if !status.is_success() {
            return Ok(ToolResult {
                success: false,
                output: text,
                error: Some(format!("HTTP {status}")),
            });
        }

        let output = if text.trim().is_empty() {
            format!(
                "Dream process scheduled successfully (type: {})",
                dream_type
            )
        } else {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(v) => serde_json::to_string_pretty(&v).unwrap_or(text),
                Err(_) => text,
            }
        };

        Ok(ToolResult {
            success: true,
            output,
            error: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_names_are_stable() {
        let cfg = HonchoConfig {
            enabled: false,
            ..HonchoConfig::default()
        };
        let list = HonchoWorkspacesListTool::new(cfg.clone());
        assert_eq!(list.name(), "honcho_workspaces_list");

        let mem = Arc::new(HonchoMemory::new(HonchoConfig::default()));
        let r = HonchoRetrieveTool::new(mem);
        assert_eq!(r.name(), "honcho_retrieve");

        let chat = HonchoChatTool::new(cfg.clone());
        assert_eq!(chat.name(), "honcho_chat");

        let conclusions = HonchoConclusionsTool::new(cfg.clone());
        assert_eq!(conclusions.name(), "honcho_conclusions");

        let search = HonchoSearchTool::new(cfg.clone());
        assert_eq!(search.name(), "honcho_search");

        let peer_card = HonchoPeerCardTool::new(cfg.clone());
        assert_eq!(peer_card.name(), "honcho_peer_card");

        let dream = HonchoDreamTool::new(cfg);
        assert_eq!(dream.name(), "honcho_dream");
    }
}

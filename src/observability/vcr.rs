//! VCR pattern for offline LLM testing (Universal AI Stack P4).
//!
//! Records LLM responses to fixtures and replays them in tests,
//! enabling deterministic testing without API calls.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

/// A recorded LLM interaction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Recording {
    /// Hash of the request (system + user prompt).
    pub request_hash: String,
    /// Model used.
    pub model: String,
    /// Recorded response text.
    pub response: String,
    /// Timestamp of recording.
    pub recorded_at: String,
}

/// VCR cassette containing multiple recordings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Cassette {
    pub name: String,
    pub recordings: Vec<Recording>,
}

impl Cassette {
    /// Create a new empty cassette.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            recordings: Vec::new(),
        }
    }

    /// Load a cassette from a JSON file.
    pub fn load(path: &Path) -> anyhow::Result<Self> {
        let content = std::fs::read_to_string(path)?;
        let cassette: Cassette = serde_json::from_str(&content)?;
        Ok(cassette)
    }

    /// Save the cassette to a JSON file.
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        let content = serde_json::to_string_pretty(self)?;
        std::fs::write(path, content)?;
        Ok(())
    }

    /// Find a recording by request hash.
    pub fn find(&self, request_hash: &str) -> Option<&Recording> {
        self.recordings
            .iter()
            .find(|r| r.request_hash == request_hash)
    }

    /// Add a recording.
    pub fn record(&mut self, recording: Recording) {
        if self.find(&recording.request_hash).is_none() {
            self.recordings.push(recording);
        }
    }
}

/// Compute a hash for an LLM request.
pub fn hash_request(system: &str, user: &str, model: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    system.hash(&mut hasher);
    user.hash(&mut hasher);
    model.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// VCR mode for test execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VcrMode {
    /// Replay from cassette, fail if not found.
    Replay,
    /// Record new interactions, replay existing.
    Record,
    /// Bypass VCR, make real API calls.
    Passthrough,
}

/// Thread-safe VCR recorder/player.
pub struct Vcr {
    cassette: Mutex<Cassette>,
    mode: VcrMode,
    cassette_path: Option<std::path::PathBuf>,
}

impl Vcr {
    /// Create a new VCR in replay mode with a loaded cassette.
    pub fn replay(cassette: Cassette) -> Self {
        Self {
            cassette: Mutex::new(cassette),
            mode: VcrMode::Replay,
            cassette_path: None,
        }
    }

    /// Create a new VCR in record mode.
    pub fn record(name: impl Into<String>, path: impl Into<std::path::PathBuf>) -> Self {
        let path = path.into();
        let cassette = if path.exists() {
            Cassette::load(&path).unwrap_or_else(|_| Cassette::new(name))
        } else {
            Cassette::new(name)
        };

        Self {
            cassette: Mutex::new(cassette),
            mode: VcrMode::Record,
            cassette_path: Some(path),
        }
    }

    /// Create a passthrough VCR (no recording/replay).
    pub fn passthrough() -> Self {
        Self {
            cassette: Mutex::new(Cassette::default()),
            mode: VcrMode::Passthrough,
            cassette_path: None,
        }
    }

    /// Get the VCR mode.
    pub fn mode(&self) -> VcrMode {
        self.mode
    }

    /// Try to replay a recorded response.
    pub fn replay_response(&self, system: &str, user: &str, model: &str) -> Option<String> {
        if self.mode == VcrMode::Passthrough {
            return None;
        }

        let hash = hash_request(system, user, model);
        let cassette = self.cassette.lock().ok()?;
        cassette.find(&hash).map(|r| r.response.clone())
    }

    /// Record a new response.
    pub fn record_response(&self, system: &str, user: &str, model: &str, response: &str) {
        if self.mode != VcrMode::Record {
            return;
        }

        let recording = Recording {
            request_hash: hash_request(system, user, model),
            model: model.to_string(),
            response: response.to_string(),
            recorded_at: chrono::Utc::now().to_rfc3339(),
        };

        if let Ok(mut cassette) = self.cassette.lock() {
            cassette.record(recording);
        }
    }

    /// Save the cassette (if in record mode).
    pub fn save(&self) -> anyhow::Result<()> {
        if let (VcrMode::Record, Some(path)) = (self.mode, &self.cassette_path) {
            let cassette = self.cassette.lock().map_err(|e| anyhow::anyhow!("{e}"))?;
            cassette.save(path)?;
        }
        Ok(())
    }
}

impl Drop for Vcr {
    fn drop(&mut self) {
        let _ = self.save();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_request_deterministic() {
        let h1 = hash_request("sys", "user", "gpt-4");
        let h2 = hash_request("sys", "user", "gpt-4");
        assert_eq!(h1, h2);
    }

    #[test]
    fn cassette_record_and_find() {
        let mut cassette = Cassette::new("test");
        let recording = Recording {
            request_hash: "abc123".into(),
            model: "gpt-4".into(),
            response: "Hello".into(),
            recorded_at: "2024-01-01T00:00:00Z".into(),
        };
        cassette.record(recording);

        assert!(cassette.find("abc123").is_some());
        assert!(cassette.find("xyz").is_none());
    }
}

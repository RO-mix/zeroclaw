//! Peer cards — compact profile facts (Universal AI Stack P1, Honcho-style).
//!
//! A peer card holds up to `MAX_FACTS` short facts for quick context injection.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Maximum number of facts in a peer card.
pub const MAX_FACTS: usize = 40;

/// Compact profile facts for a peer (user or agent).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeerCard {
    pub peer_id: String,
    /// Short factual statements (capped at [`MAX_FACTS`]).
    pub facts: Vec<String>,
    /// Last update timestamp.
    pub updated_at: DateTime<Utc>,
}

impl PeerCard {
    /// Create an empty peer card.
    pub fn new(peer_id: impl Into<String>) -> Self {
        Self {
            peer_id: peer_id.into(),
            facts: Vec::new(),
            updated_at: Utc::now(),
        }
    }

    /// Add a fact, enforcing [`MAX_FACTS`] limit (oldest evicted).
    pub fn add_fact(&mut self, fact: impl Into<String>) {
        let f = fact.into();
        if self.facts.len() >= MAX_FACTS {
            self.facts.remove(0);
        }
        self.facts.push(f);
        self.updated_at = Utc::now();
    }

    /// Replace all facts (truncates to [`MAX_FACTS`]).
    pub fn set_facts(&mut self, facts: Vec<String>) {
        self.facts = facts.into_iter().take(MAX_FACTS).collect();
        self.updated_at = Utc::now();
    }

    /// Render as bullet list for LLM context injection.
    #[must_use]
    pub fn as_context(&self) -> String {
        self.facts
            .iter()
            .map(|f| format!("- {f}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Number of facts.
    #[must_use]
    pub fn len(&self) -> usize {
        self.facts.len()
    }

    /// True if no facts.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.facts.is_empty()
    }
}

/// Async store for peer cards.
#[async_trait::async_trait]
pub trait PeerCardStore: Send + Sync {
    /// Get or create a peer card.
    async fn get(&self, peer_id: &str) -> anyhow::Result<PeerCard>;

    /// Save a peer card.
    async fn save(&self, card: &PeerCard) -> anyhow::Result<()>;

    /// Delete a peer card.
    async fn delete(&self, peer_id: &str) -> anyhow::Result<bool>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_card_evicts_oldest() {
        let mut card = PeerCard::new("u1");
        for i in 0..50 {
            card.add_fact(format!("fact-{i}"));
        }
        assert_eq!(card.len(), MAX_FACTS);
        assert!(card.facts[0].contains("10"));
    }

    #[test]
    fn as_context_format() {
        let mut card = PeerCard::new("u1");
        card.add_fact("Likes Rust");
        card.add_fact("Lives in Berlin");
        let ctx = card.as_context();
        assert!(ctx.contains("- Likes Rust"));
        assert!(ctx.contains("- Lives in Berlin"));
    }
}

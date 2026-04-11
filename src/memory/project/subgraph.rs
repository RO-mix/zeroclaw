//! Subgraph definitions for logical data partitioning.
//!
//! A subgraph represents a logical partition within a project's knowledge graph.
//! Each subgraph can have its own schema, vector collection, and cross-reference rules.
//!
//! # Default Subgraphs
//!
//! | Subgraph | Purpose | Has Vectors | Schema |
//! |----------|---------|-------------|--------|
//! | `knowledge` | Domain entities from documents | Yes | Domain-specific |
//! | `cognitive` | Observations, peer cards | Yes | Cognitive |
//! | `planner` | AND/OR task trees | No | Planner |
//! | `documents` | Document metadata, chunks | Yes | Documents |

use serde::{Deserialize, Serialize};

/// A logical partition within a project's knowledge graph.
///
/// Subgraphs enable:
/// - Schema isolation (different entity/relation types per subgraph)
/// - Vector collection separation (dedicated Qdrant collections)
/// - Controlled cross-references (explicit allowed relations)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Subgraph {
    /// Unique identifier (e.g., "knowledge", "cognitive").
    pub id: String,

    /// Human-readable name.
    pub name: String,

    /// Schema name for validation (e.g., "open", "court_v1", "planner").
    pub schema: String,

    /// Description of the subgraph's purpose.
    pub description: String,

    /// Whether this subgraph has an associated Qdrant vector collection.
    pub has_vectors: bool,

    /// IDs of subgraphs that can be referenced from this one.
    pub cross_refs: Vec<String>,
}

impl Subgraph {
    /// Create a new subgraph definition.
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        schema: impl Into<String>,
        description: impl Into<String>,
        has_vectors: bool,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            schema: schema.into(),
            description: description.into(),
            has_vectors,
            cross_refs: Vec::new(),
        }
    }

    /// Add allowed cross-reference targets.
    #[must_use]
    pub fn with_cross_refs(mut self, refs: Vec<String>) -> Self {
        self.cross_refs = refs;
        self
    }

    /// Get the default set of subgraphs for a new project.
    pub fn default_set() -> Vec<Self> {
        vec![
            Self::new(
                "knowledge",
                "Knowledge Graph",
                "open",
                "Domain entities extracted from documents",
                true,
            )
            .with_cross_refs(vec!["documents".into()]),
            Self::new(
                "cognitive",
                "Cognitive Memory",
                "cognitive",
                "Observations, conclusions, and peer cards",
                true,
            )
            .with_cross_refs(vec!["knowledge".into()]),
            Self::new(
                "planner",
                "Task Planner",
                "planner",
                "AND/OR task decomposition trees",
                false,
            )
            .with_cross_refs(vec!["knowledge".into()]),
            Self::new(
                "documents",
                "Document Store",
                "documents",
                "Document metadata and text chunks",
                true,
            ),
        ]
    }
}

/// Well-known subgraph types.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubgraphType {
    /// Domain entities from documents.
    Knowledge,
    /// Observations, peer cards, conclusions.
    Cognitive,
    /// AND/OR task trees.
    Planner,
    /// Document metadata and chunks.
    Documents,
}

impl SubgraphType {
    /// Get the string identifier for this subgraph type.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Knowledge => "knowledge",
            Self::Cognitive => "cognitive",
            Self::Planner => "planner",
            Self::Documents => "documents",
        }
    }

    /// Parse a subgraph type from a string.
    pub fn from_str(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "knowledge" => Some(Self::Knowledge),
            "cognitive" => Some(Self::Cognitive),
            "planner" => Some(Self::Planner),
            "documents" => Some(Self::Documents),
            _ => None,
        }
    }

    /// Get all standard subgraph types.
    pub fn all() -> &'static [Self] {
        &[
            Self::Knowledge,
            Self::Cognitive,
            Self::Planner,
            Self::Documents,
        ]
    }
}

impl std::fmt::Display for SubgraphType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_subgraph_serialization_roundtrip() {
        let sg = Subgraph {
            id: "knowledge".into(),
            name: "Knowledge Graph".into(),
            schema: "court_v1".into(),
            description: "Domain entities".into(),
            has_vectors: true,
            cross_refs: vec!["cognitive".into()],
        };

        let json = serde_json::to_string(&sg).unwrap();
        let parsed: Subgraph = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.id, "knowledge");
        assert_eq!(parsed.schema, "court_v1");
        assert!(parsed.has_vectors);
        assert_eq!(parsed.cross_refs.len(), 1);
    }

    #[test]
    fn test_subgraph_type_conversion() {
        assert_eq!(SubgraphType::Knowledge.as_str(), "knowledge");
        assert_eq!(SubgraphType::Cognitive.as_str(), "cognitive");
        assert_eq!(SubgraphType::Planner.as_str(), "planner");
        assert_eq!(SubgraphType::Documents.as_str(), "documents");
    }

    #[test]
    fn test_subgraph_type_from_str() {
        assert_eq!(
            SubgraphType::from_str("knowledge"),
            Some(SubgraphType::Knowledge)
        );
        assert_eq!(
            SubgraphType::from_str("PLANNER"),
            Some(SubgraphType::Planner)
        );
        assert_eq!(SubgraphType::from_str("unknown"), None);
    }

    #[test]
    fn test_default_subgraphs() {
        let defaults = Subgraph::default_set();

        assert_eq!(defaults.len(), 4);
        assert!(defaults.iter().any(|s| s.id == "knowledge"));
        assert!(defaults.iter().any(|s| s.id == "cognitive"));
        assert!(defaults.iter().any(|s| s.id == "planner"));
        assert!(defaults.iter().any(|s| s.id == "documents"));
    }

    #[test]
    fn test_default_subgraph_properties() {
        let defaults = Subgraph::default_set();

        let knowledge = defaults.iter().find(|s| s.id == "knowledge").unwrap();
        assert!(knowledge.has_vectors);
        assert!(knowledge.cross_refs.contains(&"documents".into()));

        let planner = defaults.iter().find(|s| s.id == "planner").unwrap();
        assert!(!planner.has_vectors);
    }

    #[test]
    fn test_subgraph_builder() {
        let sg = Subgraph::new("custom", "Custom Graph", "open", "Custom subgraph", true)
            .with_cross_refs(vec!["knowledge".into(), "documents".into()]);

        assert_eq!(sg.id, "custom");
        assert_eq!(sg.cross_refs.len(), 2);
    }

    #[test]
    fn test_subgraph_type_all() {
        let all = SubgraphType::all();
        assert_eq!(all.len(), 4);
    }

    #[test]
    fn test_subgraph_type_display() {
        assert_eq!(format!("{}", SubgraphType::Knowledge), "knowledge");
    }
}

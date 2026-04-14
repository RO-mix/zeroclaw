//! Deterministic policy for `graph_rag` BFS expansion (ADR-005 online trust rules).

/// Policy for filtering Grafeo BFS expansion rows before they become memory entries.
#[derive(Clone, Debug)]
pub struct GraphRagBridgePolicy {
    /// When non-empty, only these `type(r)` values pass (ASCII case-insensitive match).
    pub rel_type_allowlist: Vec<String>,
    /// Minimum `b.confidence` for expanded entities.
    pub min_entity_confidence: f64,
}

impl GraphRagBridgePolicy {
    /// `true` if `rel_type` is allowed (or allowlist is empty = all types).
    pub fn rel_type_allowed(&self, rel_type: &str) -> bool {
        if self.rel_type_allowlist.is_empty() {
            return true;
        }
        let rt = rel_type.trim();
        self.rel_type_allowlist
            .iter()
            .any(|a| a.trim().eq_ignore_ascii_case(rt))
    }

    /// `Ok(())` if the row should be kept; `Err(reason)` is a short static tag for logs.
    pub fn check_expansion(
        &self,
        rel_type: &str,
        entity_confidence: f64,
    ) -> Result<(), &'static str> {
        if !self.rel_type_allowed(rel_type) {
            return Err("rel_type_not_allowlisted");
        }
        if entity_confidence < self.min_entity_confidence {
            return Err("below_min_confidence");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_allowlist_allows_all_rel_types() {
        let p = GraphRagBridgePolicy {
            rel_type_allowlist: vec![],
            min_entity_confidence: 0.0,
        };
        assert!(p.check_expansion("RELATED", 0.5).is_ok());
    }

    #[test]
    fn allowlist_filters() {
        let p = GraphRagBridgePolicy {
            rel_type_allowlist: vec!["SUPPORTS".into()],
            min_entity_confidence: 0.0,
        };
        assert!(p.check_expansion("SUPPORTS", 0.5).is_ok());
        assert_eq!(
            p.check_expansion("OTHER", 0.5),
            Err("rel_type_not_allowlisted")
        );
    }

    #[test]
    fn min_confidence_filters() {
        let p = GraphRagBridgePolicy {
            rel_type_allowlist: vec![],
            min_entity_confidence: 0.5,
        };
        assert!(p.check_expansion("X", 0.6).is_ok());
        assert_eq!(p.check_expansion("X", 0.4), Err("below_min_confidence"));
    }
}

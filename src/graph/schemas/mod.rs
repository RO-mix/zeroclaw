//! Schema management for the graph subsystem.
//!
//! Defines entity types, relation types, and their properties for different
//! graph schemas (OpenSchema for knowledge graphs, PlannerSchema for AND/OR trees).
//!
//! # Domain Schemas
//!
//! Custom domain schemas can be loaded from YAML files using [`DomainSchema`].
//! See [`domain_schema`] module for the YAML format.

mod domain_schema;
mod manager;
mod open_schema;
mod planner_schema;

pub use domain_schema::{DomainSchema, DomainSchemaWrapper, ExtractionHint};
pub use manager::SchemaManager;
pub use open_schema::OpenSchema;
pub use planner_schema::PlannerSchema;

use serde::{Deserialize, Serialize};

use super::error::GraphResult;

/// Trait for graph schemas.
///
/// A schema defines the entity types, relation types, and their properties
/// that can exist in a graph.
pub trait GraphSchema: Send + Sync {
    /// Schema name (e.g., "open", "planner").
    fn name(&self) -> &str;

    /// Get all entity type definitions.
    fn entity_types(&self) -> &[EntityTypeDef];

    /// Get all relation type definitions.
    fn relation_types(&self) -> &[RelationTypeDef];

    /// Validate an entity against this schema.
    fn validate_entity(&self, entity_type: &str, properties: &serde_json::Value)
    -> GraphResult<()>;

    /// Validate a relation against this schema.
    fn validate_relation(
        &self,
        relation_type: &str,
        source_type: &str,
        target_type: &str,
    ) -> GraphResult<()>;
}

/// Definition of an entity type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityTypeDef {
    /// Type name (used as node label in Grafeo).
    pub name: String,

    /// Human-readable description.
    pub description: String,

    /// Required properties.
    pub required_properties: Vec<PropertyDef>,

    /// Optional properties.
    pub optional_properties: Vec<PropertyDef>,
}

/// Definition of a relation type.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationTypeDef {
    /// Relation type name (used as relationship type in Grafeo).
    pub name: String,

    /// Human-readable description.
    pub description: String,

    /// Allowed source entity types (empty = any).
    pub source_types: Vec<String>,

    /// Allowed target entity types (empty = any).
    pub target_types: Vec<String>,

    /// Properties on the relation.
    pub properties: Vec<PropertyDef>,
}

/// Definition of a property.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PropertyDef {
    /// Property name.
    pub name: String,

    /// Property type.
    pub prop_type: PropertyType,

    /// Human-readable description.
    pub description: String,
}

/// Property types supported in schemas.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PropertyType {
    String,
    Integer,
    Float,
    Boolean,
    DateTime,
    Json,
    StringArray,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn property_type_serialization() {
        assert_eq!(
            serde_json::to_string(&PropertyType::String).unwrap(),
            "\"string\""
        );
        assert_eq!(
            serde_json::to_string(&PropertyType::StringArray).unwrap(),
            "\"string_array\""
        );
    }

    #[test]
    fn entity_type_def_serialization() {
        let def = EntityTypeDef {
            name: "Person".to_string(),
            description: "A person entity".to_string(),
            required_properties: vec![PropertyDef {
                name: "name".to_string(),
                prop_type: PropertyType::String,
                description: "Person's name".to_string(),
            }],
            optional_properties: vec![],
        };

        let json = serde_json::to_string(&def).unwrap();
        let parsed: EntityTypeDef = serde_json::from_str(&json).unwrap();
        assert_eq!(parsed.name, "Person");
    }
}

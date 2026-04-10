//! OpenSchema - dynamic schema for LLM-extracted knowledge graphs.
//!
//! Allows any entity and relation types, with minimal constraints.
//! Suitable for general-purpose knowledge extraction.

use super::{EntityTypeDef, GraphSchema, PropertyDef, PropertyType, RelationTypeDef};
use crate::graph::error::{GraphError, GraphResult};

/// Open schema for dynamic knowledge graphs.
///
/// This schema is permissive - it defines common entity types but allows
/// any type to be created. Validation is minimal.
pub struct OpenSchema {
    entity_types: Vec<EntityTypeDef>,
    relation_types: Vec<RelationTypeDef>,
}

impl OpenSchema {
    pub fn new() -> Self {
        Self {
            entity_types: Self::default_entity_types(),
            relation_types: Self::default_relation_types(),
        }
    }

    fn default_entity_types() -> Vec<EntityTypeDef> {
        vec![
            EntityTypeDef {
                name: "Entity".to_string(),
                description: "Generic entity (base type)".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Entity name".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "description".to_string(),
                        prop_type: PropertyType::String,
                        description: "Entity description".to_string(),
                    },
                    PropertyDef {
                        name: "aliases".to_string(),
                        prop_type: PropertyType::StringArray,
                        description: "Alternative names".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Person".to_string(),
                description: "A person or individual".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Person's name".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "title".to_string(),
                        prop_type: PropertyType::String,
                        description: "Job title or role".to_string(),
                    },
                    PropertyDef {
                        name: "organization".to_string(),
                        prop_type: PropertyType::String,
                        description: "Associated organization".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Organization".to_string(),
                description: "A company, institution, or group".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Organization name".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "type".to_string(),
                        prop_type: PropertyType::String,
                        description: "Organization type (company, nonprofit, etc.)".to_string(),
                    },
                    PropertyDef {
                        name: "industry".to_string(),
                        prop_type: PropertyType::String,
                        description: "Industry or sector".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Concept".to_string(),
                description: "An abstract concept or idea".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Concept name".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "domain".to_string(),
                        prop_type: PropertyType::String,
                        description: "Knowledge domain".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Event".to_string(),
                description: "An event or occurrence".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Event name".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "date".to_string(),
                        prop_type: PropertyType::DateTime,
                        description: "Event date".to_string(),
                    },
                    PropertyDef {
                        name: "location".to_string(),
                        prop_type: PropertyType::String,
                        description: "Event location".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Location".to_string(),
                description: "A physical or virtual location".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Location name".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "type".to_string(),
                        prop_type: PropertyType::String,
                        description: "Location type (city, country, etc.)".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Document".to_string(),
                description: "A document or text source".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Document title".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "url".to_string(),
                        prop_type: PropertyType::String,
                        description: "Document URL".to_string(),
                    },
                    PropertyDef {
                        name: "content_hash".to_string(),
                        prop_type: PropertyType::String,
                        description: "Content hash for change detection".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Chunk".to_string(),
                description: "A text chunk from a document".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Chunk identifier".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "content".to_string(),
                        prop_type: PropertyType::String,
                        description: "Chunk text content".to_string(),
                    },
                    PropertyDef {
                        name: "position".to_string(),
                        prop_type: PropertyType::Integer,
                        description: "Position in document".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "Community".to_string(),
                description: "A cluster of related entities (from Louvain)".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Community name/summary".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "summary".to_string(),
                        prop_type: PropertyType::String,
                        description: "LLM-generated summary".to_string(),
                    },
                    PropertyDef {
                        name: "member_count".to_string(),
                        prop_type: PropertyType::Integer,
                        description: "Number of member entities".to_string(),
                    },
                ],
            },
        ]
    }

    fn default_relation_types() -> Vec<RelationTypeDef> {
        vec![
            RelationTypeDef {
                name: "RELATED_TO".to_string(),
                description: "Generic relation".to_string(),
                source_types: vec![],
                target_types: vec![],
                properties: vec![],
            },
            RelationTypeDef {
                name: "WORKS_FOR".to_string(),
                description: "Employment relation".to_string(),
                source_types: vec!["Person".to_string()],
                target_types: vec!["Organization".to_string()],
                properties: vec![
                    PropertyDef {
                        name: "role".to_string(),
                        prop_type: PropertyType::String,
                        description: "Job role".to_string(),
                    },
                ],
            },
            RelationTypeDef {
                name: "KNOWS".to_string(),
                description: "Personal acquaintance".to_string(),
                source_types: vec!["Person".to_string()],
                target_types: vec!["Person".to_string()],
                properties: vec![],
            },
            RelationTypeDef {
                name: "LOCATED_IN".to_string(),
                description: "Location containment".to_string(),
                source_types: vec![],
                target_types: vec!["Location".to_string()],
                properties: vec![],
            },
            RelationTypeDef {
                name: "PART_OF".to_string(),
                description: "Part-whole relation".to_string(),
                source_types: vec![],
                target_types: vec![],
                properties: vec![],
            },
            RelationTypeDef {
                name: "MENTIONS".to_string(),
                description: "Document mentions entity".to_string(),
                source_types: vec!["Document".to_string(), "Chunk".to_string()],
                target_types: vec![],
                properties: vec![],
            },
            RelationTypeDef {
                name: "HAS_CHUNK".to_string(),
                description: "Document contains chunk".to_string(),
                source_types: vec!["Document".to_string()],
                target_types: vec!["Chunk".to_string()],
                properties: vec![],
            },
            RelationTypeDef {
                name: "MEMBER_OF".to_string(),
                description: "Entity belongs to community".to_string(),
                source_types: vec![],
                target_types: vec!["Community".to_string()],
                properties: vec![],
            },
        ]
    }
}

impl Default for OpenSchema {
    fn default() -> Self {
        Self::new()
    }
}

impl GraphSchema for OpenSchema {
    fn name(&self) -> &str {
        "open"
    }

    fn entity_types(&self) -> &[EntityTypeDef] {
        &self.entity_types
    }

    fn relation_types(&self) -> &[RelationTypeDef] {
        &self.relation_types
    }

    fn validate_entity(&self, entity_type: &str, properties: &serde_json::Value) -> GraphResult<()> {
        // OpenSchema is permissive - just check that name exists
        if !properties.get("name").is_some_and(|v| v.is_string()) {
            return Err(GraphError::schema(format!(
                "Entity type '{}' requires 'name' property",
                entity_type
            )));
        }
        Ok(())
    }

    fn validate_relation(
        &self,
        _relation_type: &str,
        _source_type: &str,
        _target_type: &str,
    ) -> GraphResult<()> {
        // OpenSchema allows any relation between any types
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_name() {
        let schema = OpenSchema::new();
        assert_eq!(schema.name(), "open");
    }

    #[test]
    fn has_default_entity_types() {
        let schema = OpenSchema::new();
        let types = schema.entity_types();

        let names: Vec<_> = types.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"Entity"));
        assert!(names.contains(&"Person"));
        assert!(names.contains(&"Organization"));
        assert!(names.contains(&"Concept"));
        assert!(names.contains(&"Document"));
        assert!(names.contains(&"Chunk"));
        assert!(names.contains(&"Community"));
    }

    #[test]
    fn has_default_relation_types() {
        let schema = OpenSchema::new();
        let types = schema.relation_types();

        let names: Vec<_> = types.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"RELATED_TO"));
        assert!(names.contains(&"WORKS_FOR"));
        assert!(names.contains(&"MENTIONS"));
        assert!(names.contains(&"HAS_CHUNK"));
    }

    #[test]
    fn validate_entity_requires_name() {
        let schema = OpenSchema::new();

        // Valid - has name
        let props = serde_json::json!({"name": "Test"});
        assert!(schema.validate_entity("Person", &props).is_ok());

        // Invalid - no name
        let props = serde_json::json!({"title": "CEO"});
        assert!(schema.validate_entity("Person", &props).is_err());
    }

    #[test]
    fn validate_relation_is_permissive() {
        let schema = OpenSchema::new();

        // Any relation type between any entity types is allowed
        assert!(schema.validate_relation("CUSTOM", "Foo", "Bar").is_ok());
        assert!(schema.validate_relation("WORKS_FOR", "Person", "Organization").is_ok());
    }
}

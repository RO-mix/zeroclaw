//! Domain-specific schemas loaded from YAML files.
//!
//! Allows defining custom entity types, relation types, and extraction hints
//! for specific domains (e.g., court cases, research papers, medical records).
//!
//! # Example YAML Schema
//!
//! ```yaml
//! id: court_v1
//! name: Court Case Schema
//! version: "1.0.0"
//! entity_types:
//!   - name: Person
//!     description: "A person involved in the case"
//!     required_properties:
//!       - name: name
//!         prop_type: string
//!     optional_properties:
//!       - name: role
//!         prop_type: string
//! relation_types:
//!   - name: REPRESENTS
//!     source_types: [Person]
//!     target_types: [Person, Organization]
//! extraction_hints:
//!   - entity_type: Person
//!     keywords: ["истец", "ответчик", "судья"]
//! ```

use serde::{Deserialize, Serialize};
use std::path::Path;

use super::{EntityTypeDef, GraphSchema, PropertyDef, PropertyType, RelationTypeDef};
use crate::graph::error::{GraphError, GraphResult};

/// A domain-specific schema loaded from YAML.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainSchema {
    /// Unique schema identifier (e.g., "court_v1").
    pub id: String,

    /// Human-readable name.
    pub name: String,

    /// Schema version (semver).
    pub version: String,

    /// Entity type definitions.
    #[serde(default)]
    pub entity_types: Vec<DomainEntityType>,

    /// Relation type definitions.
    #[serde(default)]
    pub relation_types: Vec<DomainRelationType>,

    /// Extraction hints for LLM-based entity extraction.
    #[serde(default)]
    pub extraction_hints: Vec<ExtractionHint>,
}

/// Entity type definition in domain schema YAML.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainEntityType {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required_properties: Vec<DomainProperty>,
    #[serde(default)]
    pub optional_properties: Vec<DomainProperty>,
}

/// Property definition in domain schema YAML.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainProperty {
    pub name: String,
    #[serde(default = "default_prop_type")]
    pub prop_type: String,
    #[serde(default)]
    pub description: String,
}

fn default_prop_type() -> String {
    "string".to_string()
}

/// Relation type definition in domain schema YAML.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DomainRelationType {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub source_types: Vec<String>,
    #[serde(default)]
    pub target_types: Vec<String>,
    #[serde(default)]
    pub properties: Vec<DomainProperty>,
}

/// Hints for LLM-based entity extraction.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractionHint {
    /// Entity type this hint applies to.
    pub entity_type: String,

    /// Keywords that suggest this entity type (for keyword-based pre-filtering).
    #[serde(default)]
    pub keywords: Vec<String>,

    /// Regex patterns that match this entity type.
    #[serde(default)]
    pub patterns: Vec<String>,

    /// Example entities for few-shot prompting.
    #[serde(default)]
    pub examples: Vec<String>,
}

impl DomainSchema {
    /// Load a domain schema from a YAML file.
    pub fn from_yaml_file(path: &Path) -> GraphResult<Self> {
        let content = std::fs::read_to_string(path).map_err(|e| {
            GraphError::schema(format!(
                "Failed to read schema file {}: {}",
                path.display(),
                e
            ))
        })?;

        Self::from_yaml(&content)
    }

    /// Parse a domain schema from YAML string.
    pub fn from_yaml(yaml: &str) -> GraphResult<Self> {
        serde_yaml::from_str(yaml)
            .map_err(|e| GraphError::schema(format!("Failed to parse schema YAML: {e}")))
    }

    /// Convert to internal EntityTypeDef format.
    fn to_entity_type_defs(&self) -> Vec<EntityTypeDef> {
        self.entity_types
            .iter()
            .map(|et| EntityTypeDef {
                name: et.name.clone(),
                description: et.description.clone(),
                required_properties: et
                    .required_properties
                    .iter()
                    .map(|p| PropertyDef {
                        name: p.name.clone(),
                        prop_type: parse_property_type(&p.prop_type),
                        description: p.description.clone(),
                    })
                    .collect(),
                optional_properties: et
                    .optional_properties
                    .iter()
                    .map(|p| PropertyDef {
                        name: p.name.clone(),
                        prop_type: parse_property_type(&p.prop_type),
                        description: p.description.clone(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Convert to internal RelationTypeDef format.
    fn to_relation_type_defs(&self) -> Vec<RelationTypeDef> {
        self.relation_types
            .iter()
            .map(|rt| RelationTypeDef {
                name: rt.name.clone(),
                description: rt.description.clone(),
                source_types: rt.source_types.clone(),
                target_types: rt.target_types.clone(),
                properties: rt
                    .properties
                    .iter()
                    .map(|p| PropertyDef {
                        name: p.name.clone(),
                        prop_type: parse_property_type(&p.prop_type),
                        description: p.description.clone(),
                    })
                    .collect(),
            })
            .collect()
    }

    /// Get extraction hints for a specific entity type.
    pub fn hints_for_entity(&self, entity_type: &str) -> Option<&ExtractionHint> {
        self.extraction_hints
            .iter()
            .find(|h| h.entity_type == entity_type)
    }

    /// Get all entity type names.
    pub fn entity_type_names(&self) -> Vec<&str> {
        self.entity_types
            .iter()
            .map(|et| et.name.as_str())
            .collect()
    }

    /// Get all relation type names.
    pub fn relation_type_names(&self) -> Vec<&str> {
        self.relation_types
            .iter()
            .map(|rt| rt.name.as_str())
            .collect()
    }
}

/// Parse property type string to PropertyType enum.
fn parse_property_type(s: &str) -> PropertyType {
    match s.to_lowercase().as_str() {
        "string" | "str" | "text" => PropertyType::String,
        "integer" | "int" | "i64" => PropertyType::Integer,
        "float" | "f64" | "double" | "number" => PropertyType::Float,
        "boolean" | "bool" => PropertyType::Boolean,
        "datetime" | "date" | "timestamp" => PropertyType::DateTime,
        "json" | "object" | "map" => PropertyType::Json,
        "string_array" | "strings" | "list" => PropertyType::StringArray,
        _ => PropertyType::String,
    }
}

/// Wrapper to implement GraphSchema trait for DomainSchema.
pub struct DomainSchemaWrapper {
    schema: DomainSchema,
    entity_types: Vec<EntityTypeDef>,
    relation_types: Vec<RelationTypeDef>,
}

impl DomainSchemaWrapper {
    /// Create a new wrapper from a DomainSchema.
    pub fn new(schema: DomainSchema) -> Self {
        let entity_types = schema.to_entity_type_defs();
        let relation_types = schema.to_relation_type_defs();
        Self {
            schema,
            entity_types,
            relation_types,
        }
    }

    /// Get the underlying domain schema.
    pub fn domain_schema(&self) -> &DomainSchema {
        &self.schema
    }
}

impl GraphSchema for DomainSchemaWrapper {
    fn name(&self) -> &str {
        &self.schema.id
    }

    fn entity_types(&self) -> &[EntityTypeDef] {
        &self.entity_types
    }

    fn relation_types(&self) -> &[RelationTypeDef] {
        &self.relation_types
    }

    fn validate_entity(
        &self,
        entity_type: &str,
        properties: &serde_json::Value,
    ) -> GraphResult<()> {
        let type_def = self
            .entity_types
            .iter()
            .find(|t| t.name == entity_type)
            .ok_or_else(|| {
                GraphError::schema(format!(
                    "Unknown entity type '{}' in schema '{}'",
                    entity_type, self.schema.id
                ))
            })?;

        // Check required properties
        if let Some(obj) = properties.as_object() {
            for prop in &type_def.required_properties {
                if !obj.contains_key(&prop.name) {
                    return Err(GraphError::schema(format!(
                        "Missing required property '{}' for entity type '{}'",
                        prop.name, entity_type
                    )));
                }
            }
        }

        Ok(())
    }

    fn validate_relation(
        &self,
        relation_type: &str,
        source_type: &str,
        target_type: &str,
    ) -> GraphResult<()> {
        let rel_def = self
            .relation_types
            .iter()
            .find(|r| r.name == relation_type)
            .ok_or_else(|| {
                GraphError::schema(format!(
                    "Unknown relation type '{}' in schema '{}'",
                    relation_type, self.schema.id
                ))
            })?;

        // Check source type constraint
        if !rel_def.source_types.is_empty()
            && !rel_def.source_types.contains(&source_type.to_string())
        {
            return Err(GraphError::schema(format!(
                "Relation '{}' does not allow source type '{}'. Allowed: {:?}",
                relation_type, source_type, rel_def.source_types
            )));
        }

        // Check target type constraint
        if !rel_def.target_types.is_empty()
            && !rel_def.target_types.contains(&target_type.to_string())
        {
            return Err(GraphError::schema(format!(
                "Relation '{}' does not allow target type '{}'. Allowed: {:?}",
                relation_type, target_type, rel_def.target_types
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COURT_SCHEMA_YAML: &str = r#"
id: court_v1
name: Court Case Schema
version: "1.0.0"
entity_types:
  - name: Person
    description: "A person involved in the case"
    required_properties:
      - name: name
        prop_type: string
    optional_properties:
      - name: role
        prop_type: string
      - name: organization
        prop_type: string
  - name: Organization
    description: "An organization (court, company, etc.)"
    required_properties:
      - name: name
        prop_type: string
  - name: Document
    description: "A legal document"
    required_properties:
      - name: title
        prop_type: string
      - name: doc_type
        prop_type: string
  - name: LegalNorm
    description: "A legal norm or statute"
    required_properties:
      - name: reference
        prop_type: string
  - name: Fact
    description: "A factual claim"
    required_properties:
      - name: description
        prop_type: string
  - name: Evidence
    description: "Evidence supporting a fact"
    required_properties:
      - name: description
        prop_type: string
  - name: Claim
    description: "A legal claim or argument"
    required_properties:
      - name: description
        prop_type: string
relation_types:
  - name: PRECEDES
    description: "Document A precedes Document B chronologically"
    source_types: [Document]
    target_types: [Document]
  - name: PROVES
    description: "Evidence proves a Fact or Claim"
    source_types: [Evidence, Fact]
    target_types: [Fact, Claim]
  - name: CITES
    description: "Document cites a LegalNorm"
    source_types: [Document, Claim]
    target_types: [LegalNorm]
  - name: REPRESENTS
    description: "Person represents another Person or Organization"
    source_types: [Person]
    target_types: [Person, Organization]
  - name: WORKS_FOR
    description: "Person works for Organization"
    source_types: [Person]
    target_types: [Organization]
  - name: CONTRADICTS
    description: "Fact contradicts another Fact"
    source_types: [Fact]
    target_types: [Fact]
  - name: SUPPORTS
    description: "Fact supports a Claim"
    source_types: [Fact, Evidence]
    target_types: [Claim]
extraction_hints:
  - entity_type: Person
    keywords: ["истец", "ответчик", "судья", "представитель", "свидетель"]
    examples: ["Иванов И.И.", "ООО 'Рога и Копыта' в лице директора Петрова П.П."]
  - entity_type: LegalNorm
    keywords: ["статья", "пункт", "ГК РФ", "АПК РФ", "закон"]
    patterns: ["ст\\.?\\s*\\d+", "статья\\s+\\d+", "п\\.?\\s*\\d+"]
  - entity_type: Document
    keywords: ["исковое заявление", "решение", "определение", "протокол", "акт"]
"#;

    #[test]
    fn parse_court_schema() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();

        assert_eq!(schema.id, "court_v1");
        assert_eq!(schema.name, "Court Case Schema");
        assert_eq!(schema.version, "1.0.0");
        assert_eq!(schema.entity_types.len(), 7);
        assert_eq!(schema.relation_types.len(), 7);
        assert_eq!(schema.extraction_hints.len(), 3);
    }

    #[test]
    fn entity_type_names() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let names = schema.entity_type_names();

        assert!(names.contains(&"Person"));
        assert!(names.contains(&"Organization"));
        assert!(names.contains(&"Document"));
        assert!(names.contains(&"LegalNorm"));
        assert!(names.contains(&"Fact"));
        assert!(names.contains(&"Evidence"));
        assert!(names.contains(&"Claim"));
    }

    #[test]
    fn relation_type_names() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let names = schema.relation_type_names();

        assert!(names.contains(&"PRECEDES"));
        assert!(names.contains(&"PROVES"));
        assert!(names.contains(&"CITES"));
        assert!(names.contains(&"REPRESENTS"));
    }

    #[test]
    fn extraction_hints() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();

        let person_hints = schema.hints_for_entity("Person").unwrap();
        assert!(person_hints.keywords.contains(&"истец".to_string()));
        assert!(person_hints.keywords.contains(&"ответчик".to_string()));

        let norm_hints = schema.hints_for_entity("LegalNorm").unwrap();
        assert!(!norm_hints.patterns.is_empty());
    }

    #[test]
    fn graph_schema_trait_implementation() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        assert_eq!(wrapper.name(), "court_v1");
        assert_eq!(wrapper.entity_types().len(), 7);
        assert_eq!(wrapper.relation_types().len(), 7);
    }

    #[test]
    fn validate_entity_success() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        let props = serde_json::json!({ "name": "Иванов И.И." });
        assert!(wrapper.validate_entity("Person", &props).is_ok());
    }

    #[test]
    fn validate_entity_missing_required() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        let props = serde_json::json!({ "role": "plaintiff" });
        let result = wrapper.validate_entity("Person", &props);
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Missing required property")
        );
    }

    #[test]
    fn validate_entity_unknown_type() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        let props = serde_json::json!({});
        let result = wrapper.validate_entity("UnknownType", &props);
        assert!(result.is_err());
    }

    #[test]
    fn validate_relation_success() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        assert!(
            wrapper
                .validate_relation("REPRESENTS", "Person", "Organization")
                .is_ok()
        );
        assert!(
            wrapper
                .validate_relation("PRECEDES", "Document", "Document")
                .is_ok()
        );
    }

    #[test]
    fn validate_relation_invalid_source() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        let result = wrapper.validate_relation("REPRESENTS", "Document", "Person");
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("does not allow source type")
        );
    }

    #[test]
    fn validate_relation_invalid_target() {
        let schema = DomainSchema::from_yaml(COURT_SCHEMA_YAML).unwrap();
        let wrapper = DomainSchemaWrapper::new(schema);

        let result = wrapper.validate_relation("PRECEDES", "Document", "Person");
        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("does not allow target type")
        );
    }

    #[test]
    fn property_type_parsing() {
        assert_eq!(parse_property_type("string"), PropertyType::String);
        assert_eq!(parse_property_type("str"), PropertyType::String);
        assert_eq!(parse_property_type("integer"), PropertyType::Integer);
        assert_eq!(parse_property_type("int"), PropertyType::Integer);
        assert_eq!(parse_property_type("float"), PropertyType::Float);
        assert_eq!(parse_property_type("boolean"), PropertyType::Boolean);
        assert_eq!(parse_property_type("datetime"), PropertyType::DateTime);
        assert_eq!(parse_property_type("json"), PropertyType::Json);
        assert_eq!(
            parse_property_type("string_array"),
            PropertyType::StringArray
        );
        assert_eq!(parse_property_type("unknown"), PropertyType::String);
    }
}

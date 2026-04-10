//! Schema manager for registering and accessing graph schemas.

use std::collections::HashMap;
use std::sync::Arc;

use tracing::{debug, info};

use crate::graph::client::GrafeoClient;
use crate::graph::error::{GraphError, GraphResult};

use super::{
    DomainSchema, DomainSchemaWrapper, EntityTypeDef, GraphSchema, OpenSchema, PlannerSchema,
    RelationTypeDef,
};
use std::path::Path;

/// Manages graph schemas and provides validation.
pub struct SchemaManager {
    /// Registered schemas by name.
    schemas: HashMap<String, Arc<dyn GraphSchema>>,

    /// Default schema name.
    default_schema: String,
}

impl SchemaManager {
    /// Create a new schema manager with the specified default schema.
    pub fn new(default_schema: &str) -> GraphResult<Self> {
        let mut manager = Self {
            schemas: HashMap::new(),
            default_schema: default_schema.to_string(),
        };

        // Register built-in schemas
        manager.register(Arc::new(OpenSchema::new()));
        manager.register(Arc::new(PlannerSchema::new()));

        // Validate default schema exists
        if !manager.schemas.contains_key(default_schema) {
            return Err(GraphError::schema(format!(
                "Unknown default schema: {}. Available: {:?}",
                default_schema,
                manager.schemas.keys().collect::<Vec<_>>()
            )));
        }

        info!(
            default = default_schema,
            count = manager.schemas.len(),
            "Schema manager created"
        );

        Ok(manager)
    }

    /// Register a schema.
    pub fn register(&mut self, schema: Arc<dyn GraphSchema>) {
        let name = schema.name().to_string();
        debug!(schema = %name, "Registering schema");
        self.schemas.insert(name, schema);
    }

    /// Register a domain schema from a YAML file.
    ///
    /// # Arguments
    ///
    /// * `path` - Path to the YAML schema file
    ///
    /// # Returns
    ///
    /// The schema ID if successful.
    pub fn register_yaml(&mut self, path: &Path) -> GraphResult<String> {
        let domain_schema = DomainSchema::from_yaml_file(path)?;
        let schema_id = domain_schema.id.clone();
        let wrapper = DomainSchemaWrapper::new(domain_schema);
        self.register(Arc::new(wrapper));
        info!(schema = %schema_id, path = %path.display(), "Registered domain schema from YAML");
        Ok(schema_id)
    }

    /// Register a domain schema from a YAML string.
    ///
    /// # Arguments
    ///
    /// * `yaml` - YAML content as string
    ///
    /// # Returns
    ///
    /// The schema ID if successful.
    pub fn register_yaml_str(&mut self, yaml: &str) -> GraphResult<String> {
        let domain_schema = DomainSchema::from_yaml(yaml)?;
        let schema_id = domain_schema.id.clone();
        let wrapper = DomainSchemaWrapper::new(domain_schema);
        self.register(Arc::new(wrapper));
        info!(schema = %schema_id, "Registered domain schema from YAML string");
        Ok(schema_id)
    }

    /// Get a schema by name.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn GraphSchema>> {
        self.schemas.get(name)
    }

    /// Get the default schema.
    pub fn default_schema(&self) -> &Arc<dyn GraphSchema> {
        self.schemas
            .get(&self.default_schema)
            .expect("Default schema must exist")
    }

    /// Get all registered schema names.
    pub fn schema_names(&self) -> Vec<&str> {
        self.schemas.keys().map(|s| s.as_str()).collect()
    }

    /// Get all entity types from all schemas.
    pub fn all_entity_types(&self) -> Vec<&EntityTypeDef> {
        self.schemas
            .values()
            .flat_map(|s| s.entity_types())
            .collect()
    }

    /// Get all relation types from all schemas.
    pub fn all_relation_types(&self) -> Vec<&RelationTypeDef> {
        self.schemas
            .values()
            .flat_map(|s| s.relation_types())
            .collect()
    }

    /// Initialize schemas in Grafeo (create constraints, indexes).
    pub async fn initialize(&self, client: &GrafeoClient) -> GraphResult<()> {
        for (name, schema) in &self.schemas {
            debug!(schema = %name, "Initializing schema in Grafeo");

            // Create indexes for entity types
            for entity_type in schema.entity_types() {
                // Create unique constraint on id
                let query = format!(
                    "CREATE CONSTRAINT IF NOT EXISTS FOR (n:{}) REQUIRE n.id IS UNIQUE",
                    entity_type.name
                );
                if let Err(e) = client.execute_cypher(&query, None).await {
                    // Log but don't fail - constraint might already exist or not be supported
                    debug!(
                        entity_type = %entity_type.name,
                        error = %e,
                        "Failed to create constraint (may already exist)"
                    );
                }

                // Create index on name for text search
                let query = format!(
                    "CREATE INDEX IF NOT EXISTS FOR (n:{}) ON (n.name)",
                    entity_type.name
                );
                if let Err(e) = client.execute_cypher(&query, None).await {
                    debug!(
                        entity_type = %entity_type.name,
                        error = %e,
                        "Failed to create index (may already exist)"
                    );
                }
            }
        }

        info!("Schema initialization completed");
        Ok(())
    }

    /// Validate an entity against the appropriate schema.
    pub fn validate_entity(
        &self,
        schema_name: &str,
        entity_type: &str,
        properties: &serde_json::Value,
    ) -> GraphResult<()> {
        let schema = self
            .schemas
            .get(schema_name)
            .ok_or_else(|| GraphError::schema(format!("Unknown schema: {schema_name}")))?;

        schema.validate_entity(entity_type, properties)
    }

    /// Validate a relation against the appropriate schema.
    pub fn validate_relation(
        &self,
        schema_name: &str,
        relation_type: &str,
        source_type: &str,
        target_type: &str,
    ) -> GraphResult<()> {
        let schema = self
            .schemas
            .get(schema_name)
            .ok_or_else(|| GraphError::schema(format!("Unknown schema: {schema_name}")))?;

        schema.validate_relation(relation_type, source_type, target_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_with_open_schema() {
        let manager = SchemaManager::new("open").unwrap();
        assert!(manager.get("open").is_some());
        assert!(manager.get("planner").is_some());
        assert_eq!(manager.default_schema().name(), "open");
    }

    #[test]
    fn create_with_planner_schema() {
        let manager = SchemaManager::new("planner").unwrap();
        assert_eq!(manager.default_schema().name(), "planner");
    }

    #[test]
    fn unknown_default_schema_fails() {
        let result = SchemaManager::new("unknown");
        assert!(result.is_err());
    }

    #[test]
    fn schema_names() {
        let manager = SchemaManager::new("open").unwrap();
        let names = manager.schema_names();
        assert!(names.contains(&"open"));
        assert!(names.contains(&"planner"));
    }

    #[test]
    fn all_entity_types_includes_both_schemas() {
        let manager = SchemaManager::new("open").unwrap();
        let types = manager.all_entity_types();

        // Should have types from both schemas
        let type_names: Vec<_> = types.iter().map(|t| t.name.as_str()).collect();
        assert!(type_names.contains(&"Entity")); // From OpenSchema
        assert!(type_names.contains(&"Task")); // From PlannerSchema
    }

    #[test]
    fn register_yaml_str() {
        let mut manager = SchemaManager::new("open").unwrap();

        let yaml = r#"
id: test_schema
name: Test Schema
version: "1.0.0"
entity_types:
  - name: TestEntity
    description: "A test entity"
    required_properties:
      - name: name
        prop_type: string
relation_types:
  - name: TEST_REL
    source_types: [TestEntity]
    target_types: [TestEntity]
"#;

        let schema_id = manager.register_yaml_str(yaml).unwrap();
        assert_eq!(schema_id, "test_schema");
        assert!(manager.get("test_schema").is_some());

        let schema = manager.get("test_schema").unwrap();
        assert_eq!(schema.entity_types().len(), 1);
        assert_eq!(schema.relation_types().len(), 1);
    }

    #[test]
    fn validate_with_domain_schema() {
        let mut manager = SchemaManager::new("open").unwrap();

        let yaml = r#"
id: custom
name: Custom Schema
version: "1.0.0"
entity_types:
  - name: Widget
    required_properties:
      - name: serial
        prop_type: string
"#;

        manager.register_yaml_str(yaml).unwrap();

        // Valid entity
        let props = serde_json::json!({ "serial": "W-12345" });
        assert!(manager.validate_entity("custom", "Widget", &props).is_ok());

        // Missing required property
        let props = serde_json::json!({});
        assert!(manager.validate_entity("custom", "Widget", &props).is_err());
    }
}

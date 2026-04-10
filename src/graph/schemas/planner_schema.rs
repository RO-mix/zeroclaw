//! PlannerSchema - schema for AND/OR planning trees.
//!
//! Defines task nodes and their relationships for hierarchical task decomposition.

use super::{EntityTypeDef, GraphSchema, PropertyDef, PropertyType, RelationTypeDef};
use crate::graph::error::{GraphError, GraphResult};

/// Schema for AND/OR planning trees.
///
/// This schema is strict - only defined types are allowed, and relations
/// are validated for proper source/target types.
pub struct PlannerSchema {
    entity_types: Vec<EntityTypeDef>,
    relation_types: Vec<RelationTypeDef>,
}

impl PlannerSchema {
    pub fn new() -> Self {
        Self {
            entity_types: Self::default_entity_types(),
            relation_types: Self::default_relation_types(),
        }
    }

    fn default_entity_types() -> Vec<EntityTypeDef> {
        vec![
            EntityTypeDef {
                name: "Task".to_string(),
                description: "A task node in the planning tree".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Task name/description".to_string(),
                    },
                    PropertyDef {
                        name: "node_type".to_string(),
                        prop_type: PropertyType::String,
                        description: "Node type: goal, and, or, action".to_string(),
                    },
                    PropertyDef {
                        name: "status".to_string(),
                        prop_type: PropertyType::String,
                        description: "Status: pending, running, success, failed, skipped"
                            .to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "tool_name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Tool to execute (for action nodes)".to_string(),
                    },
                    PropertyDef {
                        name: "tool_input".to_string(),
                        prop_type: PropertyType::Json,
                        description: "Tool input parameters".to_string(),
                    },
                    PropertyDef {
                        name: "result".to_string(),
                        prop_type: PropertyType::Json,
                        description: "Execution result".to_string(),
                    },
                    PropertyDef {
                        name: "error".to_string(),
                        prop_type: PropertyType::String,
                        description: "Error message if failed".to_string(),
                    },
                    PropertyDef {
                        name: "retry_count".to_string(),
                        prop_type: PropertyType::Integer,
                        description: "Number of retry attempts".to_string(),
                    },
                    PropertyDef {
                        name: "started_at".to_string(),
                        prop_type: PropertyType::DateTime,
                        description: "Execution start time".to_string(),
                    },
                    PropertyDef {
                        name: "completed_at".to_string(),
                        prop_type: PropertyType::DateTime,
                        description: "Execution completion time".to_string(),
                    },
                ],
            },
            EntityTypeDef {
                name: "PlanTree".to_string(),
                description: "Root container for a planning tree".to_string(),
                required_properties: vec![
                    PropertyDef {
                        name: "name".to_string(),
                        prop_type: PropertyType::String,
                        description: "Tree name/goal".to_string(),
                    },
                    PropertyDef {
                        name: "status".to_string(),
                        prop_type: PropertyType::String,
                        description: "Overall tree status".to_string(),
                    },
                ],
                optional_properties: vec![
                    PropertyDef {
                        name: "created_at".to_string(),
                        prop_type: PropertyType::DateTime,
                        description: "Creation time".to_string(),
                    },
                    PropertyDef {
                        name: "completed_at".to_string(),
                        prop_type: PropertyType::DateTime,
                        description: "Completion time".to_string(),
                    },
                    PropertyDef {
                        name: "context".to_string(),
                        prop_type: PropertyType::Json,
                        description: "Planning context/metadata".to_string(),
                    },
                ],
            },
        ]
    }

    fn default_relation_types() -> Vec<RelationTypeDef> {
        vec![
            RelationTypeDef {
                name: "HAS_ROOT".to_string(),
                description: "Tree has root task".to_string(),
                source_types: vec!["PlanTree".to_string()],
                target_types: vec!["Task".to_string()],
                properties: vec![],
            },
            RelationTypeDef {
                name: "HAS_CHILD".to_string(),
                description: "Task has child task".to_string(),
                source_types: vec!["Task".to_string()],
                target_types: vec!["Task".to_string()],
                properties: vec![PropertyDef {
                    name: "order".to_string(),
                    prop_type: PropertyType::Integer,
                    description: "Child order (for AND nodes)".to_string(),
                }],
            },
            RelationTypeDef {
                name: "DEPENDS_ON".to_string(),
                description: "Task depends on another task".to_string(),
                source_types: vec!["Task".to_string()],
                target_types: vec!["Task".to_string()],
                properties: vec![],
            },
        ]
    }

    /// Valid node types for Task entities.
    pub fn valid_node_types() -> &'static [&'static str] {
        &["goal", "and", "or", "action"]
    }

    /// Valid statuses for Task entities.
    pub fn valid_statuses() -> &'static [&'static str] {
        &["pending", "running", "success", "failed", "skipped"]
    }
}

impl Default for PlannerSchema {
    fn default() -> Self {
        Self::new()
    }
}

impl GraphSchema for PlannerSchema {
    fn name(&self) -> &str {
        "planner"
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
        // Check entity type is known
        let known_types: Vec<_> = self.entity_types.iter().map(|t| t.name.as_str()).collect();
        if !known_types.contains(&entity_type) {
            return Err(GraphError::schema(format!(
                "Unknown entity type '{}' in planner schema. Valid types: {:?}",
                entity_type, known_types
            )));
        }

        // Check required properties
        if !properties.get("name").is_some_and(|v| v.is_string()) {
            return Err(GraphError::schema(format!(
                "Entity type '{}' requires 'name' property",
                entity_type
            )));
        }

        // For Task nodes, validate node_type and status
        if entity_type == "Task" {
            let node_type = properties
                .get("node_type")
                .and_then(|v| v.as_str())
                .ok_or_else(|| GraphError::schema("Task requires 'node_type' property"))?;

            if !Self::valid_node_types().contains(&node_type) {
                return Err(GraphError::schema(format!(
                    "Invalid node_type '{}'. Valid types: {:?}",
                    node_type,
                    Self::valid_node_types()
                )));
            }

            let status = properties
                .get("status")
                .and_then(|v| v.as_str())
                .ok_or_else(|| GraphError::schema("Task requires 'status' property"))?;

            if !Self::valid_statuses().contains(&status) {
                return Err(GraphError::schema(format!(
                    "Invalid status '{}'. Valid statuses: {:?}",
                    status,
                    Self::valid_statuses()
                )));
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
        // Find the relation type definition
        let rel_def = self
            .relation_types
            .iter()
            .find(|r| r.name == relation_type)
            .ok_or_else(|| {
                GraphError::schema(format!(
                    "Unknown relation type '{}' in planner schema",
                    relation_type
                ))
            })?;

        // Check source type constraint
        if !rel_def.source_types.is_empty()
            && !rel_def.source_types.contains(&source_type.to_string())
        {
            return Err(GraphError::schema(format!(
                "Relation '{}' cannot have source type '{}'. Allowed: {:?}",
                relation_type, source_type, rel_def.source_types
            )));
        }

        // Check target type constraint
        if !rel_def.target_types.is_empty()
            && !rel_def.target_types.contains(&target_type.to_string())
        {
            return Err(GraphError::schema(format!(
                "Relation '{}' cannot have target type '{}'. Allowed: {:?}",
                relation_type, target_type, rel_def.target_types
            )));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_name() {
        let schema = PlannerSchema::new();
        assert_eq!(schema.name(), "planner");
    }

    #[test]
    fn has_task_entity_type() {
        let schema = PlannerSchema::new();
        let types = schema.entity_types();

        let task = types.iter().find(|t| t.name == "Task");
        assert!(task.is_some());

        let task = task.unwrap();
        let req_props: Vec<_> = task
            .required_properties
            .iter()
            .map(|p| p.name.as_str())
            .collect();
        assert!(req_props.contains(&"name"));
        assert!(req_props.contains(&"node_type"));
        assert!(req_props.contains(&"status"));
    }

    #[test]
    fn has_plan_tree_entity_type() {
        let schema = PlannerSchema::new();
        let types = schema.entity_types();

        let tree = types.iter().find(|t| t.name == "PlanTree");
        assert!(tree.is_some());
    }

    #[test]
    fn has_relation_types() {
        let schema = PlannerSchema::new();
        let types = schema.relation_types();

        let names: Vec<_> = types.iter().map(|t| t.name.as_str()).collect();
        assert!(names.contains(&"HAS_ROOT"));
        assert!(names.contains(&"HAS_CHILD"));
        assert!(names.contains(&"DEPENDS_ON"));
    }

    #[test]
    fn validate_task_requires_node_type() {
        let schema = PlannerSchema::new();

        // Missing node_type
        let props = serde_json::json!({
            "name": "Test Task",
            "status": "pending"
        });
        assert!(schema.validate_entity("Task", &props).is_err());

        // Valid
        let props = serde_json::json!({
            "name": "Test Task",
            "node_type": "action",
            "status": "pending"
        });
        assert!(schema.validate_entity("Task", &props).is_ok());
    }

    #[test]
    fn validate_task_requires_valid_node_type() {
        let schema = PlannerSchema::new();

        let props = serde_json::json!({
            "name": "Test Task",
            "node_type": "invalid",
            "status": "pending"
        });
        assert!(schema.validate_entity("Task", &props).is_err());
    }

    #[test]
    fn validate_task_requires_valid_status() {
        let schema = PlannerSchema::new();

        let props = serde_json::json!({
            "name": "Test Task",
            "node_type": "action",
            "status": "invalid"
        });
        assert!(schema.validate_entity("Task", &props).is_err());
    }

    #[test]
    fn validate_relation_checks_source_type() {
        let schema = PlannerSchema::new();

        // HAS_ROOT must have PlanTree as source
        assert!(
            schema
                .validate_relation("HAS_ROOT", "PlanTree", "Task")
                .is_ok()
        );
        assert!(
            schema
                .validate_relation("HAS_ROOT", "Task", "Task")
                .is_err()
        );
    }

    #[test]
    fn validate_relation_checks_target_type() {
        let schema = PlannerSchema::new();

        // HAS_ROOT must have Task as target
        assert!(
            schema
                .validate_relation("HAS_ROOT", "PlanTree", "Task")
                .is_ok()
        );
        assert!(
            schema
                .validate_relation("HAS_ROOT", "PlanTree", "PlanTree")
                .is_err()
        );
    }

    #[test]
    fn unknown_entity_type_fails() {
        let schema = PlannerSchema::new();

        let props = serde_json::json!({"name": "Test"});
        assert!(schema.validate_entity("Unknown", &props).is_err());
    }

    #[test]
    fn unknown_relation_type_fails() {
        let schema = PlannerSchema::new();

        assert!(schema.validate_relation("UNKNOWN", "Task", "Task").is_err());
    }
}

//! AND/OR Planner module for hierarchical task decomposition.
//!
//! Implements AND/OR trees using `indextree` Arena for efficient memory management.

pub mod auto_trigger;
pub mod checkpoint;
pub mod grafeo_projection;
pub mod tree;

pub use auto_trigger::{PlannerAutoTrigger, TaskComplexity, TriggerRecommendation};
pub use checkpoint::{TreeCheckpoint, TreeInfo};
pub use tree::{PlannerTree, TaskNode, TaskNodeType, TaskStatus};

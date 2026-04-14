//! Graph subsystem for ZeroClaw.
//!
//! Provides GraphRAG (knowledge graph + vector retrieval) and AND/OR Planner
//! for hierarchical task decomposition and execution.
//!
//! # Architecture
//!
//! ```text
//! ┌─────────────────────────────────────────────────────────────────┐
//! │                      Graph Subsystem                             │
//! ├─────────────────────────────────────────────────────────────────┤
//! │  ┌──────────────┐    ┌──────────────┐    ┌──────────────┐       │
//! │  │ GraphRagTool │    │ PlannerTool  │    │  GraphHook   │       │
//! │  └──────┬───────┘    └──────┬───────┘    └──────┬───────┘       │
//! │         │                   │                   │               │
//! │         └───────────────────┼───────────────────┘               │
//! │                             │                                   │
//! │                    ┌────────▼────────┐                          │
//! │                    │  GraphRuntime   │                          │
//! │                    └────────┬────────┘                          │
//! │         ┌───────────────────┼───────────────────┐               │
//! │         │                   │                   │               │
//! │  ┌──────▼──────┐    ┌───────▼───────┐   ┌───────▼───────┐       │
//! │  │GrafeoClient │    │ SchemaManager │   │ PlannerEngine │       │
//! │  │   (gRPC)    │    │               │   │  (indextree)  │       │
//! │  └──────┬──────┘    └───────────────┘   └───────┬───────┘       │
//! │         │                                       │               │
//! │         ▼                                       ▼               │
//! │  ┌─────────────┐                        ┌─────────────┐         │
//! │  │   Grafeo    │                        │   SQLite    │         │
//! │  │   Server    │                        │ (checkpoint)│         │
//! │  └─────────────┘                        └─────────────┘         │
//! └─────────────────────────────────────────────────────────────────┘
//! ```

pub mod client;
pub mod config_traits;
pub mod error;
pub mod grafeo_params;
pub mod grpc_client;
pub mod health;
pub mod maintenance;
pub mod metrics;
pub mod runtime;
pub mod schemas;

pub mod knowledge;
pub mod planner;
pub mod tasks;
pub mod tools;

pub use client::{GrafeoClient, GraphEntity, GraphRelation, MatchType, SearchResult};
pub use config_traits::{
    AutoTriggerConfigView, EntityResolutionView, GrafeoConfigProvider, GrafeoConfigSnapshot,
    GraphConfigProvider, GraphConfigSnapshot, KnowledgeConfigView, MergeStrategyView,
    PlannerConfigView, RetrievalConfigView, TasksConfigView,
};
pub use error::{GraphError, GraphResult};
pub use grpc_client::GrpcGrafeoClient;
pub use health::{GracefulDegradation, HealthMonitor, OfflineQueue, ServiceHealth};
pub use maintenance::{MaintenanceExecutor, MaintenanceResult, MaintenanceTask};
pub use metrics::{GraphMetrics, GraphTracing, MetricsSnapshot, OperationTimer, global_metrics};
pub use runtime::GraphRuntime;

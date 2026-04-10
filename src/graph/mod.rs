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
pub mod error;
pub mod runtime;
pub mod schemas;

pub mod knowledge;
pub mod planner;
pub mod tasks;
pub mod tools;

pub use client::{GrafeoClient, GraphEntity, GraphRelation, SearchResult, MatchType};
pub use error::{GraphError, GraphResult};
pub use runtime::GraphRuntime;

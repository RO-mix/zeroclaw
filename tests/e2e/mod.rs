//! SOTA Memory E2E Test Suite
//!
//! Comprehensive end-to-end tests for ZeroClaw's SOTA Hybrid Memory system.
//! All tests use real infrastructure (no mocks).
//!
//! ## Test Categories
//!
//! - **cli_integration**: Real CLI command tests
//! - **llm_judge**: LLM-as-a-Judge relevance scoring
//! - **database_isolation**: Multi-user/session data isolation
//! - **dreaming_cycle**: Honcho dream + consolidation
//! - **planner_integration**: AND/OR tree planner workflows
//! - **ocf_validation**: OCF concept verification
//! - **relevance_benchmarks**: P@K, R@K, MRR metrics
//! - **production_readiness**: MVP deployment checklist
//!
//! ## Running Tests
//!
//! ```bash
//! # Start required services
//! docker-compose -f docker-compose.prod.yml up -d grafeo qdrant_zero redis
//! cd ../honcho && docker-compose up -d
//!
//! # Run all E2E tests
//! cargo test --test e2e -- --nocapture
//!
//! # Run specific test module
//! cargo test --test e2e cli_integration -- --nocapture
//! cargo test --test e2e llm_judge -- --nocapture
//! cargo test --test e2e ocf_validation -- --nocapture
//! cargo test --test test_e2e gateway_grafeo_dialogue -- --nocapture
//! ```
//!
//! ## Required Services
//!
//! - Embedding Service: http://localhost:7777/v1 (OpenAI-compatible)
//! - Honcho: http://localhost:8000/v3
//! - Grafeo: http://localhost:7474
//! - Qdrant: http://localhost:6444
//! - Redis: localhost:6379

// Core test infrastructure
pub mod sota_memory_harness;

// Original test modules
pub mod benchmarks;
pub mod data_formation;
pub mod graceful_degradation;
pub mod graph_formation;
pub mod planner_tests;
pub mod real_ingestion;
pub mod real_pipeline;

// SOTA E2E test modules (new)
pub mod cli_integration;
pub mod database_isolation;
pub mod dreaming_cycle;
pub mod llm_judge;
pub mod ocf_validation;
pub mod planner_integration;
pub mod production_readiness;
pub mod relevance_benchmarks;

pub mod gateway_grafeo_dialogue;
pub mod graph_rag_benchmarks;

pub use sota_memory_harness::*;

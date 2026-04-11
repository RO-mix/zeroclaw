//! Knowledge graph module for GraphRAG.
//!
//! Provides entity extraction, retrieval funnel, and entity resolution.

pub mod extractor;
pub mod resolution;
pub mod retrieval;
pub mod tracker;

pub use extractor::{
    EntityExtractor, ExtractedEntity, ExtractedRelation, ExtractionResult, ExtractorConfig,
    StatelessExtractor,
};
pub use resolution::{DuplicateCandidate, EntityResolver, MergeResult};
pub use retrieval::RetrievalFunnel;
pub use tracker::IngestTracker;

//! Background tasks for the graph subsystem.
//!
//! Includes clustering (Louvain), memory distillation, and community summaries.

pub mod clustering;
pub mod distillation;
pub mod summaries;

pub use clustering::GraphClusterer;
pub use distillation::MemoryDistiller;
pub use summaries::{CommunitySummarizer, CommunitySummary, SummaryConfig};

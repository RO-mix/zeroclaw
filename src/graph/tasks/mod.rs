//! Background tasks for the graph subsystem.
//!
//! Includes clustering (Louvain) and memory distillation.

pub mod clustering;
pub mod distillation;

pub use clustering::GraphClusterer;
pub use distillation::MemoryDistiller;

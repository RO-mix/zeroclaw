//! Dreaming system — background memory consolidation (Universal AI Stack P2).
//!
//! Inspired by Honcho's dreaming cycle: Surprisal → Deduction → Induction.

pub mod orchestrator;
pub mod specialists;
pub mod surprisal;

pub use orchestrator::{DreamResult, DreamingConfig, DreamingCycle};
pub use specialists::{DeductionSpecialist, InductionSpecialist, SpecialistConfig};
pub use surprisal::{SurprisalConfig, SurprisalSampler, SurprisalScore};

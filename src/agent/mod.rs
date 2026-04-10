#[allow(clippy::module_inception)]
pub mod agent;
pub mod classifier;
pub mod context_analyzer;
pub mod context_compressor;
pub mod cost;
#[cfg(not(feature = "binary-only"))]
pub mod deriver;
pub mod dispatcher;
pub mod eval;
pub mod history;
pub mod history_pruner;
pub mod loop_;
pub mod loop_detector;
pub mod memory_loader;
pub mod personality;
pub mod plan_executor;
pub mod prompt;
#[cfg(not(feature = "binary-only"))]
pub mod repair;
pub mod router;
pub mod thinking;
pub mod tool_execution;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use agent::{Agent, AgentBuilder, TurnEvent};
#[allow(unused_imports)]
pub use loop_::{process_message, process_message_with_mem, run};
#[allow(unused_imports)]
pub use plan_executor::{PlanAction, PlanDrivenLoop, PlanExecutor, PlanStatus, PlanStepResult};
#[allow(unused_imports)]
pub use router::{
    IntentClassification, QueryIntent, classify_intent_heuristic, classify_intent_llm,
};

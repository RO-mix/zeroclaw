//! Planner auto-trigger for task complexity analysis.

use serde::{Deserialize, Serialize};

use crate::graph::config_traits::AutoTriggerConfigView;
use crate::graph::error::GraphResult;

/// Task complexity analysis result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskComplexity {
    /// Overall complexity score (0.0 - 1.0).
    pub score: f32,

    /// Number of detected steps.
    pub step_count: usize,

    /// Whether task involves multiple tools.
    pub multi_tool: bool,

    /// Whether task has dependencies between steps.
    pub has_dependencies: bool,

    /// Whether task involves conditional logic.
    pub has_conditionals: bool,

    /// Detected keywords indicating complexity.
    pub complexity_keywords: Vec<String>,
}

/// Planner trigger recommendation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriggerRecommendation {
    /// Task is simple, no planner needed.
    NotNeeded,
    /// Planner might help, suggest to user.
    Suggested,
    /// Task is complex, planner strongly recommended.
    Required,
}

/// Result of auto-trigger analysis.
#[derive(Debug, Clone)]
pub struct TriggerResult {
    pub recommendation: TriggerRecommendation,
    pub complexity: TaskComplexity,
    pub message: String,
}

/// Planner auto-trigger analyzer.
pub struct PlannerAutoTrigger {
    config: AutoTriggerConfigView,
}

impl PlannerAutoTrigger {
    /// Create from a view struct.
    pub fn from_view(config: &AutoTriggerConfigView) -> Self {
        Self {
            config: config.clone(),
        }
    }

    /// Create with default configuration.
    pub fn new() -> Self {
        Self {
            config: AutoTriggerConfigView::default(),
        }
    }

    /// Analyze task complexity and determine if planner should be triggered.
    pub fn analyze(&self, task_description: &str) -> GraphResult<TriggerResult> {
        if !self.config.enabled {
            return Ok(TriggerResult {
                recommendation: TriggerRecommendation::NotNeeded,
                complexity: TaskComplexity {
                    score: 0.0,
                    step_count: 0,
                    multi_tool: false,
                    has_dependencies: false,
                    has_conditionals: false,
                    complexity_keywords: vec![],
                },
                message: "Auto-trigger disabled".to_string(),
            });
        }

        let complexity = self.compute_complexity(task_description);
        let recommendation = self.determine_recommendation(&complexity);

        let message = match recommendation {
            TriggerRecommendation::NotNeeded => {
                "Task appears simple, proceeding without planner".to_string()
            }
            TriggerRecommendation::Suggested => {
                format!(
                    "Task may benefit from planning (complexity: {:.2}). Use planner?",
                    complexity.score
                )
            }
            TriggerRecommendation::Required => {
                format!(
                    "Task is complex (score: {:.2}, {} steps detected). Invoking planner.",
                    complexity.score, complexity.step_count
                )
            }
        };

        Ok(TriggerResult {
            recommendation,
            complexity,
            message,
        })
    }

    fn compute_complexity(&self, text: &str) -> TaskComplexity {
        let text_lower = text.to_lowercase();

        // Count step indicators
        let step_patterns = [
            "first", "then", "next", "after", "finally", "step", "1.", "2.", "3.", "4.", "5.",
            "- ", "* ",
        ];
        let step_count = step_patterns
            .iter()
            .filter(|p| text_lower.contains(*p))
            .count();

        // Detect multi-tool indicators
        let tool_keywords = [
            "file", "search", "browse", "execute", "run", "create", "read", "write", "delete",
            "fetch", "api", "database", "shell", "command", "script",
        ];
        let tool_matches: Vec<_> = tool_keywords
            .iter()
            .filter(|k| text_lower.contains(*k))
            .collect();
        let multi_tool = tool_matches.len() > 1;

        // Detect dependencies
        let dependency_keywords = [
            "depends",
            "requires",
            "after",
            "before",
            "once",
            "when",
            "if successful",
            "using the result",
        ];
        let has_dependencies = dependency_keywords.iter().any(|k| text_lower.contains(k));

        // Detect conditionals
        let conditional_keywords = [
            "if",
            "else",
            "otherwise",
            "unless",
            "either",
            "or",
            "depending",
            "based on",
            "in case",
        ];
        let has_conditionals = conditional_keywords.iter().any(|k| text_lower.contains(k));

        // Collect complexity keywords found
        let complexity_keywords: Vec<String> = [
            "complex",
            "multiple",
            "several",
            "many",
            "all",
            "comprehensive",
            "thorough",
            "complete",
            "full",
            "analyze",
            "compare",
            "evaluate",
            "implement",
        ]
        .iter()
        .filter(|k| text_lower.contains(*k))
        .map(|k| k.to_string())
        .collect();

        // Compute overall score
        let mut score = 0.0f32;

        // Step count contribution (0-0.3)
        score += (step_count as f32 * 0.1).min(0.3);

        // Multi-tool contribution (0-0.2)
        if multi_tool {
            score += 0.2;
        }

        // Dependencies contribution (0-0.2)
        if has_dependencies {
            score += 0.2;
        }

        // Conditionals contribution (0-0.15)
        if has_conditionals {
            score += 0.15;
        }

        // Complexity keywords contribution (0-0.15)
        score += (complexity_keywords.len() as f32 * 0.05).min(0.15);

        // Text length contribution (longer = more complex, 0-0.1)
        let word_count = text.split_whitespace().count();
        if word_count > 50 {
            score += 0.05;
        }
        if word_count > 100 {
            score += 0.05;
        }

        TaskComplexity {
            score: score.min(1.0),
            step_count,
            multi_tool,
            has_dependencies,
            has_conditionals,
            complexity_keywords,
        }
    }

    fn determine_recommendation(&self, complexity: &TaskComplexity) -> TriggerRecommendation {
        if complexity.score >= self.config.required_threshold {
            TriggerRecommendation::Required
        } else if complexity.score >= self.config.suggested_threshold {
            TriggerRecommendation::Suggested
        } else {
            TriggerRecommendation::NotNeeded
        }
    }

    /// Check if planner should be auto-invoked based on config.
    pub fn should_auto_invoke(&self, recommendation: &TriggerRecommendation) -> bool {
        match recommendation {
            TriggerRecommendation::Required => self.config.auto_invoke_required,
            TriggerRecommendation::Suggested => !self.config.confirm_suggested,
            TriggerRecommendation::NotNeeded => false,
        }
    }
}

impl Default for PlannerAutoTrigger {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_config() -> AutoTriggerConfigView {
        AutoTriggerConfigView {
            enabled: true,
            suggested_threshold: 0.3,
            required_threshold: 0.6,
            confirm_suggested: true,
            auto_invoke_required: true,
        }
    }

    #[test]
    fn simple_task_not_triggered() {
        let trigger = PlannerAutoTrigger::from_view(&default_config());
        let result = trigger.analyze("Read the file").unwrap();

        assert_eq!(result.recommendation, TriggerRecommendation::NotNeeded);
        assert!(result.complexity.score < 0.3);
    }

    #[test]
    fn multi_step_task_suggested() {
        let trigger = PlannerAutoTrigger::from_view(&default_config());
        let result = trigger
            .analyze(
                "First, search for all Python files. Then read each file and analyze the code.",
            )
            .unwrap();

        assert!(result.complexity.step_count >= 2);
        assert!(result.complexity.score >= 0.3);
    }

    #[test]
    fn complex_task_required() {
        let trigger = PlannerAutoTrigger::from_view(&default_config());
        let result = trigger
            .analyze(
                "Implement a comprehensive solution: First, analyze the existing codebase. \
             Then create a new module. After that, write tests for all functions. \
             If tests pass, update the documentation. Finally, create a pull request. \
             This requires multiple tools and depends on each step completing successfully.",
            )
            .unwrap();

        assert_eq!(result.recommendation, TriggerRecommendation::Required);
        assert!(result.complexity.score >= 0.6);
        assert!(result.complexity.has_dependencies);
        assert!(result.complexity.has_conditionals);
    }

    #[test]
    fn disabled_returns_not_needed() {
        let config = AutoTriggerConfigView {
            enabled: false,
            ..default_config()
        };
        let trigger = PlannerAutoTrigger::from_view(&config);
        let result = trigger.analyze("Very complex multi-step task").unwrap();

        assert_eq!(result.recommendation, TriggerRecommendation::NotNeeded);
    }

    #[test]
    fn should_auto_invoke_required() {
        let trigger = PlannerAutoTrigger::from_view(&default_config());

        assert!(trigger.should_auto_invoke(&TriggerRecommendation::Required));
        assert!(!trigger.should_auto_invoke(&TriggerRecommendation::Suggested));
        assert!(!trigger.should_auto_invoke(&TriggerRecommendation::NotNeeded));
    }

    #[test]
    fn complexity_keywords_detected() {
        let trigger = PlannerAutoTrigger::from_view(&default_config());
        let result = trigger
            .analyze("Analyze and compare multiple implementations thoroughly")
            .unwrap();

        assert!(!result.complexity.complexity_keywords.is_empty());
        assert!(
            result
                .complexity
                .complexity_keywords
                .contains(&"analyze".to_string())
        );
        assert!(
            result
                .complexity
                .complexity_keywords
                .contains(&"multiple".to_string())
        );
    }
}

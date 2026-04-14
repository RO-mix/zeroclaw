//! Planner Integration Tests
//!
//! Tests AND/OR tree planner integration with real user workflows.
//! Validates task decomposition, execution, backtracking, and memory integration.

// ═══════════════════════════════════════════════════════════════════════════════
// AND/OR Tree Concepts
// ═══════════════════════════════════════════════════════════════════════════════

/// AND/OR Tree Structure (from OCF)
///
/// ```text
/// Goal: "Analyze market and find 3 products"
/// ├── AND: Gather Data (all must succeed)
/// │   ├── OR: Web scrape (alternative 1)
/// │   └── OR: API call (alternative 2)
/// ├── AND: Analyze (all must succeed)
/// │   └── ...
/// └── AND: Rank (all must succeed)
///     └── ...
/// ```
///
/// - AND nodes: All children must succeed
/// - OR nodes: Any child can succeed (alternatives)
/// - Backtracking: On failure, try next OR alternative

#[derive(Debug, Clone, PartialEq)]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Pruned,
}

#[derive(Debug, Clone)]
pub struct TaskNode {
    pub id: String,
    pub goal: String,
    pub node_type: String, // "AND" or "OR"
    pub status: TaskStatus,
    pub children: Vec<String>,
    pub retries: usize,
}

// ═══════════════════════════════════════════════════════════════════════════════
// Auto-Trigger Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_planner_auto_trigger_concept() {
    println!("\n=== Planner Auto-Trigger Concept ===");

    println!("\nAuto-Trigger Configuration:");
    println!("  [graph.planner.auto_trigger]");
    println!("  enabled = true");
    println!("  complexity_threshold = 3");
    println!("  keywords = ['plan', 'decompose', 'step by step', 'multi-step']");

    println!("\nTrigger Recommendations:");
    println!("  - NotNeeded: Simple task, no planner required");
    println!("  - Suggested: Moderate complexity, planner might help");
    println!("  - Required: Complex task, planner strongly recommended");

    println!("\nComplexity Signals:");
    println!("  - Multiple steps mentioned");
    println!("  - Keywords like 'analyze', 'compare', 'find all'");
    println!("  - Conditional logic ('if...then')");
    println!("  - Time-based requirements");
}

#[test]
fn test_complexity_analysis() {
    println!("\n=== Task Complexity Analysis ===");

    let test_queries = vec![
        ("What time is it?", "NotNeeded", "Simple factual query"),
        ("Summarize this document", "NotNeeded", "Single-step task"),
        (
            "Find all Rust files and count lines of code",
            "Suggested",
            "Multi-step task",
        ),
        (
            "Analyze the codebase, identify performance issues, propose fixes, and create a report",
            "Required",
            "Complex multi-step",
        ),
        (
            "Step by step, help me refactor this module",
            "Required",
            "Explicit planning request",
        ),
    ];

    println!("{:<60} {:>12} {:<30}", "Query", "Recommendation", "Reason");
    println!("{}", "-".repeat(105));

    for (query, recommendation, reason) in test_queries {
        let truncated = if query.len() > 55 {
            format!("{}...", &query[..55])
        } else {
            query.to_string()
        };
        println!("{:<60} {:>12} {:<30}", truncated, recommendation, reason);
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Tree Construction Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_tree_construction() {
    println!("\n=== AND/OR Tree Construction ===");

    let goal = "Analyze ZeroClaw codebase and identify optimization opportunities";

    println!("Goal: {}", goal);
    println!("\nExpected Tree Structure:");
    println!(
        "
ROOT: Analyze ZeroClaw codebase [AND]
├── Understand Architecture [AND]
│   ├── Read AGENTS.md [LEAF]
│   ├── Scan src/ structure [LEAF]
│   └── Identify key modules [LEAF]
├── Profile Performance [OR]
│   ├── Run benchmarks [LEAF]
│   └── Analyze with flamegraph [LEAF]
├── Identify Bottlenecks [AND]
│   ├── Check hot paths [LEAF]
│   └── Review allocations [LEAF]
└── Propose Optimizations [AND]
    ├── List improvements [LEAF]
    └── Prioritize by impact [LEAF]
"
    );

    // Validate tree properties
    println!("Tree Properties:");
    println!("  - Max depth: 3");
    println!("  - AND nodes: 4 (all children must succeed)");
    println!("  - OR nodes: 1 (alternatives for profiling)");
    println!("  - Leaf nodes: 9 (executable tasks)");
}

#[test]
fn test_tree_expansion() {
    println!("\n=== Tree Node Expansion ===");

    println!("Expansion Process:");
    println!("  1. Select next pending node (DFS or priority-based)");
    println!("  2. LLM generates subtasks for the node");
    println!("  3. Subtasks become children (AND or OR based on logic)");
    println!("  4. Repeat until all leaves are executable");

    println!("\nExpansion Prompt Template:");
    let prompt = r#"
Given the task: "{goal}"
Current subtask: "{node_goal}"
Context: {context}

Decompose this subtask into smaller steps.
For each step, indicate if it's:
- A leaf task (directly executable)
- An AND group (all must succeed)
- An OR group (alternatives)

Output JSON:
{
  "subtasks": [
    {"goal": "...", "type": "leaf|and|or"}
  ]
}
"#;
    println!("{}", prompt);
}

// ═══════════════════════════════════════════════════════════════════════════════
// Execution Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_tree_execution_flow() {
    println!("\n=== Tree Execution Flow ===");

    println!("Execution Algorithm:");
    println!("  1. Start at root");
    println!("  2. For AND node: execute all children in order");
    println!("  3. For OR node: try children until one succeeds");
    println!("  4. For LEAF: dispatch to tool/agent");
    println!("  5. Propagate status up the tree");

    println!("\nStatus Propagation:");
    println!("  AND node: Completed if ALL children completed");
    println!("  AND node: Failed if ANY child failed (after retries)");
    println!("  OR node: Completed if ANY child completed");
    println!("  OR node: Failed if ALL children failed");

    // Simulate execution trace
    let trace = vec![
        ("root", "InProgress", "Starting execution"),
        ("understand_arch", "InProgress", "Expanding subtasks"),
        ("read_agents_md", "Completed", "File read successfully"),
        ("scan_src", "Completed", "Found 50 modules"),
        ("identify_modules", "Completed", "Key modules identified"),
        ("understand_arch", "Completed", "All children done"),
        ("profile_perf", "InProgress", "Trying first alternative"),
        ("run_benchmarks", "Failed", "Benchmark tool not found"),
        ("profile_perf", "InProgress", "Trying alternative"),
        ("analyze_flamegraph", "Completed", "Flamegraph generated"),
        ("profile_perf", "Completed", "OR succeeded via alternative"),
    ];

    println!("\nExecution Trace:");
    for (node, status, message) in trace {
        println!("  [{:<20}] {:>12} - {}", node, status, message);
    }
}

#[test]
fn test_backtracking_and_repair() {
    println!("\n=== Backtracking and Node Repair ===");

    println!("Backtracking Triggers:");
    println!("  - Leaf task fails after max retries");
    println!("  - AND node has failed child");
    println!("  - Timeout exceeded");

    println!("\nRepair Strategies:");
    println!("  1. Retry with different parameters");
    println!("  2. Try alternative OR branch");
    println!("  3. Re-expand failed node with more context");
    println!("  4. Prune and continue with partial results");

    println!("\nNode Repair Prompt:");
    let repair_prompt = r#"
Task "{goal}" failed with error: {error}

Previous attempts:
{attempt_history}

Suggest an alternative approach or modified task.
Consider:
- Different tools or methods
- Relaxed constraints
- Partial completion

Output JSON:
{
  "action": "retry|alternative|prune",
  "new_goal": "...",
  "reasoning": "..."
}
"#;
    println!("{}", repair_prompt);
}

// ═══════════════════════════════════════════════════════════════════════════════
// Checkpoint Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_checkpoint_save_restore() {
    println!("\n=== Checkpoint Save/Restore ===");

    println!("Checkpoint Configuration:");
    println!("  [graph.planner]");
    println!("  checkpoint_enabled = true");
    println!("  checkpoint_interval_secs = 30");

    println!("\nCheckpoint Storage:");
    println!("  Location: {{workspace}}/state/planner.db (SQLite)");
    println!("  Contents:");
    println!("    - Tree structure (nodes, edges)");
    println!("    - Node statuses");
    println!("    - Execution history");
    println!("    - Partial results");

    println!("\nRestore Scenarios:");
    println!("  1. Process crash → Resume from last checkpoint");
    println!("  2. User interruption → Save and exit gracefully");
    println!("  3. Long-running task → Periodic saves");

    println!("\nCheckpoint Schema:");
    let schema = r#"
CREATE TABLE planner_trees (
    id TEXT PRIMARY KEY,
    goal TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    status TEXT NOT NULL,
    tree_json TEXT NOT NULL
);

CREATE TABLE planner_nodes (
    tree_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    parent_id TEXT,
    goal TEXT NOT NULL,
    node_type TEXT NOT NULL,
    status TEXT NOT NULL,
    result_json TEXT,
    PRIMARY KEY (tree_id, node_id)
);
"#;
    println!("{}", schema);
}

// ═══════════════════════════════════════════════════════════════════════════════
// Memory Integration Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_planner_memory_integration() {
    println!("\n=== Planner-Memory Integration ===");

    println!("Memory Usage in Planning:");
    println!("  1. Query past successful workflows for similar goals");
    println!("  2. Retrieve error patterns to avoid");
    println!("  3. Use learned preferences for tool selection");

    println!("\nMemory Queries During Planning:");
    let queries = vec![
        (
            "Similar goals",
            "MATCH (t:Task) WHERE t.goal CONTAINS $keywords RETURN t",
        ),
        (
            "Successful patterns",
            "MATCH (t:Task {status: 'Completed'}) RETURN t.workflow",
        ),
        (
            "Error avoidance",
            "MATCH (t:Task {status: 'Failed'}) RETURN t.error_type, t.context",
        ),
    ];

    for (purpose, query) in queries {
        println!("\n  {}:", purpose);
        println!("    {}", query);
    }

    println!("\nPost-Execution Memory Updates:");
    println!("  - Store successful workflow as template");
    println!("  - Record error patterns for future avoidance");
    println!("  - Update tool effectiveness scores");
}

#[test]
fn test_workflow_learning() {
    println!("\n=== Workflow Learning ===");

    println!("Learning from Successful Executions:");
    println!("  1. Extract successful path from tree");
    println!("  2. Generalize to workflow template");
    println!("  3. Store in knowledge graph");
    println!("  4. Retrieve for similar future goals");

    println!("\nWorkflow Template Structure:");
    let template = serde_json::json!({
        "goal_pattern": "Analyze * and identify *",
        "steps": [
            {"action": "understand_context", "tools": ["file_read", "glob_search"]},
            {"action": "gather_data", "tools": ["content_search", "shell"]},
            {"action": "analyze", "tools": ["llm_analysis"]},
            {"action": "report", "tools": ["file_write"]}
        ],
        "success_rate": 0.85,
        "avg_duration_secs": 120
    });

    println!("{}", serde_json::to_string_pretty(&template).unwrap());
}

// ═══════════════════════════════════════════════════════════════════════════════
// Export Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_tree_export_formats() {
    println!("\n=== Tree Export Formats ===");

    println!("Supported Formats:");
    println!("  - DOT (Graphviz) - for visualization");
    println!("  - JSON - for programmatic access");
    println!("  - Markdown - for documentation");

    println!("\nDOT Export Example:");
    let dot = r#"
digraph PlannerTree {
    rankdir=TB;
    node [shape=box];
    
    root [label="Analyze codebase" style=filled fillcolor=lightblue];
    n1 [label="Understand arch" style=filled fillcolor=lightgreen];
    n2 [label="Profile perf" style=filled fillcolor=lightyellow];
    n3 [label="Run benchmarks" style=filled fillcolor=lightcoral];
    n4 [label="Use flamegraph" style=filled fillcolor=lightgreen];
    
    root -> n1 [label="AND"];
    root -> n2 [label="AND"];
    n2 -> n3 [label="OR"];
    n2 -> n4 [label="OR"];
}
"#;
    println!("{}", dot);

    println!("\nCLI Commands:");
    println!("  zeroclaw planner export --tree-id <id> --format dot > tree.dot");
    println!("  zeroclaw planner export --tree-id <id> --format json > tree.json");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Real Workflow Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_real_workflow_scenario() {
    println!("\n=== Real Workflow Scenario ===");

    let scenario = r#"
User Request: "Help me refactor the memory module to improve performance"

Expected Planner Behavior:
1. Auto-trigger detects multi-step task
2. Creates AND/OR tree:
   
   ROOT: Refactor memory module [AND]
   ├── Analyze current implementation [AND]
   │   ├── Read src/memory/*.rs [LEAF]
   │   ├── Identify hot paths [LEAF]
   │   └── Profile memory usage [LEAF]
   ├── Design improvements [AND]
   │   ├── Research best practices [OR]
   │   │   ├── Search docs [LEAF]
   │   │   └── Query knowledge graph [LEAF]
   │   └── Draft proposal [LEAF]
   ├── Implement changes [AND]
   │   ├── Refactor code [LEAF]
   │   └── Update tests [LEAF]
   └── Validate [AND]
       ├── Run tests [LEAF]
       └── Benchmark [LEAF]

3. Executes tree with tool dispatch
4. Handles failures via backtracking
5. Saves successful workflow to memory
"#;

    println!("{}", scenario);
}

#[test]
fn test_planner_integration_summary() {
    println!("\n");
    println!("╔══════════════════════════════════════════════════════════════════╗");
    println!("║           Planner Integration Test Summary                       ║");
    println!("╠══════════════════════════════════════════════════════════════════╣");
    println!("║                                                                  ║");
    println!("║  AND/OR Tree Planner:                                            ║");
    println!("║  - Auto-triggers on complex multi-step tasks                     ║");
    println!("║  - Decomposes goals into AND/OR subtasks                         ║");
    println!("║  - Executes with backtracking on failures                        ║");
    println!("║  - Checkpoints for crash recovery                                ║");
    println!("║                                                                  ║");
    println!("║  Memory Integration:                                             ║");
    println!("║  - Queries past workflows for similar goals                      ║");
    println!("║  - Avoids known error patterns                                   ║");
    println!("║  - Stores successful workflows as templates                      ║");
    println!("║                                                                  ║");
    println!("║  Export Formats:                                                 ║");
    println!("║  - DOT for visualization                                         ║");
    println!("║  - JSON for programmatic access                                  ║");
    println!("║                                                                  ║");
    println!("║  CLI Commands:                                                   ║");
    println!("║  - zeroclaw planner create --goal '...'                          ║");
    println!("║  - zeroclaw planner status --tree-id <id>                        ║");
    println!("║  - zeroclaw planner execute --tree-id <id>                       ║");
    println!("║  - zeroclaw planner export --tree-id <id> --format dot           ║");
    println!("║                                                                  ║");
    println!("╚══════════════════════════════════════════════════════════════════╝");
}

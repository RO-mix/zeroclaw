//! Planner (AND-OR Tree) Tests
//!
//! Tests for the AND-OR tree planner that handles complex task decomposition.
//! Based on OCF documentation requirements.
//!
//! Run with: cargo test --test test_e2e planner -- --nocapture

use anyhow::Result;
use zeroclaw::graph::planner::{PlannerTree, TaskNode, TaskNodeType, TaskStatus};

// ═══════════════════════════════════════════════════════════════════════════════
// Tree Construction Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test basic tree construction with goal, AND, OR nodes
#[test]
fn test_basic_tree_construction() {
    let mut tree = PlannerTree::new("Test Plan", 10, 3);

    // Create root goal
    let root = tree.set_root(TaskNode::new_goal("Complete task"));

    // Add AND node (all subtasks must succeed)
    let and_node = tree
        .add_child(root, TaskNode::new_and("Sequential steps"))
        .expect("Should add AND node");

    // Add action children
    let action1 = tree
        .add_child(and_node, TaskNode::new_action("Step 1", "tool_a"))
        .expect("Should add action 1");
    let action2 = tree
        .add_child(and_node, TaskNode::new_action("Step 2", "tool_b"))
        .expect("Should add action 2");

    // Verify structure
    assert!(tree.root().is_some());
    assert_eq!(tree.children(root).len(), 1);
    assert_eq!(tree.children(and_node).len(), 2);

    // Verify node types
    assert_eq!(
        tree.get_node(root).unwrap().node_type,
        TaskNodeType::Goal
    );
    assert_eq!(
        tree.get_node(and_node).unwrap().node_type,
        TaskNodeType::And
    );
    assert_eq!(
        tree.get_node(action1).unwrap().node_type,
        TaskNodeType::Action
    );

    println!("Basic tree construction: PASSED");
    println!("  Root: Goal");
    println!("  └── AND: Sequential steps");
    println!("      ├── Action: Step 1 (tool_a)");
    println!("      └── Action: Step 2 (tool_b)");
}

/// Test complex tree with OR alternatives
#[test]
fn test_or_alternatives() {
    let mut tree = PlannerTree::new("Fetch Data", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Get user data"));

    // OR node - any alternative can succeed
    let or_node = tree
        .add_child(root, TaskNode::new_or("Data sources"))
        .expect("Should add OR node");

    // Alternative 1: Cache
    let cache_action = tree
        .add_child(or_node, TaskNode::new_action("Try cache", "cache_get"))
        .expect("Should add cache action");

    // Alternative 2: Database
    let db_action = tree
        .add_child(or_node, TaskNode::new_action("Try database", "db_query"))
        .expect("Should add db action");

    // Alternative 3: API
    let api_action = tree
        .add_child(or_node, TaskNode::new_action("Try API", "api_fetch"))
        .expect("Should add api action");

    assert_eq!(tree.children(or_node).len(), 3);

    // Simulate: cache fails, db succeeds
    tree.set_status(cache_action, TaskStatus::Failed);
    tree.set_status(db_action, TaskStatus::Success);

    // Rollup should show success (OR: any child succeeds)
    let status = tree.rollup_status();
    assert_eq!(status, Some(TaskStatus::Success));

    println!("OR alternatives test: PASSED");
    println!("  Cache: Failed, DB: Success, API: Pending");
    println!("  OR node status: Success (any child succeeded)");
}

/// Test nested AND/OR structure
#[test]
fn test_nested_and_or() {
    let mut tree = PlannerTree::new("Complex Task", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Deploy application"));

    // Top-level AND: all phases must complete
    let phases = tree
        .add_child(root, TaskNode::new_and("Deployment phases"))
        .unwrap();

    // Phase 1: Build (AND)
    let build = tree
        .add_child(phases, TaskNode::new_and("Build phase"))
        .unwrap();
    let compile = tree
        .add_child(build, TaskNode::new_action("Compile", "cargo_build"))
        .unwrap();
    let test = tree
        .add_child(build, TaskNode::new_action("Test", "cargo_test"))
        .unwrap();

    // Phase 2: Deploy (OR - multiple strategies)
    let deploy = tree
        .add_child(phases, TaskNode::new_or("Deploy strategy"))
        .unwrap();
    let blue_green = tree
        .add_child(deploy, TaskNode::new_action("Blue-green", "k8s_blue_green"))
        .unwrap();
    let rolling = tree
        .add_child(deploy, TaskNode::new_action("Rolling", "k8s_rolling"))
        .unwrap();

    // Phase 3: Verify (AND)
    let verify = tree
        .add_child(phases, TaskNode::new_and("Verify phase"))
        .unwrap();
    let health = tree
        .add_child(verify, TaskNode::new_action("Health check", "http_health"))
        .unwrap();
    let smoke = tree
        .add_child(verify, TaskNode::new_action("Smoke test", "run_smoke"))
        .unwrap();

    // Verify structure
    let stats = tree.stats();
    println!("Nested AND/OR test:");
    println!("  Total nodes: {}", stats.total_nodes);
    println!("  Actions: {}", stats.actions);

    // 1 goal + 1 phases AND + 3 phase nodes (build AND, deploy OR, verify AND) + 6 actions
    assert!(stats.total_nodes >= 10, "Should have at least 10 nodes");
    assert!(stats.actions >= 6, "Should have at least 6 actions");

    // Simulate execution
    tree.set_status(compile, TaskStatus::Success);
    tree.set_status(test, TaskStatus::Success);
    tree.set_status(blue_green, TaskStatus::Failed);
    tree.set_status(rolling, TaskStatus::Success);
    tree.set_status(health, TaskStatus::Success);
    tree.set_status(smoke, TaskStatus::Success);

    let final_status = tree.rollup_status();
    assert_eq!(final_status, Some(TaskStatus::Success));

    println!("  Final status: {:?}", final_status);
}

/// Test depth limit enforcement
#[test]
fn test_depth_limit() {
    let mut tree = PlannerTree::new("Deep Tree", 3, 1); // Max depth 3

    let root = tree.set_root(TaskNode::new_goal("Root"));
    let level1 = tree.add_child(root, TaskNode::new_and("Level 1")).unwrap();
    let level2 = tree.add_child(level1, TaskNode::new_and("Level 2")).unwrap();

    // Level 3 should succeed (at max depth)
    let level3 = tree.add_child(level2, TaskNode::new_action("Level 3", "tool"));
    assert!(level3.is_ok(), "Level 3 should be allowed");

    // Level 4 should fail (exceeds max depth)
    let level4 = tree.add_child(level3.unwrap(), TaskNode::new_action("Level 4", "tool"));
    assert!(level4.is_err(), "Level 4 should be rejected");

    println!("Depth limit test: PASSED (max_depth=3)");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Execution Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test finding next action to execute
#[test]
fn test_next_action_finding() {
    let mut tree = PlannerTree::new("Sequential", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Goal"));
    let and_node = tree.add_child(root, TaskNode::new_and("Steps")).unwrap();
    let action1 = tree
        .add_child(and_node, TaskNode::new_action("First", "tool_1"))
        .unwrap();
    let action2 = tree
        .add_child(and_node, TaskNode::new_action("Second", "tool_2"))
        .unwrap();
    let action3 = tree
        .add_child(and_node, TaskNode::new_action("Third", "tool_3"))
        .unwrap();

    // First action should be next
    let next = tree.next_action();
    assert_eq!(next, Some(action1));

    // Complete first action
    tree.set_status(action1, TaskStatus::Success);

    // Second action should be next
    let next = tree.next_action();
    assert_eq!(next, Some(action2));

    // Complete second action
    tree.set_status(action2, TaskStatus::Success);

    // Third action should be next
    let next = tree.next_action();
    assert_eq!(next, Some(action3));

    // Complete third action
    tree.set_status(action3, TaskStatus::Success);

    // No more actions
    let next = tree.next_action();
    assert!(next.is_none());

    println!("Next action finding: PASSED");
}

/// Test OR node execution (skip failed alternatives)
#[test]
fn test_or_execution_skip() {
    let mut tree = PlannerTree::new("Fallback", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Goal"));
    let or_node = tree.add_child(root, TaskNode::new_or("Options")).unwrap();
    let opt1 = tree
        .add_child(or_node, TaskNode::new_action("Option 1", "tool_1"))
        .unwrap();
    let opt2 = tree
        .add_child(or_node, TaskNode::new_action("Option 2", "tool_2"))
        .unwrap();
    let opt3 = tree
        .add_child(or_node, TaskNode::new_action("Option 3", "tool_3"))
        .unwrap();

    // First option is next
    assert_eq!(tree.next_action(), Some(opt1));

    // Option 1 fails
    tree.set_status(opt1, TaskStatus::Failed);

    // Option 2 should be next (skipping failed option 1)
    assert_eq!(tree.next_action(), Some(opt2));

    // Option 2 succeeds
    tree.set_status(opt2, TaskStatus::Success);

    // No more actions needed (OR succeeded)
    tree.rollup_status();
    assert_eq!(tree.next_action(), None);

    println!("OR execution skip: PASSED");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Backtracking Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test retry mechanism
#[test]
fn test_retry_mechanism() {
    let mut tree = PlannerTree::new("Retry Test", 10, 2); // Max 2 retries

    let root = tree.set_root(TaskNode::new_goal("Goal"));
    let action = tree
        .add_child(root, TaskNode::new_action("Flaky action", "flaky_tool"))
        .unwrap();

    // First attempt fails
    tree.set_status(action, TaskStatus::Failed);
    let can_retry = tree.increment_retry(action);
    assert!(can_retry, "Should allow first retry");

    // Reset to pending for retry
    tree.set_status(action, TaskStatus::Pending);

    // Second attempt fails
    tree.set_status(action, TaskStatus::Failed);
    let can_retry = tree.increment_retry(action);
    assert!(can_retry, "Should allow second retry");

    // Reset to pending for retry
    tree.set_status(action, TaskStatus::Pending);

    // Third attempt fails
    tree.set_status(action, TaskStatus::Failed);
    let can_retry = tree.increment_retry(action);
    assert!(!can_retry, "Should not allow third retry (max=2)");

    let node = tree.get_node(action).unwrap();
    assert_eq!(node.retry_count, 3);

    println!("Retry mechanism: PASSED (max_retries=2)");
}

/// Test backtracking in OR nodes
#[test]
fn test_or_backtracking() {
    let mut tree = PlannerTree::new("Backtrack", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Goal"));
    let or_node = tree.add_child(root, TaskNode::new_or("Strategies")).unwrap();

    // Strategy A: Complex (AND with multiple steps)
    let strategy_a = tree
        .add_child(or_node, TaskNode::new_and("Strategy A"))
        .unwrap();
    let a1 = tree
        .add_child(strategy_a, TaskNode::new_action("A.1", "tool_a1"))
        .unwrap();
    let a2 = tree
        .add_child(strategy_a, TaskNode::new_action("A.2", "tool_a2"))
        .unwrap();

    // Strategy B: Simple (single action)
    let strategy_b = tree
        .add_child(or_node, TaskNode::new_action("Strategy B", "tool_b"))
        .unwrap();

    // Execute Strategy A
    tree.set_status(a1, TaskStatus::Success);
    tree.set_status(a2, TaskStatus::Failed); // A fails at step 2

    // Rollup shows Strategy A failed
    tree.rollup_status();
    assert_eq!(
        tree.get_node(strategy_a).unwrap().status,
        TaskStatus::Failed
    );

    // Next action should be Strategy B (backtrack to OR alternative)
    let next = tree.next_action();
    assert_eq!(next, Some(strategy_b));

    // Strategy B succeeds
    tree.set_status(strategy_b, TaskStatus::Success);
    let final_status = tree.rollup_status();
    assert_eq!(final_status, Some(TaskStatus::Success));

    println!("OR backtracking: PASSED");
    println!("  Strategy A: Failed at step 2");
    println!("  Strategy B: Success (backtrack alternative)");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Serialization Tests (Checkpoint)
// ═══════════════════════════════════════════════════════════════════════════════

/// Test JSON export for checkpointing
#[test]
fn test_json_checkpoint() {
    let mut tree = PlannerTree::new("Checkpoint Test", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Main goal"));
    let and_node = tree.add_child(root, TaskNode::new_and("Steps")).unwrap();
    let action1 = tree
        .add_child(
            and_node,
            TaskNode::new_action("Step 1", "tool_1").with_input(serde_json::json!({"key": "value"})),
        )
        .unwrap();
    let action2 = tree
        .add_child(and_node, TaskNode::new_action("Step 2", "tool_2"))
        .unwrap();

    // Partially execute
    tree.set_status(action1, TaskStatus::Success);
    tree.set_result(action1, serde_json::json!({"output": "result1"}));

    // Export to JSON
    let json = tree.to_json().expect("Should export to JSON");

    println!("JSON Checkpoint:");
    println!(
        "{}",
        serde_json::to_string_pretty(&json).unwrap_or_default()
    );

    // Verify structure
    assert_eq!(json["name"], "Main goal");
    assert_eq!(json["node_type"], "goal");
    assert!(!json["children"].as_array().unwrap().is_empty());

    // Verify partial execution state is preserved
    let children = json["children"].as_array().unwrap();
    let and_json = &children[0];
    let action1_json = &and_json["children"][0];
    assert_eq!(action1_json["status"], "success");
    assert_eq!(action1_json["result"]["output"], "result1");
}

/// Test DOT export for visualization
#[test]
fn test_dot_export() {
    let mut tree = PlannerTree::new("DOT Test", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Deploy App"));
    let and_node = tree.add_child(root, TaskNode::new_and("Steps")).unwrap();
    let build = tree
        .add_child(and_node, TaskNode::new_action("Build", "cargo_build"))
        .unwrap();
    let test = tree
        .add_child(and_node, TaskNode::new_action("Test", "cargo_test"))
        .unwrap();
    let deploy = tree
        .add_child(and_node, TaskNode::new_action("Deploy", "k8s_deploy"))
        .unwrap();

    // Simulate partial execution
    tree.set_status(build, TaskStatus::Success);
    tree.set_status(test, TaskStatus::Running);

    let dot = tree.to_dot();

    println!("DOT Export:");
    println!("{}", dot);

    // Verify DOT format
    assert!(dot.contains("digraph PlanTree"));
    assert!(dot.contains("Deploy App"));
    assert!(dot.contains("Build"));
    assert!(dot.contains("green")); // Success color
    assert!(dot.contains("yellow")); // Running color
}

// ═══════════════════════════════════════════════════════════════════════════════
// Real-World Scenario Tests
// ═══════════════════════════════════════════════════════════════════════════════

/// Test: Research and summarize a topic (from OCF docs)
#[test]
fn test_research_scenario() {
    let mut tree = PlannerTree::new("Research Topic", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Research and summarize 'SOTA Memory'"));

    // Phase 1: Gather information (OR - multiple sources)
    let gather = tree
        .add_child(root, TaskNode::new_and("Gather information"))
        .unwrap();

    let search_or = tree
        .add_child(gather, TaskNode::new_or("Search sources"))
        .unwrap();
    tree.add_child(
        search_or,
        TaskNode::new_action("Search web", "web_search")
            .with_input(serde_json::json!({"query": "SOTA memory architecture"})),
    )
    .unwrap();
    tree.add_child(
        search_or,
        TaskNode::new_action("Search docs", "doc_search")
            .with_input(serde_json::json!({"query": "SOTA memory"})),
    )
    .unwrap();

    // Phase 2: Analyze (AND - all steps required)
    let analyze = tree
        .add_child(root, TaskNode::new_and("Analyze findings"))
        .unwrap();
    tree.add_child(
        analyze,
        TaskNode::new_action("Extract key points", "llm_extract"),
    )
    .unwrap();
    tree.add_child(
        analyze,
        TaskNode::new_action("Identify patterns", "llm_analyze"),
    )
    .unwrap();

    // Phase 3: Synthesize
    tree.add_child(
        root,
        TaskNode::new_action("Write summary", "llm_summarize"),
    )
    .unwrap();

    let stats = tree.stats();
    println!("Research Scenario:");
    println!("  Total nodes: {}", stats.total_nodes);
    println!("  Actions: {}", stats.actions);
    println!("  Structure: Goal -> Gather(OR) + Analyze(AND) + Synthesize");

    assert!(stats.actions >= 5);
}

/// Test: Multi-step code refactoring
#[test]
fn test_refactoring_scenario() {
    let mut tree = PlannerTree::new("Refactor Module", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Refactor memory module"));

    // Step 1: Analyze current code
    let analyze = tree
        .add_child(root, TaskNode::new_and("Analyze"))
        .unwrap();
    tree.add_child(
        analyze,
        TaskNode::new_action("Read files", "file_read")
            .with_input(serde_json::json!({"path": "src/memory/"})),
    )
    .unwrap();
    tree.add_child(
        analyze,
        TaskNode::new_action("Find patterns", "code_analyze"),
    )
    .unwrap();

    // Step 2: Plan changes
    tree.add_child(root, TaskNode::new_action("Create plan", "llm_plan"))
        .unwrap();

    // Step 3: Execute changes (OR - different strategies)
    let execute = tree
        .add_child(root, TaskNode::new_or("Execute strategy"))
        .unwrap();

    // Strategy A: Incremental
    let incremental = tree
        .add_child(execute, TaskNode::new_and("Incremental"))
        .unwrap();
    tree.add_child(
        incremental,
        TaskNode::new_action("Change file 1", "file_edit"),
    )
    .unwrap();
    tree.add_child(incremental, TaskNode::new_action("Test", "cargo_test"))
        .unwrap();
    tree.add_child(
        incremental,
        TaskNode::new_action("Change file 2", "file_edit"),
    )
    .unwrap();
    tree.add_child(incremental, TaskNode::new_action("Test", "cargo_test"))
        .unwrap();

    // Strategy B: Batch
    let batch = tree.add_child(execute, TaskNode::new_and("Batch")).unwrap();
    tree.add_child(batch, TaskNode::new_action("Change all", "file_edit"))
        .unwrap();
    tree.add_child(batch, TaskNode::new_action("Test all", "cargo_test"))
        .unwrap();

    // Step 4: Verify
    tree.add_child(root, TaskNode::new_action("Final verify", "cargo_clippy"))
        .unwrap();

    let stats = tree.stats();
    println!("Refactoring Scenario:");
    println!("  Total nodes: {}", stats.total_nodes);
    println!("  Actions: {}", stats.actions);

    // Export DOT for visualization
    let dot = tree.to_dot();
    assert!(dot.contains("Refactor"));
    assert!(dot.contains("Incremental"));
    assert!(dot.contains("Batch"));
}

// ═══════════════════════════════════════════════════════════════════════════════
// Statistics and Reporting
// ═══════════════════════════════════════════════════════════════════════════════

/// Test tree statistics
#[test]
fn test_tree_statistics() {
    let mut tree = PlannerTree::new("Stats Test", 10, 3);

    let root = tree.set_root(TaskNode::new_goal("Goal"));
    let and1 = tree.add_child(root, TaskNode::new_and("And 1")).unwrap();
    let or1 = tree.add_child(root, TaskNode::new_or("Or 1")).unwrap();

    let a1 = tree
        .add_child(and1, TaskNode::new_action("A1", "tool"))
        .unwrap();
    let a2 = tree
        .add_child(and1, TaskNode::new_action("A2", "tool"))
        .unwrap();
    let a3 = tree
        .add_child(or1, TaskNode::new_action("A3", "tool"))
        .unwrap();
    let a4 = tree
        .add_child(or1, TaskNode::new_action("A4", "tool"))
        .unwrap();

    // Set various statuses
    tree.set_status(a1, TaskStatus::Success);
    tree.set_status(a2, TaskStatus::Running);
    tree.set_status(a3, TaskStatus::Failed);
    // a4 remains Pending

    let stats = tree.stats();

    println!("Tree Statistics:");
    println!("  Total nodes: {}", stats.total_nodes);
    println!("  Actions: {}", stats.actions);
    println!("  Pending: {}", stats.pending);
    println!("  Running: {}", stats.running);
    println!("  Success: {}", stats.success);
    println!("  Failed: {}", stats.failed);
    println!("  Skipped: {}", stats.skipped);

    assert_eq!(stats.total_nodes, 7); // 1 goal + 2 AND/OR + 4 actions
    assert_eq!(stats.actions, 4);
    assert_eq!(stats.success, 1);
    assert_eq!(stats.running, 1);
    assert_eq!(stats.failed, 1);
    assert!(stats.pending >= 1); // At least a4 is pending
}

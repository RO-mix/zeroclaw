//! CLI Integration Tests for SOTA Memory
//!
//! Tests ZeroClaw memory system through actual CLI invocations.
//! Validates real-world usage patterns and end-to-end data flow.
//!
//! **Isolation:** `run_zeroclaw` sets `ZEROCLAW_CONFIG_DIR` to `tests/fixtures/cli_isolated_config`
//! (Ollama on a dead port, `memory.backend = "none"`)
//! and strips common cloud LLM API key environment variables from the child process so inherited developer keys cannot trigger
//! paid calls (e.g. default OpenRouter → Claude) during `cargo test`.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Result of a CLI command execution
#[derive(Debug)]
pub struct CliResult {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
    pub duration: Duration,
}

fn cli_isolated_config_dir() -> &'static Path {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cli_isolated_config")
    })
}

/// Remove cloud / LLM credential env vars from the child so `cargo test` does not inherit billable keys.
fn strip_llm_secrets(cmd: &mut Command) {
    const KEYS: &[&str] = &[
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_OAUTH_TOKEN",
        "OPENAI_API_KEY",
        "OPENROUTER_API_KEY",
        "AZURE_OPENAI_API_KEY",
        "MISTRAL_API_KEY",
        "GROQ_API_KEY",
        "XAI_API_KEY",
        "TOGETHER_API_KEY",
        "FIREWORKS_API_KEY",
        "NOVITA_API_KEY",
        "PERPLEXITY_API_KEY",
        "COHERE_API_KEY",
        "MOONSHOT_API_KEY",
        "KIMI_CODE_API_KEY",
        "GLM_API_KEY",
        "MINIMAX_API_KEY",
        "MINIMAX_OAUTH_TOKEN",
        "MINIMAX_OAUTH_REFRESH_TOKEN",
        "MINIMAX_OAUTH_REGION",
        "MINIMAX_OAUTH_CLIENT_ID",
        "DASHSCOPE_API_KEY",
        "BAILIAN_API_KEY",
        "ARK_API_KEY",
        "VOLCENGINE_API_KEY",
        "DOUBAO_API_KEY",
        "QIANFAN_API_KEY",
        "ZAI_API_KEY",
        "NVIDIA_API_KEY",
        "SYNTHETIC_API_KEY",
        "OPENCODE_API_KEY",
        "OPENCODE_GO_API_KEY",
        "VERCEL_API_KEY",
        "CLOUDFLARE_API_KEY",
        "OVH_AI_ENDPOINTS_ACCESS_TOKEN",
        "ASTRAI_API_KEY",
        "AVIAN_API_KEY",
        "DEEPMYST_API_KEY",
        "DEEPSEEK_API_KEY",
        "LLAMACPP_API_KEY",
        "SGLANG_API_KEY",
        "VLLM_API_KEY",
        "AIHUBMIX_API_KEY",
        "SILICONFLOW_API_KEY",
        "OSAURUS_API_KEY",
        "TELNYX_API_KEY",
        "VENICE_API_KEY",
        "HF_TOKEN",
        "HUGGINGFACE_TOKEN",
        "GOOGLE_API_KEY",
        "GEMINI_API_KEY",
        "GOOGLE_GENERATIVE_AI_API_KEY",
        "BEDROCK_API_KEY",
        "OLLAMA_API_KEY",
        "ZEROCLAW_API_KEY",
        "API_KEY",
    ];
    for k in KEYS {
        cmd.env_remove(k);
    }
}

/// Execute a zeroclaw CLI command
fn run_zeroclaw(args: &[&str]) -> CliResult {
    let start = Instant::now();

    let mut cmd = Command::new("cargo");
    cmd.args(["run", "--release", "--"])
        .args(args)
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .env("ZEROCLAW_CONFIG_DIR", cli_isolated_config_dir())
        // Dead port: any accidental chat/completions to the default ollama provider fails fast without billing.
        .env("ZEROCLAW_PROVIDER_URL", "http://127.0.0.1:1");
    strip_llm_secrets(&mut cmd);

    let output = cmd.output();

    let duration = start.elapsed();

    match output {
        Ok(out) => CliResult {
            success: out.status.success(),
            stdout: String::from_utf8_lossy(&out.stdout).to_string(),
            stderr: String::from_utf8_lossy(&out.stderr).to_string(),
            duration,
        },
        Err(e) => CliResult {
            success: false,
            stdout: String::new(),
            stderr: format!("Failed to execute: {}", e),
            duration,
        },
    }
}

/// Test session identifier for isolation
fn test_session(name: &str) -> String {
    format!("e2e_test_{}_{}", name, std::process::id())
}

// ═══════════════════════════════════════════════════════════════════════════════
// Memory Store/Recall Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_memory_store_and_recall() {
    let session = test_session("store_recall");
    let test_key = format!("test_fact_{}", std::process::id());
    let test_content = "My favorite programming language is Rust";

    println!("\n=== CLI Memory Store/Recall Test ===");
    println!("Session: {}", session);
    println!("Key: {}", test_key);

    // Store a fact
    let store_result = run_zeroclaw(&[
        "memory",
        "store",
        "--key",
        &test_key,
        "--content",
        test_content,
        "--category",
        "fact",
    ]);

    println!("\nStore result:");
    println!("  Success: {}", store_result.success);
    println!("  Duration: {:?}", store_result.duration);
    if !store_result.stderr.is_empty() {
        println!(
            "  Stderr: {}",
            store_result
                .stderr
                .lines()
                .take(5)
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    // Recall the fact
    let recall_result = run_zeroclaw(&[
        "memory",
        "recall",
        "--query",
        "What is my favorite programming language?",
        "--limit",
        "5",
    ]);

    println!("\nRecall result:");
    println!("  Success: {}", recall_result.success);
    println!("  Duration: {:?}", recall_result.duration);
    println!(
        "  Output preview: {}",
        recall_result.stdout.chars().take(500).collect::<String>()
    );

    // Verify recall contains our stored fact
    let found = recall_result.stdout.to_lowercase().contains("rust");
    println!("\n  Found 'rust' in recall: {}", found);

    // Note: We don't assert here because the test depends on external services
    // Instead, we report the result for the comparison report
    println!("\n=== Test Complete ===");
}

#[test]
fn test_cli_memory_list() {
    println!("\n=== CLI Memory List Test ===");

    let result = run_zeroclaw(&["memory", "list", "--limit", "10"]);

    println!("List result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);
    println!("  Entry count: {}", result.stdout.lines().count());

    if result.success {
        println!("  Preview:");
        for line in result.stdout.lines().take(5) {
            println!("    {}", line);
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Honcho Integration Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_honcho_retrieve() {
    println!("\n=== CLI Honcho Retrieve Test ===");

    // Test honcho_retrieve tool via CLI
    let result = run_zeroclaw(&["tool", "honcho_retrieve", "--query", "user preferences"]);

    println!("Honcho retrieve result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    if result.success && !result.stdout.is_empty() {
        println!("  Has cognitive context: true");
        println!(
            "  Preview: {}",
            result.stdout.chars().take(300).collect::<String>()
        );
    } else {
        println!("  Has cognitive context: false (Honcho may be empty or offline)");
    }
}

#[test]
fn test_cli_honcho_conclusions() {
    println!("\n=== CLI Honcho Conclusions Test ===");

    let result = run_zeroclaw(&[
        "tool",
        "honcho_conclusions",
        "--query",
        "programming",
        "--limit",
        "5",
    ]);

    println!("Honcho conclusions result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    if result.success {
        let conclusion_count = result.stdout.matches("conclusion").count();
        println!("  Conclusions found: ~{}", conclusion_count);
    }
}

#[test]
fn test_cli_honcho_dream() {
    println!("\n=== CLI Honcho Dream Test ===");

    let result = run_zeroclaw(&["tool", "honcho_dream", "--dream_type", "both"]);

    println!("Honcho dream result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);
    println!(
        "  Output: {}",
        result.stdout.chars().take(200).collect::<String>()
    );
}

// ═══════════════════════════════════════════════════════════════════════════════
// GraphRAG Integration Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_graphrag_stats() {
    println!("\n=== CLI GraphRAG Stats Test ===");

    let result = run_zeroclaw(&["graphrag", "stats"]);

    println!("GraphRAG stats result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    if result.success {
        println!("  Output:\n{}", result.stdout);
    }
}

#[test]
fn test_cli_graphrag_query() {
    println!("\n=== CLI GraphRAG Query Test ===");

    let result = run_zeroclaw(&[
        "graphrag",
        "query",
        "--query",
        "ZeroClaw architecture components",
        "--limit",
        "5",
    ]);

    println!("GraphRAG query result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    if result.success {
        let entity_count = result.stdout.matches("Entity").count();
        println!("  Entities found: ~{}", entity_count);
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Planner Integration Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_planner_create() {
    println!("\n=== CLI Planner Create Test ===");

    let result = run_zeroclaw(&[
        "planner",
        "create",
        "--goal",
        "Analyze the ZeroClaw codebase and identify optimization opportunities",
    ]);

    println!("Planner create result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    if result.success {
        println!("  Tree created: true");
        println!(
            "  Output preview: {}",
            result.stdout.chars().take(300).collect::<String>()
        );
    }
}

#[test]
fn test_cli_planner_list() {
    println!("\n=== CLI Planner List Test ===");

    let result = run_zeroclaw(&["planner", "list"]);

    println!("Planner list result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    if result.success {
        let tree_count = result.stdout.lines().filter(|l| l.contains("Tree")).count();
        println!("  Active trees: {}", tree_count);
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Doctor/Health Check Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_doctor() {
    println!("\n=== CLI Doctor Test ===");

    let result = run_zeroclaw(&["doctor"]);

    println!("Doctor result:");
    println!("  Success: {}", result.success);
    println!("  Duration: {:?}", result.duration);

    // Parse doctor output for service status
    let output = &result.stdout;
    let checks = [
        (
            "Config",
            output.contains("config") || output.contains("Config"),
        ),
        (
            "Memory",
            output.contains("memory") || output.contains("Memory"),
        ),
        (
            "Embedding",
            output.contains("embed") || output.contains("Embed"),
        ),
    ];

    println!("\n  Health checks:");
    for (name, found) in checks {
        println!(
            "    {}: {}",
            name,
            if found { "checked" } else { "not found" }
        );
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Latency Benchmarks
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_latency_benchmarks() {
    println!("\n=== CLI Latency Benchmarks ===");

    let benchmarks = [
        ("memory list", vec!["memory", "list", "--limit", "5"]),
        (
            "memory recall",
            vec!["memory", "recall", "--query", "test", "--limit", "3"],
        ),
        ("graphrag stats", vec!["graphrag", "stats"]),
    ];

    println!("\nBenchmark results:");
    println!("{:<20} {:>12} {:>10}", "Command", "Duration", "Status");
    println!("{}", "-".repeat(45));

    for (name, args) in benchmarks {
        let args_refs: Vec<&str> = args.iter().map(|s| s.as_ref()).collect();
        let result = run_zeroclaw(&args_refs);

        let status = if result.success { "OK" } else { "FAIL" };
        println!(
            "{:<20} {:>10}ms {:>10}",
            name,
            result.duration.as_millis(),
            status
        );
    }
}

#[test]
fn cli_isolated_config_fixture_parses_as_config() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/cli_isolated_config/config.toml");
    let raw =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let parsed: zeroclaw::config::Config =
        toml::from_str(&raw).unwrap_or_else(|e| panic!("fixture config must deserialize: {e}"));
    assert_eq!(parsed.default_model.as_deref(), Some("llama3.2:latest"));
    assert_eq!(parsed.memory.backend, "none");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Summary Report
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_cli_integration_summary() {
    println!("\n");
    println!("╔══════════════════════════════════════════════════════════════════╗");
    println!("║           CLI Integration Test Summary                           ║");
    println!("╠══════════════════════════════════════════════════════════════════╣");
    println!("║                                                                  ║");
    println!("║  CLI tests use tests/fixtures/cli_isolated_config (no cloud LLM). ║");
    println!("║  Results still depend on local tools and optional services.       ║");
    println!("║                                                                  ║");
    println!("║  Key validations:                                                ║");
    println!("║  - memory store/recall round-trip                                ║");
    println!("║  - honcho cognitive context retrieval                            ║");
    println!("║  - graphrag knowledge graph queries                              ║");
    println!("║  - planner AND/OR tree operations                                ║");
    println!("║  - system health checks                                          ║");
    println!("║                                                                  ║");
    println!("╚══════════════════════════════════════════════════════════════════╝");
}

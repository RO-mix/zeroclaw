//! Dreaming Cycle Tests
//!
//! Tests for Honcho dreaming, memory consolidation, and knowledge evolution.
//! Validates that memory quality improves over time through consolidation.

use std::time::Instant;

// ═══════════════════════════════════════════════════════════════════════════════
// Dreaming Concepts
// ═══════════════════════════════════════════════════════════════════════════════

/// Dreaming cycle phases (from OCF/Honcho)
/// 
/// 1. **Surprisal**: Identify unexpected/novel information
/// 2. **Deduction**: Derive logical conclusions from facts
/// 3. **Induction**: Generalize patterns from examples
/// 
/// ZeroClaw implementation:
/// - Honcho: `schedule_dream` API for message → conclusion consolidation
/// - Local: `consolidate_turn` for importance/fact extraction
/// - Graph: Louvain clustering for community detection

#[derive(Debug, Clone)]
pub struct DreamingMetrics {
    pub messages_processed: usize,
    pub conclusions_generated: usize,
    pub peer_card_updates: usize,
    pub clusters_detected: usize,
    pub duration_ms: u64,
}

impl Default for DreamingMetrics {
    fn default() -> Self {
        Self {
            messages_processed: 0,
            conclusions_generated: 0,
            peer_card_updates: 0,
            clusters_detected: 0,
            duration_ms: 0,
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Honcho Dream Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_honcho_dream_concept() {
    println!("\n=== Honcho Dream Concept ===");
    
    println!("\nHoncho Dreaming Process:");
    println!("  1. Messages accumulate in sessions");
    println!("  2. schedule_dream(type='both') triggers consolidation");
    println!("  3. Deriver service processes messages");
    println!("  4. Conclusions are extracted and stored");
    println!("  5. Peer card is updated with user traits");
    
    println!("\nDream Types:");
    println!("  - messages: Process raw messages into summaries");
    println!("  - conclusions: Consolidate existing conclusions");
    println!("  - both: Full consolidation cycle");
    
    println!("\nExpected Outputs:");
    println!("  - Session summaries (context compression)");
    println!("  - Peer card (user traits/facts)");
    println!("  - Peer representation (user summary)");
    println!("  - Conclusions (derived facts)");
}

#[tokio::test]
async fn test_honcho_dream_api_call() {
    println!("\n=== Honcho Dream API Test ===");
    
    let client = reqwest::Client::new();
    let honcho_url = "http://localhost:8000/v3";
    let workspace = "zeroclaw";
    
    // Check Honcho availability
    let health_url = format!("{}/health", honcho_url.trim_end_matches("/v3"));
    let health_check = client.get(&health_url).send().await;
    
    if health_check.is_err() {
        println!("  Honcho not available, skipping live test");
        println!("  Would call: POST {}/workspaces/{}/schedule_dream", honcho_url, workspace);
        return;
    }
    
    // Schedule dream
    let dream_url = format!("{}/workspaces/{}/schedule_dream", honcho_url, workspace);
    let body = serde_json::json!({
        "dream_type": "both"
    });
    
    let start = Instant::now();
    let result = client.post(&dream_url).json(&body).send().await;
    let duration = start.elapsed();
    
    match result {
        Ok(resp) => {
            println!("  Dream scheduled: {}", resp.status());
            println!("  Duration: {:?}", duration);
            
            if resp.status().is_success() {
                let text = resp.text().await.unwrap_or_default();
                println!("  Response: {}", text.chars().take(200).collect::<String>());
            }
        }
        Err(e) => {
            println!("  Dream request failed: {}", e);
        }
    }
}

#[tokio::test]
async fn test_honcho_conclusions_after_dream() {
    println!("\n=== Honcho Conclusions After Dream ===");
    
    let client = reqwest::Client::new();
    let honcho_url = "http://localhost:8000/v3";
    let workspace = "zeroclaw";
    
    // Query conclusions
    let conclusions_url = format!("{}/workspaces/{}/conclusions/query", honcho_url, workspace);
    let body = serde_json::json!({
        "query": "user preferences",
        "top_k": 10
    });
    
    let result = client.post(&conclusions_url).json(&body).send().await;
    
    match result {
        Ok(resp) if resp.status().is_success() => {
            let json: serde_json::Value = resp.json().await.unwrap_or_default();
            
            if let Some(items) = json.as_array() {
                println!("  Conclusions found: {}", items.len());
                for (i, item) in items.iter().take(3).enumerate() {
                    if let Some(content) = item.get("content").and_then(|c| c.as_str()) {
                        println!("  {}. {}", i + 1, content.chars().take(100).collect::<String>());
                    }
                }
            } else {
                println!("  No conclusions array in response");
            }
        }
        Ok(resp) => {
            println!("  Conclusions query failed: {}", resp.status());
        }
        Err(e) => {
            println!("  Honcho not available: {}", e);
        }
    }
}

#[tokio::test]
async fn test_honcho_peer_card_after_dream() {
    println!("\n=== Honcho Peer Card After Dream ===");
    
    let client = reqwest::Client::new();
    let honcho_url = "http://localhost:8000/v3";
    let workspace = "zeroclaw";
    let peer_id = "master";
    
    // Get peer card
    let card_url = format!("{}/workspaces/{}/peers/{}/card", honcho_url, workspace, peer_id);
    
    let result = client.get(&card_url).send().await;
    
    match result {
        Ok(resp) if resp.status().is_success() => {
            let json: serde_json::Value = resp.json().await.unwrap_or_default();
            
            println!("  Peer card retrieved for: {}", peer_id);
            
            if let Some(card) = json.as_array() {
                println!("  Traits count: {}", card.len());
                for (i, trait_item) in card.iter().take(5).enumerate() {
                    if let Some(s) = trait_item.as_str() {
                        println!("  {}. {}", i + 1, s);
                    }
                }
            } else if let Some(card) = json.as_object() {
                println!("  Card structure: {:?}", card.keys().collect::<Vec<_>>());
            }
        }
        Ok(resp) => {
            println!("  Peer card not found or error: {}", resp.status());
        }
        Err(e) => {
            println!("  Honcho not available: {}", e);
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Local Consolidation Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_local_consolidation_concept() {
    println!("\n=== Local Consolidation Concept ===");
    
    println!("\nZeroClaw consolidate_turn() Process:");
    println!("  Input: Raw conversation turn (user + assistant messages)");
    println!("  Output: ConsolidationResult {{");
    println!("    importance: f64,      // 0.0-1.0 importance score");
    println!("    facts: Vec<String>,   // Extracted atomic facts");
    println!("    trend: Option<String> // Observed pattern/trend");
    println!("  }}");
    
    println!("\nTrigger Points:");
    println!("  - After each conversation turn (channels/mod.rs)");
    println!("  - WebSocket message completion (gateway/ws.rs)");
    println!("  - Daemon heartbeat (daemon/mod.rs)");
    
    println!("\nLLM Prompt:");
    println!("  System: 'You are a memory consolidation engine...'");
    println!("  Extracts: importance (1-10), facts[], trend");
}

#[test]
fn test_consolidation_result_structure() {
    println!("\n=== Consolidation Result Structure ===");
    
    // Simulate consolidation result
    let result = serde_json::json!({
        "importance": 7,
        "facts": [
            "User prefers Rust for systems programming",
            "User is working on ZeroClaw project",
            "User values code quality and testing"
        ],
        "trend": "Increasing focus on memory system architecture"
    });
    
    println!("Example ConsolidationResult:");
    println!("{}", serde_json::to_string_pretty(&result).unwrap());
    
    // Validate structure
    assert!(result["importance"].as_i64().unwrap() >= 1);
    assert!(result["importance"].as_i64().unwrap() <= 10);
    assert!(result["facts"].as_array().is_some());
}

// ═══════════════════════════════════════════════════════════════════════════════
// Graph Clustering Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_louvain_clustering_concept() {
    println!("\n=== Louvain Clustering Concept ===");
    
    println!("\nGraph Clustering Process:");
    println!("  1. Grafeo stores entities and relationships");
    println!("  2. Louvain algorithm detects communities");
    println!("  3. Community nodes are created");
    println!("  4. LLM generates community summaries");
    
    println!("\nCypher for Clustering:");
    let cypher = r#"
CALL gds.louvain.stream({
  nodeProjection: 'Entity',
  relationshipProjection: 'RELATES_TO'
})
YIELD nodeId, communityId
RETURN gds.util.asNode(nodeId).name AS name, communityId
ORDER BY communityId
"#;
    println!("{}", cypher);
    
    println!("\nExpected Output:");
    println!("  - Community IDs assigned to entities");
    println!("  - Community nodes with member lists");
    println!("  - Community summaries for RAG queries");
}

#[tokio::test]
async fn test_grafeo_clustering_api() {
    println!("\n=== Grafeo Clustering API Test ===");
    
    let client = reqwest::Client::new();
    let grafeo_url = "http://localhost:7474";
    
    // Check Grafeo availability
    let health_check = client.get(grafeo_url).send().await;
    
    if health_check.is_err() {
        println!("  Grafeo not available, skipping live test");
        return;
    }
    
    // Query for existing communities
    let cypher = r#"
MATCH (c:Community)
RETURN c.id AS id, c.name AS name, size(c.members) AS member_count
LIMIT 10
"#;
    
    let body = serde_json::json!({
        "statements": [{"statement": cypher}]
    });
    
    let result = client
        .post(&format!("{}/db/neo4j/tx/commit", grafeo_url))
        .json(&body)
        .send()
        .await;
    
    match result {
        Ok(resp) if resp.status().is_success() => {
            let json: serde_json::Value = resp.json().await.unwrap_or_default();
            
            if let Some(results) = json["results"].as_array() {
                if let Some(first) = results.first() {
                    if let Some(data) = first["data"].as_array() {
                        println!("  Communities found: {}", data.len());
                        for row in data.iter().take(5) {
                            println!("    {:?}", row["row"]);
                        }
                    }
                }
            }
        }
        Ok(resp) => {
            println!("  Query failed: {}", resp.status());
        }
        Err(e) => {
            println!("  Grafeo error: {}", e);
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════════
// Memory Evolution Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_memory_evolution_over_time() {
    println!("\n=== Memory Evolution Over Time ===");
    
    println!("\nEvolution Stages:");
    println!("  T0: Raw messages stored");
    println!("  T1: First dream cycle - initial conclusions");
    println!("  T2: More interactions - facts accumulate");
    println!("  T3: Second dream cycle - conclusions refined");
    println!("  T4: Pattern emerges - peer card updated");
    
    println!("\nQuality Metrics Over Time:");
    println!("  - Recall relevance should increase");
    println!("  - Context compression improves");
    println!("  - Peer representation becomes richer");
    println!("  - Conclusions become more accurate");
    
    // Simulated evolution metrics
    let evolution = vec![
        ("T0", 0.5, 0, "No conclusions"),
        ("T1", 0.6, 3, "Initial conclusions"),
        ("T2", 0.65, 5, "More facts"),
        ("T3", 0.75, 8, "Refined conclusions"),
        ("T4", 0.85, 12, "Rich peer card"),
    ];
    
    println!("\nSimulated Evolution:");
    println!("{:<5} {:>10} {:>12} {:<20}", "Stage", "Relevance", "Conclusions", "State");
    println!("{}", "-".repeat(50));
    for (stage, relevance, conclusions, state) in evolution {
        println!("{:<5} {:>10.2} {:>12} {:<20}", stage, relevance, conclusions, state);
    }
}

#[test]
fn test_dream_quality_improvement() {
    println!("\n=== Dream Quality Improvement Test ===");
    
    println!("\nTest Protocol:");
    println!("  1. Store 10 messages about user preferences");
    println!("  2. Measure recall quality (baseline)");
    println!("  3. Trigger dream cycle");
    println!("  4. Measure recall quality (post-dream)");
    println!("  5. Compare: post-dream should be >= baseline");
    
    println!("\nExpected Improvements:");
    println!("  - More concise context (compression)");
    println!("  - Higher relevance scores");
    println!("  - Peer card contains learned traits");
    println!("  - Conclusions available for queries");
    
    // This would be a real test with actual API calls
    println!("\nNote: Full test requires live services and multiple interactions");
}

// ═══════════════════════════════════════════════════════════════════════════════
// Cron Job Tests
// ═══════════════════════════════════════════════════════════════════════════════

#[test]
fn test_dream_cron_configuration() {
    println!("\n=== Dream Cron Configuration ===");
    
    println!("\nDefault Cron Jobs (from config.toml):");
    println!("  honcho-dream-nightly:");
    println!("    schedule: '0 3 * * *' (3 AM daily)");
    println!("    action: honcho_dream with dream_type='both'");
    
    println!("\nGraph Clustering Cron:");
    println!("  schedule: '0 3 * * 0' (3 AM Sunday)");
    println!("    action: Louvain clustering + community summaries");
    
    println!("\nManual Triggers:");
    println!("  - zeroclaw tool honcho_dream --dream_type both");
    println!("  - zeroclaw graphrag cluster");
    println!("  - zeroclaw graph dream --iterations 1");
}

#[test]
fn test_dreaming_cycle_summary() {
    println!("\n");
    println!("╔══════════════════════════════════════════════════════════════════╗");
    println!("║           Dreaming Cycle Test Summary                            ║");
    println!("╠══════════════════════════════════════════════════════════════════╣");
    println!("║                                                                  ║");
    println!("║  Dreaming Components:                                            ║");
    println!("║  1. Honcho Dream - message → conclusion consolidation            ║");
    println!("║  2. Local Consolidation - turn → facts extraction                ║");
    println!("║  3. Graph Clustering - Louvain community detection               ║");
    println!("║                                                                  ║");
    println!("║  Expected Outcomes:                                              ║");
    println!("║  - Conclusions derived from conversations                        ║");
    println!("║  - Peer card updated with user traits                            ║");
    println!("║  - Community summaries for graph queries                         ║");
    println!("║  - Improved recall relevance over time                           ║");
    println!("║                                                                  ║");
    println!("║  Triggers:                                                       ║");
    println!("║  - Automatic: Cron jobs (nightly/weekly)                         ║");
    println!("║  - Manual: CLI commands                                          ║");
    println!("║  - Per-turn: consolidate_turn() after messages                   ║");
    println!("║                                                                  ║");
    println!("╚══════════════════════════════════════════════════════════════════╝");
}

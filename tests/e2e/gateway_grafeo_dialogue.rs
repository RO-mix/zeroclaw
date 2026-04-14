//! Gateway WebSocket: обычный диалог как в UI; граф проверяем как **бэкенд** после работы ZeroClaw.
//!
//! Тест **не** пишет в Grafeo из Cypher. Данные в графе (если появятся) создаёт **тот же** процесс gateway:
//! консолидация после хода (`consolidate_turn` → `memory.store` с JSON графа → `GrafeoMemory`). Обращения к Grafeo
//! из теста — **только чтение** (снимок узлов / счётчики) для наблюдения.
//!
//! ## Согласование с конфигом gateway
//!
//! - **`[memory.grafeo].namespace`** и **`GRAFEO_E2E_NAMESPACE`** (дефолт `zeroclaw_main` как в `.zeroclaw/config.toml`).
//! - **`memory.auto_save`** / поведение консолидации: без фоновой консолидации узлы в Grafeo могут не появиться —
//!   тест всё равно проверяет успешный диалог; снимки Grafeo покажут фактическое состояние.
//! - Стадии **`graph` / `graph_rag`** в `retrieval_stages` — как в вашем конфиге; логи gateway см. ниже.
//!
//! ## Логи процесса gateway
//!
//! - `RUST_LOG=info`: **`graph_rag query completed`**, **`consolidation complete`** (сущности).
//! - `debug`: `retrieval pipeline: graph stage returned` и т.д.
//!
//! ## Переменные окружения
//!
//! - `ZEROCLAW_GATEWAY_WS`, `ZEROCLAW_GATEWAY_URL`, `ZEROCLAW_GATEWAY_PATH_PREFIX`, `ZEROCLAW_GATEWAY_TOKEN`
//! - `GRAFEO_E2E_NAMESPACE` — namespace для **read-only** снимков (как у `[memory.grafeo].namespace`)
//! - `ZEROCLAW_E2E_WS_SESSION_ID` — тот же `session_id`, что в UI (опционально)
//! - `ZEROCLAW_E2E_CONSOLIDATION_WAIT_SECS` — пауза после 1-го `done` под фоновую консолидацию (по умолчанию `15`)
//! - `ZEROCLAW_E2E_ASSERT_GRAPH_RECALL=1` — хотя бы в одном ходе в `memory_recall` есть `graph_rag:` или `graph:`
//!
//! Запуск: `cargo test --test test_e2e gateway_grafeo_dialogue -- --nocapture`

use super::sota_memory_harness::{GrafeoTestClient, check_services, grafeo_url};
use anyhow::{Context, Result};
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::time::Duration;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{
        Message,
        http::{HeaderValue, Request},
    },
};

const DEFAULT_GATEWAY_HTTP: &str = "http://127.0.0.1:42617";
const DEFAULT_GRAFEO_NS: &str = "zeroclaw_main";
const DEFAULT_WS_SESSION_ID: &str = "zc_e2e_grafeo_gateway";
/// Фраза в репликах пользователя; консолидация может вынести её в сущность графа.
const DIAG_KEYWORD: &str = "ZcGraphDiagToken";

fn grafeo_e2e_namespace() -> String {
    std::env::var("GRAFEO_E2E_NAMESPACE").unwrap_or_else(|_| DEFAULT_GRAFEO_NS.to_string())
}

fn consolidation_wait_secs() -> u64 {
    std::env::var("ZEROCLAW_E2E_CONSOLIDATION_WAIT_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(15)
        .clamp(3, 120)
}

fn ws_session_id() -> String {
    std::env::var("ZEROCLAW_E2E_WS_SESSION_ID")
        .unwrap_or_else(|_| DEFAULT_WS_SESSION_ID.to_string())
}

fn gateway_path_prefix() -> String {
    std::env::var("ZEROCLAW_GATEWAY_PATH_PREFIX").unwrap_or_default()
}

fn build_health_url(http_base: &str) -> String {
    let base = http_base.trim_end_matches('/');
    let pfx = gateway_path_prefix();
    if pfx.is_empty() {
        format!("{base}/health")
    } else {
        format!("{base}{}/health", pfx.trim_end_matches('/'))
    }
}

async fn gateway_http_reachable(http_base: &str) -> bool {
    let url = build_health_url(http_base);
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    client
        .get(url)
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false)
}

enum WsConnect {
    Url(String),
    Request(Request<()>),
}

fn websocket_connect_spec() -> Result<WsConnect> {
    let token = std::env::var("ZEROCLAW_GATEWAY_TOKEN").unwrap_or_default();
    let pfx = gateway_path_prefix();
    let chat_path = if pfx.is_empty() {
        "/ws/chat".to_string()
    } else {
        format!("{}/ws/chat", pfx.trim_end_matches('/'))
    };

    if let Ok(ws) = std::env::var("ZEROCLAW_GATEWAY_WS") {
        let ws = ws.trim().to_string();
        if ws.is_empty() {
            anyhow::bail!("ZEROCLAW_GATEWAY_WS is set but empty");
        }
        if !token.is_empty() {
            let req = Request::builder()
                .uri(&ws)
                .header(
                    "Authorization",
                    HeaderValue::from_str(&format!("Bearer {token}"))
                        .map_err(|e| anyhow::anyhow!("invalid token for header: {e}"))?,
                )
                .body(())
                .map_err(|e| anyhow::anyhow!("request build: {e}"))?;
            return Ok(WsConnect::Request(req));
        }
        return Ok(WsConnect::Url(ws));
    }

    let http_base =
        std::env::var("ZEROCLAW_GATEWAY_URL").unwrap_or_else(|_| DEFAULT_GATEWAY_HTTP.to_string());
    let rest = http_base
        .trim_start_matches("https://")
        .trim_start_matches("http://");
    let scheme = if http_base.starts_with("https://") {
        "wss"
    } else {
        "ws"
    };
    let mut u = format!("{scheme}://{rest}{chat_path}");
    u.push('?');
    u.push_str("session_id=");
    u.push_str(&ws_session_id());
    if !token.is_empty() {
        u.push_str("&token=");
        u.push_str(&token);
    }
    Ok(WsConnect::Url(u))
}

/// Только наблюдение: счётчик узлов и выборка свойств (без MERGE/DELETE).
async fn grafeo_readonly_snapshot(grafeo: &GrafeoTestClient, ns: &str, label: &str) {
    let count = match grafeo.node_count(ns).await {
        Ok(c) => c,
        Err(e) => {
            println!("{label}: Grafeo node_count failed: {e}");
            return;
        }
    };
    println!("{label}: Grafeo nodes in namespace \"{ns}\" = {count}");

    let ns_esc = ns.replace('\'', "\\'");
    let list_q = format!(
        "MATCH (n) WHERE n.namespace = '{}' \
         RETURN n.name AS name, n.id AS id, labels(n) AS labels LIMIT 40",
        ns_esc
    );
    match grafeo.query(&list_q).await {
        Ok(val) => println!("{label}: Grafeo sample (read-only): {val}"),
        Err(e) => println!("{label}: Grafeo list query failed: {e}"),
    }
}

#[derive(Default)]
struct TurnOutcome {
    saw_done: bool,
    saw_error: bool,
    error_code: String,
}

/// Дождаться `session_start`.
async fn ws_wait_session_start<S>(ws: &mut S) -> Result<()>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let read_deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if tokio::time::Instant::now() > read_deadline {
            anyhow::bail!("timeout waiting for session_start");
        }
        let next = tokio::time::timeout(Duration::from_secs(25), ws.next()).await;
        let msg = match next {
            Ok(Some(Ok(Message::Text(t)))) => t.to_string(),
            Ok(Some(Ok(Message::Binary(b)))) => String::from_utf8_lossy(&b).into_owned(),
            Ok(Some(Ok(Message::Ping(_))))
            | Ok(Some(Ok(Message::Pong(_))))
            | Ok(Some(Ok(Message::Frame(_)))) => continue,
            Ok(Some(Ok(Message::Close(_)))) => anyhow::bail!("ws closed before session_start"),
            Ok(Some(Err(e))) => anyhow::bail!("ws read error: {e}"),
            Ok(None) => anyhow::bail!("ws stream ended before session_start"),
            Err(_) => anyhow::bail!("timeout waiting for ws frame (session_start)"),
        };

        let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
        let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");
        if ty == "session_start" {
            return Ok(());
        }
        if ty == "error" {
            anyhow::bail!("server error before session_start: {v}");
        }
    }
}

/// Отправить пользовательское сообщение и читать до `done` / ошибки.
async fn ws_send_and_wait_done<S>(
    ws: &mut S,
    user_content: &str,
    graph_recall_hint: &mut bool,
) -> Result<TurnOutcome>
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>>
        + SinkExt<Message>
        + Unpin,
{
    let payload = serde_json::json!({
        "type": "message",
        "content": user_content,
    });
    ws.send(Message::Text(payload.to_string().into()))
        .await
        .map_err(|_| anyhow::anyhow!("send user message failed (WebSocket sink)"))?;

    let turn_deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut out = TurnOutcome::default();

    while tokio::time::Instant::now() < turn_deadline {
        let next = tokio::time::timeout(Duration::from_secs(120), ws.next()).await;
        let msg = match next {
            Ok(Some(Ok(Message::Text(t)))) => t.to_string(),
            Ok(Some(Ok(Message::Binary(b)))) => String::from_utf8_lossy(&b).into_owned(),
            Ok(Some(Ok(Message::Ping(_))))
            | Ok(Some(Ok(Message::Pong(_))))
            | Ok(Some(Ok(Message::Frame(_)))) => continue,
            Ok(Some(Ok(Message::Close(_)))) => break,
            Ok(Some(Err(e))) => anyhow::bail!("ws read error: {e}"),
            Ok(None) => break,
            Err(_) => anyhow::bail!("timeout waiting for agent response (done/error)"),
        };

        let v: Value = serde_json::from_str(&msg).unwrap_or(Value::Null);
        let ty = v.get("type").and_then(|x| x.as_str()).unwrap_or("");

        match ty {
            "tool_result" => {
                let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
                let output = v.get("output").and_then(|x| x.as_str()).unwrap_or("");
                if name == "memory_recall"
                    && (output.contains("graph_rag:") || output.contains("graph:"))
                {
                    *graph_recall_hint = true;
                }
            }
            "done" => {
                out.saw_done = true;
                return Ok(out);
            }
            "error" => {
                out.saw_error = true;
                out.error_code = v
                    .get("code")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                println!("Gateway error event: {v}");
                return Ok(out);
            }
            _ => {}
        }
    }

    Ok(out)
}

#[tokio::test]
async fn gateway_grafeo_dialogue_round_trip() -> Result<()> {
    let services = check_services().await;
    if !services.grafeo {
        println!("Skipping: Grafeo not available ({})", services.summary());
        return Ok(());
    }

    let http_base =
        std::env::var("ZEROCLAW_GATEWAY_URL").unwrap_or_else(|_| DEFAULT_GATEWAY_HTTP.to_string());
    if !gateway_http_reachable(&http_base).await {
        println!(
            "Skipping: gateway HTTP not reachable at {} (set ZEROCLAW_GATEWAY_URL / PATH_PREFIX)",
            build_health_url(&http_base)
        );
        return Ok(());
    }

    let ns = grafeo_e2e_namespace();
    let wait_consolidation = consolidation_wait_secs();

    println!(
        "Grafeo URL (read-only control): {} | namespace: {} | gateway: {}",
        grafeo_url(),
        ns,
        build_health_url(&http_base)
    );
    println!(
        "Dialogue-only test: no Cypher writes from the test; consolidation + memory pipeline run inside gateway."
    );
    println!(
        "After turn 1, waiting {wait_consolidation}s for background consolidation (tokio::spawn in gateway WS handler)."
    );

    let grafeo = GrafeoTestClient::new();
    grafeo_readonly_snapshot(&grafeo, &ns, "before_dialogue").await;

    let spec = match websocket_connect_spec() {
        Ok(s) => s,
        Err(e) => {
            println!("Skipping: could not build WebSocket connect spec: {e}");
            return Ok(());
        }
    };

    let (mut ws, _) = match spec {
        WsConnect::Url(url) => connect_async(url.as_str())
            .await
            .context("WebSocket connect_async failed (token / URL / TLS)?"),
        WsConnect::Request(req) => connect_async(req)
            .await
            .context("WebSocket connect_async failed (token / URL / TLS)?"),
    }?;

    let strict_graph = std::env::var("ZEROCLAW_E2E_ASSERT_GRAPH_RECALL")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut graph_recall_hint = false;

    ws_wait_session_start(&mut ws).await?;

    // Ход 1: явная формулировка факта — та же семантика, что «запомни», без отдельного API теста.
    let turn1_msg = format!(
        "Please remember this for our work session: {DIAG_KEYWORD} is the codeword we use to verify the knowledge graph backend. Reply very briefly."
    );
    let t1 = ws_send_and_wait_done(&mut ws, &turn1_msg, &mut graph_recall_hint).await?;
    if t1.saw_error {
        let _ = ws.close(None).await;
        anyhow::bail!("gateway WebSocket error turn 1 (code={})", t1.error_code);
    }
    assert!(t1.saw_done, "expected WebSocket 'done' after turn 1");

    tokio::time::sleep(Duration::from_secs(wait_consolidation)).await;
    grafeo_readonly_snapshot(&grafeo, &ns, "after_turn1_and_consolidation_wait").await;

    // Ход 2: вопрос по контексту / памяти — recall + стадии графа в gateway.
    let turn2_msg = format!(
        "What is {DIAG_KEYWORD} in our session? Answer briefly; use memory_recall if helpful."
    );
    let t2 = ws_send_and_wait_done(&mut ws, &turn2_msg, &mut graph_recall_hint).await?;
    let _ = ws.close(None).await;

    if t2.saw_error {
        anyhow::bail!("gateway WebSocket error turn 2 (code={})", t2.error_code);
    }
    assert!(t2.saw_done, "expected WebSocket 'done' after turn 2");

    tokio::time::sleep(Duration::from_secs(4)).await;
    grafeo_readonly_snapshot(&grafeo, &ns, "after_turn2").await;

    if strict_graph {
        assert!(
            graph_recall_hint,
            "ZEROCLAW_E2E_ASSERT_GRAPH_RECALL=1 but no memory_recall contained graph_rag:/graph: — model-dependent; inspect Grafeo snapshots and gateway logs"
        );
    }

    Ok(())
}

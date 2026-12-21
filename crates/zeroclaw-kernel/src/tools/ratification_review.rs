//! Тул `ratification_review` — подпись пакетов ратификации агентом-куратором
//! (режим `[memory.ratification] delivery_mode = "agent"`, контур RAM).
//!
//! Канальный граммат-парсер в этом режиме выключен (см.
//! `agent::ratification::intercept_operator_signature`): оператор отвечает
//! агенту свободной формой, агент вызывает этот тул. Доверенная граница —
//! агент из `delivery_agent`: signer'ом идёт `ratification.principal`
//! (решение оператора, relay'нутое куратором; self-ратификация агентом по
//! построению невозможна — тул не принимает signer из аргументов).
//! Без режима "agent" тул работает и в прямом режиме (тот же apply-путь,
//! что у граммат-парсера) — удобно для TUI/CLI-подписи без канала.

use crate::agent::ratification;
use crate::i18n::{get_required_cli_string, get_required_cli_string_with_args};
use crate::security::SecurityPolicy;
use crate::security::policy::ToolOperation;
use async_trait::async_trait;
use serde_json::json;
use std::sync::Arc;
use zeroclaw_api::tool::{Tool, ToolOutput, ToolResult};
use zeroclaw_config::schema::Config;
use zeroclaw_memory::proposals::{self, ItemDecision};

pub struct RatificationReviewTool {
    config: Arc<Config>,
    security: Arc<SecurityPolicy>,
}

impl RatificationReviewTool {
    pub const NAME: &'static str = "ratification_review";

    pub fn new(config: Arc<Config>, security: Arc<SecurityPolicy>) -> Self {
        Self { config, security }
    }

    fn ratification_gate(&self) -> Result<(), String> {
        let ratification = &self.config.memory.ratification;
        if !ratification.enabled {
            return Err("ratification is disabled ([memory.ratification].enabled = false)".into());
        }
        if ratification.principal.is_empty() {
            return Err(
                "ratification principal is not configured ([memory.ratification].principal)"
                    .into(),
            );
        }
        Ok(())
    }

    fn open_db(&self) -> anyhow::Result<rusqlite::Connection> {
        let db = proposals::proposals_db_path(&self.config.data_dir);
        if !db.exists() {
            anyhow::bail!("ratification database does not exist yet (no proposals queued)");
        }
        let conn = rusqlite::Connection::open(&db)
            .map_err(|e| anyhow::anyhow!("ratification database unavailable: {e}"))?;
        conn.busy_timeout(proposals::PROPOSALS_BUSY_TIMEOUT)
            .map_err(|e| anyhow::anyhow!("ratification database busy: {e}"))?;
        Ok(conn)
    }

    /// Позиции: "" | "all" → None (все), "1,3", "1-3", "1,3-5".
    fn parse_positions(raw: Option<&str>) -> Result<Option<Vec<u32>>, String> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let norm = raw.to_lowercase();
        if norm == "all" || norm == "все" {
            return Ok(None);
        }
        let mut out: Vec<u32> = Vec::new();
        for part in raw.split(',') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((a, b)) = part.split_once('-') {
                let start: u32 = a
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid position range `{part}`"))?;
                let end: u32 = b
                    .trim()
                    .parse()
                    .map_err(|_| format!("invalid position range `{part}`"))?;
                if start == 0 || end < start || end.saturating_sub(start) > 100 {
                    return Err(format!("invalid position range `{part}`"));
                }
                out.extend(start..=end);
            } else {
                let pos: u32 = part
                    .parse()
                    .map_err(|_| format!("invalid position `{part}` (use `1,3`, `1-3` or `all`)"))?;
                if pos == 0 {
                    return Err(format!("invalid position `{part}` (positions are 1-based)"));
                }
                out.push(pos);
            }
        }
        out.sort_unstable();
        out.dedup();
        if out.is_empty() {
            return Ok(None);
        }
        Ok(Some(out))
    }

    fn handle_list(&self) -> anyhow::Result<ToolResult> {
        let conn = self.open_db()?;
        let open = proposals::open_packet_summaries(&conn)?;
        let mut text = get_required_cli_string("cli-ratification-open-packets-header");
        for (packet_id, pending) in &open {
            text.push('\n');
            text.push_str(&get_required_cli_string_with_args(
                "cli-ratification-open-packet-line",
                &[("packet", packet_id), ("pending", &pending.to_string())],
            ));
        }
        if open.is_empty() {
            text.push_str("\n  (none)");
        }
        Ok(ToolResult {
            success: true,
            output: text.into(),
            error: None,
        })
    }

    fn handle_show(&self, packet_id: Option<&str>) -> anyhow::Result<ToolResult> {
        let conn = self.open_db()?;
        let packet = match packet_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => proposals::packet_by_id(&conn, id)?,
            None => proposals::active_packet(&conn)?,
        };
        let Some(packet) = packet else {
            return Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some("no open packet awaiting signature".into()),
            });
        };
        Ok(ToolResult {
            success: true,
            output: ratification::render_packet(&packet).into(),
            error: None,
        })
    }

    fn handle_decision(
        &self,
        accept: bool,
        packet_id: Option<&str>,
        positions: Option<&str>,
        reason: Option<&str>,
    ) -> anyhow::Result<ToolResult> {
        let conn = self.open_db()?;
        let ratification_cfg = &self.config.memory.ratification;
        let packet = match packet_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => proposals::packet_by_id(&conn, id)?,
            None => proposals::active_packet(&conn)?,
        };
        let Some(packet) = packet else {
            return Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some("no open packet awaiting signature".into()),
            });
        };
        let positions = Self::parse_positions(positions).map_err(anyhow::Error::msg)?;
        // apply_signed трактует пустой список решений как «все принять»
        // (конвенция глагольной подписи «утверждаю»). Для reject-all пустой
        // список раскрываем явно — иначе «отклоняю без позиций» молча
        // одобрило бы пакет.
        let decisions: Vec<(u32, ItemDecision)> = match (&positions, accept) {
            (None, true) => Vec::new(),
            (None, false) => packet
                .items
                .iter()
                .map(|item| (item.position, ItemDecision::Reject))
                .collect(),
            (Some(list), _) => list
                .iter()
                .map(|pos| {
                    (
                        *pos,
                        if accept {
                            ItemDecision::Accept
                        } else {
                            ItemDecision::Reject
                        },
                    )
                })
                .collect(),
        };
        // Signer — principal: решение оператора, relay'нутое доверенным
        // агентом-куратором. Аргументом signer не передаётся — агент не может
        // подписать от чужого лица или от себя.
        let signer = ratification_cfg.principal.clone();
        let reason = reason.map(str::trim).filter(|s| !s.is_empty());
        if !accept && reason.is_none() {
            return Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some(
                    "reject without a reason is refused: pass `reason` (the agent relays it to the operator's record)"
                        .into(),
                ),
            });
        }
        match proposals::apply_signed(
            &conn,
            ratification_cfg,
            &packet,
            &signer,
            &decisions,
            reason,
            Some(&self.config.data_dir),
            self.config.memory.debug_decisions,
        ) {
            Ok(outcome) => Ok(ToolResult {
                success: true,
                output: ratification::render_apply_outcome(&outcome, &packet).into(),
                error: None,
            }),
            Err(e) => Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some(format!("{e:#}")),
            }),
        }
    }
}

#[async_trait]
impl Tool for RatificationReviewTool {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn description(&self) -> &str {
        "Review and sign ratification packets on behalf of the operator (self-correction cycle). Use 'list' to see open packets, 'show' to render the active packet (or a specific packet_id), 'approve' to ratify positions (empty positions = all), 'reject' to refuse positions with a mandatory reason. Verdicts are recorded with receipts exactly like operator text signatures."
    }

    fn parameters_schema(&self) -> serde_json::Value {
        json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": ["list", "show", "approve", "reject"],
                    "description": "Action: list open packets, show the active packet, approve positions, or reject positions"
                },
                "packet_id": {
                    "type": "string",
                    "description": "Optional packet id; omitted = the active (newest delivered) packet"
                },
                "positions": {
                    "type": "string",
                    "description": "Positions to decide: '1', '1,3', '1-3', 'all' (or omit = all positions). Only for approve/reject."
                },
                "reason": {
                    "type": "string",
                    "description": "Mandatory for reject: why the position is refused (recorded in the receipt trail)"
                }
            },
            "required": ["action"]
        })
    }

    /// Подпись несёт authority оператора (principal), а не текущего RPC-
    /// principal: не-admin RPC-сессии тул не видят.
    fn requires_unrestricted_principal(&self) -> bool {
        true
    }

    async fn execute(&self, args: serde_json::Value) -> anyhow::Result<ToolResult> {
        if let Err(error) = self
            .security
            .enforce_tool_operation(ToolOperation::Act, Self::NAME)
        {
            return Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some(error),
            });
        }
        if let Err(error) = self.ratification_gate() {
            return Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some(error),
            });
        }
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("list");
        let packet_id = args.get("packet_id").and_then(|v| v.as_str());
        match action {
            "list" => self.handle_list(),
            "show" => self.handle_show(packet_id),
            "approve" => self.handle_decision(
                true,
                packet_id,
                args.get("positions").and_then(|v| v.as_str()),
                args.get("reason").and_then(|v| v.as_str()),
            ),
            "reject" => self.handle_decision(
                false,
                packet_id,
                args.get("positions").and_then(|v| v.as_str()),
                args.get("reason").and_then(|v| v.as_str()),
            ),
            _ => Ok(ToolResult {
                success: false,
                output: ToolOutput::default(),
                error: Some(format!(
                    "Unknown action: {action}. Valid actions: list, show, approve, reject"
                )),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_positions_forms() {
        assert_eq!(
            RatificationReviewTool::parse_positions(None).unwrap(),
            None
        );
        assert_eq!(
            RatificationReviewTool::parse_positions(Some("")).unwrap(),
            None
        );
        assert_eq!(
            RatificationReviewTool::parse_positions(Some("all")).unwrap(),
            None
        );
        assert_eq!(
            RatificationReviewTool::parse_positions(Some("1,3")).unwrap(),
            Some(vec![1, 3])
        );
        assert_eq!(
            RatificationReviewTool::parse_positions(Some("1-3")).unwrap(),
            Some(vec![1, 2, 3])
        );
        assert_eq!(
            RatificationReviewTool::parse_positions(Some("1,3-4,2")).unwrap(),
            Some(vec![1, 2, 3, 4])
        );
        assert!(RatificationReviewTool::parse_positions(Some("0")).is_err());
        assert!(RatificationReviewTool::parse_positions(Some("abc")).is_err());
        assert!(RatificationReviewTool::parse_positions(Some("3-1")).is_err());
    }

    fn test_config(tmp: &tempfile::TempDir) -> Arc<Config> {
        let mut config = Config::default();
        config.data_dir = tmp.path().to_path_buf();
        config.memory.ratification = zeroclaw_config::schema::MemoryRatificationConfig {
            enabled: true,
            principal: "operator-1".into(),
            ..zeroclaw_config::schema::MemoryRatificationConfig::default()
        };
        // DDL proposals/receipts (как в харнессе ratification.rs).
        let _mem = zeroclaw_memory::sqlite::SqliteMemory::new("test", tmp.path()).unwrap();
        Arc::new(config)
    }

    fn propose_and_deliver(config: &Config, payload: &str) -> String {
        let db = proposals::proposals_db_path(&config.data_dir);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let proposal = zeroclaw_api::memory_traits::RatificationProposal::new(
            "correction",
            payload,
            "highest",
            proposals::source_hash(&["tool", payload]),
        );
        let id = proposals::propose(&conn, &proposal).unwrap().proposal_id;
        let packet = proposals::assemble_packet(&conn, "pkt-tool", &[id], 20, false)
            .unwrap()
            .unwrap();
        proposals::mark_delivered(&conn, "pkt-tool").unwrap();
        packet.packet_id
    }

    #[tokio::test]
    async fn approve_applies_signed_verdict_for_all_positions() {
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config(&tmp);
        let packet_id = propose_and_deliver(&config, "operator correction: do X");
        let tool =
            RatificationReviewTool::new(config.clone(), Arc::new(SecurityPolicy::default()));

        let result = tool
            .handle_decision(true, Some(&packet_id), None, None)
            .unwrap();
        assert!(result.success, "approve failed: {:?}", result.error);
        let text = result.output.to_string();
        assert!(text.contains("pkt-tool"), "confirmation names the packet: {text}");

        let db = proposals::proposals_db_path(&config.data_dir);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM proposals WHERE packet_id = 'pkt-tool'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "accepted");
    }

    #[tokio::test]
    async fn reject_without_reason_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config(&tmp);
        let packet_id = propose_and_deliver(&config, "operator correction: do X");
        let tool =
            RatificationReviewTool::new(config.clone(), Arc::new(SecurityPolicy::default()));

        let result = tool
            .handle_decision(false, Some(&packet_id), None, None)
            .unwrap();
        assert!(!result.success, "reject without reason must be refused");
        let db = proposals::proposals_db_path(&config.data_dir);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM proposals WHERE packet_id = 'pkt-tool'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "pending", "refused verdict must not touch proposals");
    }

    #[tokio::test]
    async fn reject_with_reason_applies() {
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config(&tmp);
        let packet_id = propose_and_deliver(&config, "operator correction: do X");
        let tool =
            RatificationReviewTool::new(config.clone(), Arc::new(SecurityPolicy::default()));

        let result = tool
            .handle_decision(false, Some(&packet_id), None, Some("false positive detector"))
            .unwrap();
        assert!(result.success, "reject with reason failed: {:?}", result.error);
        let db = proposals::proposals_db_path(&config.data_dir);
        let conn = rusqlite::Connection::open(&db).unwrap();
        let status: String = conn
            .query_row("SELECT status FROM proposals WHERE packet_id = 'pkt-tool'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(status, "rejected");
    }

    #[tokio::test]
    async fn list_and_show_render_open_packets() {
        let tmp = tempfile::tempdir().unwrap();
        let config = test_config(&tmp);
        propose_and_deliver(&config, "operator correction: explain Y");
        let tool =
            RatificationReviewTool::new(config.clone(), Arc::new(SecurityPolicy::default()));

        let list = tool.handle_list().unwrap();
        assert!(list.success);
        let text = list.output.to_string();
        assert!(text.contains("pkt-tool"), "list names the open packet: {text}");

        let show = tool.handle_show(None).unwrap();
        assert!(show.success);
        let text = show.output.to_string();
        assert!(
            text.contains("operator correction: explain Y"),
            "show renders the packet text: {text}"
        );
    }
}

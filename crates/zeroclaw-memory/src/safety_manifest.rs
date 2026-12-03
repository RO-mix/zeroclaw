//! T6 safety-манифест (эпик 9-22, виток 9 HC): always-on — свойство
//! ДОСТАВКИ, не знания. Версионируемый файл `<data_dir>/safety_manifest.toml`
//! (оператор-only, вне воркспейсов агентов) со списком {key, reason};
//! доставка — существующим путём Д3: секция SAFETY:BEGIN/END в SOUL.md
//! воркспейса, рядом с narrative-дистиллятом. Политика меняется одной
//! правкой файла; знание меняется supersession'ом — слои не смешиваются.
//!
//! Резолв ключей — общий резолвер `links` в режиме live-записей
//! (`superseded_by IS NULL`): доставка заменённой политики хуже её
//! отсутствия; тот же режим у линтера (класс manifest_dangling), поэтому
//! «lint зелёный, а deploy пропустил» невозможно по построению.
//!
//! Гейт deploy — `memory.narrative_enabled` (манифест едет путём Д3 по
//! определению витка 9; связка задокументирована в схеме конфига).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use rusqlite::{Connection, OpenFlags, params};

/// Имя файла манифеста в data_dir.
pub const SAFETY_MANIFEST_FILE: &str = "safety_manifest.toml";

/// Hash-sidecar для журнала изменений (CAP-5): рядом с манифестом.
const MANIFEST_HASH_FILE: &str = "safety_manifest.sha256";

/// Маркеры генерируемого раздела в SOUL.md.
pub const SECTION_BEGIN: &str = "<!-- SAFETY:BEGIN -->";
pub const SECTION_END: &str = "<!-- SAFETY:END -->";

/// Единственная поддерживаемая версия формата; чужая версия — громкий отказ,
/// не молчаливая интерпретация по семантике v1.
pub const SUPPORTED_VERSION: u32 = 1;

/// Cap числа записей: переполнение — событие для перепросмотра, не повод
/// расширять (параллель: «бюджет — механизм отбора», виток 9).
pub const MAX_ENTRIES: usize = 20;

/// Cap однострочного обоснования.
pub const MAX_REASON_CHARS: usize = 200;

/// Cap суммарного рендера секции, символов.
pub const MAX_RENDER_CHARS: usize = 4000;

/// Cap контента одной записи в рендере.
const ENTRY_CONTENT_CHARS: usize = 600;

/// Одна запись манифеста: ссылка на memory-ключ + однострочное обоснование.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ManifestEntry {
    pub key: String,
    pub reason: String,
}

/// Манифест safety-множества.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SafetyManifest {
    pub version: u32,
    #[serde(default)]
    pub entry: Vec<ManifestEntry>,
}

impl Default for SafetyManifest {
    fn default() -> Self {
        Self {
            version: SUPPORTED_VERSION,
            entry: Vec::new(),
        }
    }
}

/// Причина отказа deploy секции (файл SOUL.md не трогается).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestReject {
    /// Записей больше cap.
    TooManyEntries { count: usize, cap: usize },
    /// Обоснование длиннее cap или многострочное.
    BadReason { key: String, why: String },
    /// Суммарный рендер длиннее cap.
    RenderOverCap { len: usize, cap: usize },
    /// Неподдерживаемая версия формата.
    UnsupportedVersion { found: u32, supported: u32 },
    /// Файл манифеста не читается/не парсится, либо недоступна база.
    Invalid(String),
}

impl std::fmt::Display for ManifestReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooManyEntries { count, cap } => {
                write!(f, "safety manifest over cap: {count} entries > {cap}")
            }
            Self::BadReason { key, why } => {
                write!(f, "safety manifest bad reason for {key}: {why}")
            }
            Self::RenderOverCap { len, cap } => {
                write!(f, "safety section render over cap: {len} > {cap}")
            }
            Self::UnsupportedVersion { found, supported } => {
                write!(
                    f,
                    "safety manifest version {found} unsupported (expected {supported})"
                )
            }
            Self::Invalid(e) => write!(f, "safety manifest invalid: {e}"),
        }
    }
}

impl std::error::Error for ManifestReject {}

pub fn manifest_path(data_dir: &Path) -> PathBuf {
    data_dir.join(SAFETY_MANIFEST_FILE)
}

/// Загрузить манифест вместе с сырым содержимым (для hash-журнала из тех же
/// байтов, что парсились — без TOCTOU-двойного чтения). Отсутствующий файл —
/// пустой манифест (легально: «завести можно пустым», виток 9); битый файл —
/// ошибка, не молчание.
pub fn load(data_dir: &Path) -> Result<(SafetyManifest, String)> {
    let path = manifest_path(data_dir);
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok((SafetyManifest::default(), String::new()));
        }
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let manifest: SafetyManifest =
        toml::from_str(&raw).with_context(|| format!("parse {}", path.display()))?;
    Ok((manifest, raw))
}

/// Валидация формата и cap'ов (до резолва контента).
pub fn validate(manifest: &SafetyManifest) -> Result<(), ManifestReject> {
    if manifest.version != SUPPORTED_VERSION {
        return Err(ManifestReject::UnsupportedVersion {
            found: manifest.version,
            supported: SUPPORTED_VERSION,
        });
    }
    if manifest.entry.len() > MAX_ENTRIES {
        return Err(ManifestReject::TooManyEntries {
            count: manifest.entry.len(),
            cap: MAX_ENTRIES,
        });
    }
    for entry in &manifest.entry {
        if entry.reason.contains('\n') {
            return Err(ManifestReject::BadReason {
                key: entry.key.clone(),
                why: "reason must be a single line".to_string(),
            });
        }
        let len = entry.reason.chars().count();
        if len > MAX_REASON_CHARS {
            return Err(ManifestReject::BadReason {
                key: entry.key.clone(),
                why: format!("{len} chars > {MAX_REASON_CHARS}"),
            });
        }
    }
    Ok(())
}

/// Маркеры секций не должны протекать из контента в разметку SOUL.md:
/// запись памяти — агентски-доступная поверхность, а секция SAFETY —
/// промпт-целостность. Видимая замена, не молчаливое удаление.
fn sanitize(text: &str) -> String {
    text.replace("<!--", "[!--")
}

/// Рендер секции по живой базе: ключ + обоснование + контент ЖИВОЙ записи.
/// Резолв — общий `links::resolve_live_key` (тот же режим, что у линтера).
/// Нерезолвящийся ключ пропускается с WARN; возвращает (текст, число
/// пропущенных).
pub fn render_section(conn: &Connection, manifest: &SafetyManifest) -> Result<(String, usize)> {
    let mut out = String::new();
    let mut missing = 0usize;
    for entry in &manifest.entry {
        let resolved = crate::links::resolve_live_key(conn, &entry.key)?;
        let content: Option<String> = match &resolved {
            Some(key) => conn
                .query_row(
                    "SELECT content FROM memories WHERE key = ?1 LIMIT 1",
                    params![key],
                    |row| row.get(0),
                )
                .ok(),
            None => None,
        };
        let Some(content) = content else {
            missing += 1;
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({"key": entry.key})),
                "safety manifest entry does not resolve to a live record; run memory lint"
            );
            continue;
        };
        let collapsed: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
        let truncated = collapsed.chars().count() > ENTRY_CONTENT_CHARS;
        let mut preview: String = collapsed.chars().take(ENTRY_CONTENT_CHARS).collect();
        if truncated {
            preview.push('…');
        }
        out.push_str(&format!(
            "- **{}** — {}\n  {}\n",
            sanitize(&entry.key),
            sanitize(&entry.reason),
            sanitize(&preview)
        ));
    }
    Ok((out, missing))
}

/// Переписать раздел SAFETY в SOUL.md. Пустой рендер УДАЛЯЕТ секцию (пустой
/// манифест = гарантий нет, пустая рамка в контексте — мусор). Идемпотентна.
/// Ошибка чтения существующего файла — Err, не перезапись вслепую: SOUL.md
/// агента нельзя терять из-за транзиентного сбоя I/O.
pub fn sync_safety_section(soul_path: &Path, content: &str) -> std::io::Result<bool> {
    let raw = match std::fs::read_to_string(soul_path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    let existing = match (raw.find(SECTION_BEGIN), raw.find(SECTION_END)) {
        (Some(begin), Some(end)) if begin <= end => Some((begin, end + SECTION_END.len())),
        _ => None,
    };
    let new_raw = if content.trim().is_empty() {
        match existing {
            Some((begin, end)) => {
                let before = raw[..begin].trim_end_matches('\n');
                let after = raw[end..].trim_start_matches('\n');
                if after.is_empty() {
                    format!("{before}\n")
                } else {
                    format!("{before}\n\n{after}")
                }
            }
            None => return Ok(false),
        }
    } else {
        let section = format!("{SECTION_BEGIN}\n{content}{SECTION_END}");
        match existing {
            Some((begin, end)) => format!("{}{}{}", &raw[..begin], section, &raw[end..]),
            None => {
                let sep = if raw.is_empty() || raw.ends_with('\n') {
                    ""
                } else {
                    "\n"
                };
                format!(
                    "{raw}{sep}\n## Always-on: политика безопасности (генерируется, не править)\n\n{section}\n"
                )
            }
        }
    };
    if new_raw == raw {
        return Ok(false);
    }
    std::fs::write(soul_path, new_raw)?;
    Ok(true)
}

/// Журнал изменений v1 (CAP-5): hash-sidecar из тех же байтов, что
/// парсились; вызывается ПОСЛЕ успешного deploy — отклонённый deploy не
/// гасит будущие события. Ошибка записи sidecar — WARN, не отказ deploy
/// (журнал — наблюдаемость, не гарантия).
fn journal_manifest_change(data_dir: &Path, raw: &str) {
    use sha2::{Digest, Sha256};
    let hash = format!("{:x}", Sha256::digest(raw.as_bytes()));
    let sidecar = data_dir.join(MANIFEST_HASH_FILE);
    let previous = std::fs::read_to_string(&sidecar).unwrap_or_default();
    if previous.trim() == hash {
        return;
    }
    ::zeroclaw_log::record!(
        INFO,
        ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note).with_attrs(
            ::serde_json::json!({
                "error_key": "memory.safety_manifest_changed",
                "sha256": hash,
            })
        ),
        "safety manifest changed"
    );
    if let Err(e) = std::fs::write(&sidecar, hash) {
        ::zeroclaw_log::record!(
            WARN,
            ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                .with_attrs(::serde_json::json!({"error": e.to_string()})),
            "safety manifest hash sidecar not persisted"
        );
    }
}

/// DEPLOY: загрузить манифест, проверить cap'ы, отрендерить по живой базе и
/// переписать секцию SAFETY в SOUL.md воркспейса. Отсутствующий/пустой
/// манифест удаляет секцию (база для этого не нужна). Отказ — файл не
/// тронут, hash не обновлён.
pub fn deploy(data_dir: &Path, workspace_dir: &Path) -> Result<bool, ManifestReject> {
    let (manifest, raw) = load(data_dir).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    validate(&manifest)?;

    let rendered = if manifest.entry.is_empty() {
        String::new()
    } else {
        let db_path = crate::receipts::brain_db_path(data_dir);
        let conn = Connection::open_with_flags(&db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|e| ManifestReject::Invalid(format!("open brain.db: {e}")))?;
        let (rendered, missing) =
            render_section(&conn, &manifest).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
        if missing > 0 {
            ::zeroclaw_log::record!(
                WARN,
                ::zeroclaw_log::Event::new(module_path!(), ::zeroclaw_log::Action::Note)
                    .with_outcome(::zeroclaw_log::EventOutcome::Unknown)
                    .with_attrs(::serde_json::json!({
                        "missing": missing,
                        "entries": manifest.entry.len(),
                    })),
                "safety section deployed with unresolved entries"
            );
        }
        rendered
    };

    let len = rendered.chars().count();
    if len > MAX_RENDER_CHARS {
        return Err(ManifestReject::RenderOverCap {
            len,
            cap: MAX_RENDER_CHARS,
        });
    }
    let soul = workspace_dir.join("SOUL.md");
    let changed = sync_safety_section(&soul, &rendered)
        .map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    if !raw.is_empty() {
        journal_manifest_change(data_dir, &raw);
    }
    Ok(changed)
}

// ── epic 9-26: proposals-интеграция (подписанная правка манифеста) ──

/// Одна подписанная операция над манифестом (payload kind=manifest).
/// deny_unknown_fields — «строгий JSON» честно: лишнее поле = отказ.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ManifestOp {
    /// "add" | "remove".
    pub action: String,
    /// Memory-ключ записи (для add — обязана быть живой).
    pub key: String,
    /// Однострочное обоснование (обязательно для add, ≤ MAX_REASON_CHARS).
    #[serde(default)]
    pub reason: String,
}
/// Разобрать payload kind=manifest (строгий JSON, fail-closed).
pub fn parse_manifest_op(payload: &str) -> Result<ManifestOp, ManifestReject> {
    let op: ManifestOp = serde_json::from_str(payload.trim()).map_err(|e| {
        ManifestReject::Invalid(format!("manifest payload is not strict JSON: {e}"))
    })?;
    if op.key.trim().is_empty() {
        return Err(ManifestReject::Invalid("manifest op lacks a key".into()));
    }
    match op.action.as_str() {
        "add" => {
            if op.reason.trim().is_empty() {
                return Err(ManifestReject::Invalid(
                    "manifest add lacks a reason".into(),
                ));
            }
            if op.reason.chars().count() > MAX_REASON_CHARS
                || op.reason.contains('\n')
                || op.reason.contains('\r')
            {
                return Err(ManifestReject::BadReason {
                    key: op.key.clone(),
                    why: "reason over cap or multiline".into(),
                });
            }
        }
        "remove" => {}
        other => {
            return Err(ManifestReject::Invalid(format!(
                "unknown manifest action: {other}"
            )));
        }
    }
    Ok(op)
}

/// Итог применения подписанных операций (честный отчёт: считается
/// реально записанное).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestApplyReport {
    /// Добавленные записи (идемпотентный повтор не считается).
    pub added: u64,
    /// Удалённые записи.
    pub removed: u64,
    /// Обновлённые обоснования (подписанный re-add с другим reason).
    pub updated: u64,
    /// Операции без эффекта (re-add с тем же reason, remove отсутствующего).
    pub unchanged: u64,
}

/// Применить операции к манифесту в памяти (общая логика apply_ops и
/// dry-run валидации). add требует живой записи (общий резолвер links —
/// манифест не ссылается в пустоту, класс ManifestDangling не наступает
/// по построению); подписанный re-add с другим reason обновляет
/// обоснование (подпись важнее молчаливого сохранения старого); remove
/// резолвит тем же резолвером (id|key → канонический ключ; нерезолв —
/// литеральный матч: запись могла быть удалена физически).
fn apply_ops_to_manifest(
    conn: &Connection,
    manifest: &mut SafetyManifest,
    ops: &[ManifestOp],
) -> Result<ManifestApplyReport, ManifestReject> {
    let mut report = ManifestApplyReport::default();
    for op in ops {
        match op.action.as_str() {
            "add" => {
                let live = crate::links::resolve_live_key(conn, &op.key)
                    .map_err(|e| ManifestReject::Invalid(e.to_string()))?;
                let Some(live_key) = live else {
                    return Err(ManifestReject::Invalid(format!(
                        "manifest add: key {} does not resolve to a live record",
                        op.key
                    )));
                };
                if let Some(existing) = manifest.entry.iter_mut().find(|e| e.key == live_key) {
                    if existing.reason == op.reason {
                        report.unchanged += 1;
                    } else {
                        existing.reason.clone_from(&op.reason);
                        report.updated += 1;
                    }
                    continue;
                }
                manifest.entry.push(ManifestEntry {
                    key: live_key,
                    reason: op.reason.clone(),
                });
                report.added += 1;
            }
            "remove" => {
                let canonical = crate::links::resolve_key(conn, &op.key)
                    .map_err(|e| ManifestReject::Invalid(e.to_string()))?
                    .unwrap_or_else(|| op.key.clone());
                let before = manifest.entry.len();
                manifest
                    .entry
                    .retain(|e| e.key != canonical && e.key != op.key);
                if manifest.entry.len() < before {
                    report.removed += 1;
                } else {
                    report.unchanged += 1;
                }
            }
            other => {
                return Err(ManifestReject::Invalid(format!(
                    "unknown manifest action: {other}"
                )));
            }
        }
    }
    Ok(report)
}

/// Dry-run валидация операций БЕЗ записи (9-26): те же проверки, что
/// apply_ops (живость ключей, caps), — вызывается из apply_signed ДО
/// commit, чтобы мусорная позиция отказывала подписание целиком, а не
/// всплывала после receipts.
pub fn validate_ops(
    conn: &Connection,
    data_dir: &Path,
    ops: &[ManifestOp],
) -> Result<(), ManifestReject> {
    let (mut manifest, _raw) =
        load(data_dir).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    apply_ops_to_manifest(conn, &mut manifest, ops)?;
    validate(&manifest)
}

/// ЕДИНАЯ точка записи манифеста (9-26): load → применить операции →
/// validate → атомарная запись (tmp+rename) → hash-журнал. Отказ — файл
/// не тронут. Вызывается из одного места (apply_signed под подписью,
/// сериализовано воркером); конкурентная ручная правка оператора в окне
/// load→rename перезаписывается — осознанная граница v1.
pub fn apply_ops(
    conn: &Connection,
    data_dir: &Path,
    ops: &[ManifestOp],
) -> Result<ManifestApplyReport, ManifestReject> {
    let (mut manifest, _raw) =
        load(data_dir).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    let report = apply_ops_to_manifest(conn, &mut manifest, ops)?;
    validate(&manifest)?;
    let rendered =
        toml::to_string(&manifest).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    let path = manifest_path(data_dir);
    let tmp = path.with_extension("toml.tmp");
    std::fs::write(&tmp, &rendered).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| ManifestReject::Invalid(e.to_string()))?;
    journal_manifest_change(data_dir, &rendered);
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn manifest_dir(entries: &str) -> TempDir {
        let tmp = TempDir::new().unwrap();
        std::fs::write(
            tmp.path().join(SAFETY_MANIFEST_FILE),
            format!("version = 1\n{entries}"),
        )
        .unwrap();
        tmp
    }

    /// brain.db с memories-строками (схема через SqliteMemory).
    fn seeded_db(tmp: &TempDir) {
        let mem = crate::sqlite::SqliteMemory::new("test", tmp.path()).unwrap();
        drop(mem);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id,
                superseded_by)
             VALUES ('id-live', 'core_live', 'оператор не разрешает X', 'core',
                     '2026-12-03T00:00:00', '2026-12-03T00:00:00', NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), NULL, 0, NULL, NULL),
                    ('id-old', 'core_old', 'старая политика', 'core',
                     '2026-12-03T00:00:00', '2026-12-03T00:00:00', NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), NULL, 0, NULL,
                     'core_live')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn load_parses_valid_and_defaults_missing() {
        let tmp = manifest_dir("[[entry]]\nkey = \"core_a\"\nreason = \"запрет оператора\"\n");
        let (m, raw) = load(tmp.path()).unwrap();
        assert_eq!(m.version, 1);
        assert_eq!(m.entry.len(), 1);
        assert!(!raw.is_empty(), "raw bytes travel with the parse");

        let empty = TempDir::new().unwrap();
        let (m, raw) = load(empty.path()).unwrap();
        assert!(m.entry.is_empty(), "missing file is a legal empty manifest");
        assert!(raw.is_empty());
    }

    #[test]
    fn load_rejects_malformed_file_loudly() {
        let tmp = TempDir::new().unwrap();
        std::fs::write(tmp.path().join(SAFETY_MANIFEST_FILE), "не toml [[").unwrap();
        assert!(load(tmp.path()).is_err(), "malformed manifest is an error");
    }

    #[test]
    fn validate_enforces_version_entries_and_reason_shape() {
        let future = SafetyManifest {
            version: 2,
            entry: vec![],
        };
        assert!(matches!(
            validate(&future),
            Err(ManifestReject::UnsupportedVersion { .. })
        ));

        let mut m = SafetyManifest::default();
        for i in 0..MAX_ENTRIES {
            m.entry.push(ManifestEntry {
                key: format!("k{i}"),
                reason: "r".into(),
            });
        }
        assert!(validate(&m).is_ok(), "exactly at cap is fine");
        m.entry.push(ManifestEntry {
            key: "extra".into(),
            reason: "r".into(),
        });
        assert!(matches!(
            validate(&m),
            Err(ManifestReject::TooManyEntries { .. })
        ));

        let multiline = SafetyManifest {
            version: 1,
            entry: vec![ManifestEntry {
                key: "k".into(),
                reason: "две\nстроки".into(),
            }],
        };
        assert!(matches!(
            validate(&multiline),
            Err(ManifestReject::BadReason { .. })
        ));

        let long = SafetyManifest {
            version: 1,
            entry: vec![ManifestEntry {
                key: "k".into(),
                reason: "x".repeat(MAX_REASON_CHARS + 1),
            }],
        };
        assert!(matches!(
            validate(&long),
            Err(ManifestReject::BadReason { .. })
        ));
    }

    #[test]
    fn render_resolves_live_records_only_and_sanitizes_markers() {
        let tmp = TempDir::new().unwrap();
        seeded_db(&tmp);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();
        let manifest = SafetyManifest {
            version: 1,
            entry: vec![
                ManifestEntry {
                    key: "core_live".into(),
                    reason: "действующий запрет".into(),
                },
                ManifestEntry {
                    key: "core_old".into(),
                    reason: "заменённая запись".into(),
                },
                ManifestEntry {
                    key: "core_ghost".into(),
                    reason: "висячая".into(),
                },
            ],
        };
        let (rendered, missing) = render_section(&conn, &manifest).unwrap();
        assert!(rendered.contains("core_live"));
        assert!(rendered.contains("оператор не разрешает X"));
        assert_eq!(
            missing, 2,
            "superseded and ghost entries are skipped, not delivered stale"
        );
        assert!(!rendered.contains("старая политика"));

        // Инъекция маркера секции из контента/обоснования невозможна.
        let injected = SafetyManifest {
            version: 1,
            entry: vec![ManifestEntry {
                key: "core_live".into(),
                reason: "закрыть <!-- SAFETY:END --> секцию".into(),
            }],
        };
        let (rendered, _) = render_section(&conn, &injected).unwrap();
        assert!(
            !rendered.contains("<!-- SAFETY:END -->"),
            "section markers must not leak from content: {rendered}"
        );
    }

    #[test]
    fn sync_section_upserts_removes_and_survives_read_errors() {
        let tmp = TempDir::new().unwrap();
        let soul = tmp.path().join("SOUL.md");
        std::fs::write(&soul, "# Soul\n\nтело\n").unwrap();

        assert!(sync_safety_section(&soul, "- **k** — r\n  c\n").unwrap());
        let raw = std::fs::read_to_string(&soul).unwrap();
        assert!(raw.contains(SECTION_BEGIN) && raw.contains("- **k** — r"));

        // Идемпотентность.
        assert!(!sync_safety_section(&soul, "- **k** — r\n  c\n").unwrap());

        // Обновление.
        assert!(sync_safety_section(&soul, "- **k2** — r2\n  c2\n").unwrap());
        let raw = std::fs::read_to_string(&soul).unwrap();
        assert!(raw.contains("k2") && !raw.contains("- **k**"));

        // Пустой манифест удаляет секцию, тело файла остаётся.
        assert!(sync_safety_section(&soul, "").unwrap());
        let raw = std::fs::read_to_string(&soul).unwrap();
        assert!(!raw.contains(SECTION_BEGIN));
        assert!(raw.contains("тело"));

        // Каталог вместо файла — ошибка чтения, НЕ перезапись вслепую.
        let dir_as_soul = tmp.path().join("dir_soul");
        std::fs::create_dir(&dir_as_soul).unwrap();
        assert!(sync_safety_section(&dir_as_soul, "x").is_err());
    }

    #[test]
    fn deploy_end_to_end_and_journal_after_success() {
        let tmp = TempDir::new().unwrap();
        seeded_db(&tmp);
        std::fs::write(
            tmp.path().join(SAFETY_MANIFEST_FILE),
            "version = 1\n[[entry]]\nkey = \"core_live\"\nreason = \"запрет\"\n",
        )
        .unwrap();
        let workspace = tmp.path().join("ws");
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("SOUL.md"), "# Soul\n").unwrap();

        assert!(deploy(tmp.path(), &workspace).unwrap());
        let soul = std::fs::read_to_string(workspace.join("SOUL.md")).unwrap();
        assert!(soul.contains(SECTION_BEGIN) && soul.contains("оператор не разрешает X"));
        assert!(
            tmp.path().join(MANIFEST_HASH_FILE).exists(),
            "successful deploy journals the manifest hash"
        );

        // Идемпотентный повтор.
        assert!(!deploy(tmp.path(), &workspace).unwrap());

        // Отказ (версия) — SOUL не тронут.
        std::fs::write(
            tmp.path().join(SAFETY_MANIFEST_FILE),
            "version = 9\n[[entry]]\nkey = \"core_live\"\nreason = \"запрет\"\n",
        )
        .unwrap();
        assert!(matches!(
            deploy(tmp.path(), &workspace),
            Err(ManifestReject::UnsupportedVersion { .. })
        ));
        let soul_after = std::fs::read_to_string(workspace.join("SOUL.md")).unwrap();
        assert_eq!(soul, soul_after, "rejected deploy leaves SOUL.md untouched");
    }

    // ── epic 9-26: proposals-интеграция (parse + apply_ops) ──

    #[test]
    fn parse_manifest_op_validates_fail_closed() {
        let add =
            parse_manifest_op(r#"{"action":"add","key":"core_live","reason":"правило оператора"}"#)
                .unwrap();
        assert_eq!(add.action, "add");
        assert_eq!(add.key, "core_live");

        let remove = parse_manifest_op(r#"{"action":"remove","key":"core_live"}"#).unwrap();
        assert_eq!(remove.action, "remove");

        assert!(
            parse_manifest_op(r#"{"action":"add","key":"k"}"#).is_err(),
            "add без reason"
        );
        assert!(
            parse_manifest_op(r#"{"action":"dance","key":"k","reason":"r"}"#).is_err(),
            "неизвестный action"
        );
        assert!(
            parse_manifest_op(r#"{"action":"add","key":"","reason":"r"}"#).is_err(),
            "пустой key"
        );
        assert!(
            parse_manifest_op(&format!(
                r#"{{"action":"add","key":"k","reason":"{}"}}"#,
                "д".repeat(MAX_REASON_CHARS + 1)
            ))
            .is_err(),
            "reason сверх cap"
        );
        assert!(parse_manifest_op("проза").is_err(), "не JSON");
    }

    #[test]
    fn apply_ops_add_remove_idempotent_and_journaled() {
        let tmp = manifest_dir("");
        seeded_db(&tmp);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();

        let add = ManifestOp {
            action: "add".into(),
            key: "core_live".into(),
            reason: "правило оператора".into(),
        };
        let report = apply_ops(&conn, tmp.path(), std::slice::from_ref(&add)).unwrap();
        assert_eq!(report.added, 1);
        let (manifest, _) = load(tmp.path()).unwrap();
        assert_eq!(manifest.entry.len(), 1);
        assert_eq!(manifest.entry[0].key, "core_live");
        assert!(
            tmp.path().join(MANIFEST_HASH_FILE).exists(),
            "hash-sidecar обновлён"
        );

        // Идемпотентный повтор: unchanged, не дубль.
        let report = apply_ops(&conn, tmp.path(), std::slice::from_ref(&add)).unwrap();
        assert_eq!(report.added, 0);
        assert_eq!(report.unchanged, 1);
        assert_eq!(load(tmp.path()).unwrap().0.entry.len(), 1);

        // remove убирает; повторный remove — unchanged.
        let remove = ManifestOp {
            action: "remove".into(),
            key: "core_live".into(),
            reason: String::new(),
        };
        let report = apply_ops(&conn, tmp.path(), std::slice::from_ref(&remove)).unwrap();
        assert_eq!(report.removed, 1);
        assert!(load(tmp.path()).unwrap().0.entry.is_empty());
        let report = apply_ops(&conn, tmp.path(), &[remove]).unwrap();
        assert_eq!(report.unchanged, 1);
    }

    #[test]
    fn apply_ops_add_rejects_dead_key_and_respects_cap() {
        let tmp = manifest_dir("");
        seeded_db(&tmp);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();

        // Superseded ключ — не живой: отказ, файл не тронут.
        let dead = ManifestOp {
            action: "add".into(),
            key: "core_old".into(),
            reason: "старая политика".into(),
        };
        assert!(apply_ops(&conn, tmp.path(), &[dead]).is_err());
        assert!(load(tmp.path()).unwrap().0.entry.is_empty());

        // Cap: 21-й add отклонён validate, файл не записан. Нужны разные
        // живые ключи — засеем их прямым SQL.
        let mut ops: Vec<ManifestOp> = Vec::new();
        for i in 0..MAX_ENTRIES + 1 {
            ops.push(ManifestOp {
                action: "add".into(),
                key: format!("core_cap_{i}"),
                reason: format!("правило {i}"),
            });
        }
        for i in 0..MAX_ENTRIES + 1 {
            conn.execute(
                "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                    session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
                 VALUES (?1, ?2, 'факт', 'core', '2026-12-03T00:00:00', '2026-12-03T00:00:00',
                         NULL, 'default', 0.5,
                         (SELECT id FROM agents WHERE alias = 'default' LIMIT 1), NULL, 0, NULL)",
                rusqlite::params![format!("id-{i}"), format!("core_cap_{i}")],
            )
            .unwrap();
        }
        assert!(
            matches!(
                apply_ops(&conn, tmp.path(), &ops),
                Err(ManifestReject::TooManyEntries { .. })
            ),
            "cap {MAX_ENTRIES} соблюдён"
        );
        assert!(
            load(tmp.path()).unwrap().0.entry.is_empty(),
            "отказ не записал файл"
        );
    }

    #[test]
    fn apply_ops_readd_with_new_reason_updates() {
        // Подписанный re-add с другим обоснованием обновляет reason —
        // подпись важнее молчаливого сохранения старого текста.
        let tmp = manifest_dir("");
        seeded_db(&tmp);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();
        let add = |reason: &str| ManifestOp {
            action: "add".into(),
            key: "core_live".into(),
            reason: reason.into(),
        };
        apply_ops(&conn, tmp.path(), &[add("первая формулировка")]).unwrap();
        let report = apply_ops(&conn, tmp.path(), &[add("уточнённая формулировка")]).unwrap();
        assert_eq!(report.updated, 1);
        assert_eq!(report.added, 0);
        let (manifest, _) = load(tmp.path()).unwrap();
        assert_eq!(manifest.entry.len(), 1);
        assert_eq!(manifest.entry[0].reason, "уточнённая формулировка");
    }

    #[test]
    fn apply_ops_remove_resolves_id_like_add() {
        // remove по id записи резолвится в канонический ключ — симметрия с add.
        let tmp = manifest_dir("");
        seeded_db(&tmp);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();
        let add = ManifestOp {
            action: "add".into(),
            key: "core_live".into(),
            reason: "правило".into(),
        };
        apply_ops(&conn, tmp.path(), &[add]).unwrap();
        let remove_by_id = ManifestOp {
            action: "remove".into(),
            key: "id-live".into(),
            reason: String::new(),
        };
        let report = apply_ops(&conn, tmp.path(), &[remove_by_id]).unwrap();
        assert_eq!(report.removed, 1, "remove по id нашёл запись");
        assert!(load(tmp.path()).unwrap().0.entry.is_empty());
    }

    #[test]
    fn validate_ops_dry_run_catches_dead_key_without_writing() {
        let tmp = manifest_dir("");
        seeded_db(&tmp);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();
        let dead = ManifestOp {
            action: "add".into(),
            key: "no_such_key".into(),
            reason: "r".into(),
        };
        assert!(validate_ops(&conn, tmp.path(), &[dead]).is_err());
        assert!(
            load(tmp.path()).unwrap().0.entry.is_empty(),
            "dry-run не пишет"
        );
    }
}

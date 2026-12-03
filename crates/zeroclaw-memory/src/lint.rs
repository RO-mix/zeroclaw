//! Мини-линтер ссылочной целостности памяти (эпик 9-21, этап 5-ядро каркаса):
//! висячая ссылка — тихая неверность, хуже пустоты (виток 9 HC). Read-only
//! проверка brain.db: рёбра memory_refs и superseded_by, указывающие на
//! несуществующие записи. Резолв каждой ссылки — общим резолвером `links`
//! (не JOIN: правила разрешения живут в одном месте). Линтер только видит,
//! не лечит.

use std::path::Path;

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, params};

use crate::links;

/// Сколько находок каждого класса попадает в список отчёта (счётчики всегда
/// полные — отчёт не врёт масштабом, но не тонет в мусоре).
pub const FINDINGS_LIST_CAP: usize = 50;

/// Класс находки. Структура отчёта — по классам, чтобы T6-манифест (9-22)
/// добавился новым классом без переписывания; висячая ссылка в
/// safety-манифесте будет находкой высшего приоритета (виток 9 HC).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LintClass {
    /// memory_refs.source_key не резолвится.
    DanglingRefSource,
    /// memory_refs.target_key не резолвится.
    DanglingRefTarget,
    /// superseded_by (не sentinel) не резолвится.
    DanglingSupersededBy,
}

impl LintClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DanglingRefSource => "dangling_ref_source",
            Self::DanglingRefTarget => "dangling_ref_target",
            Self::DanglingSupersededBy => "dangling_superseded_by",
        }
    }
}

/// Одна находка: класс + ссылка-нарушитель с контекстом.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LintFinding {
    pub class: LintClass,
    /// Откуда ссылка (ключ записи / source_key ребра).
    pub holder: String,
    /// Сама висячая ссылка.
    pub dangling: String,
}

/// Отчёт линтера: полные счётчики + bounded-список находок.
#[derive(Debug, Clone, Default)]
pub struct LintReport {
    /// База существует и была реально проверена. `false` = проверять было
    /// нечего (нет brain.db) — это НЕ «чисто», поверхность обязана различать.
    pub db_present: bool,
    /// Рёбер memory_refs проверено (0 для базы без таблицы — не ошибка).
    pub refs_checked: u64,
    /// Непустых superseded_by (кроме sentinel) проверено.
    pub superseded_checked: u64,
    /// Находок всего (полный счёт, не ограничен списком).
    pub findings_total: u64,
    /// Полные счётчики по классам (в порядке первого появления).
    pub counts: Vec<(LintClass, u64)>,
    /// Первые [`FINDINGS_LIST_CAP`] находок каждого класса.
    pub findings: Vec<LintFinding>,
    /// Список усечён (findings_total больше, чем показано).
    pub truncated: bool,
}

impl LintReport {
    fn push(&mut self, finding: LintFinding) {
        self.findings_total += 1;
        match self.counts.iter_mut().find(|(c, _)| *c == finding.class) {
            Some((_, n)) => *n += 1,
            None => self.counts.push((finding.class, 1)),
        }
        let per_class = self
            .findings
            .iter()
            .filter(|f| f.class == finding.class)
            .count();
        if per_class < FINDINGS_LIST_CAP {
            self.findings.push(finding);
        } else {
            self.truncated = true;
        }
    }
}

fn open_readonly(db_path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_millis(2_000))?;
    Ok(conn)
}

fn table_exists(conn: &Connection, name: &str) -> Result<bool> {
    let n: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![name],
        |row| row.get(0),
    )?;
    Ok(n > 0)
}

/// Прогон линтера. Отсутствующая база — `db_present: false`, не ошибка
/// (паттерн explain 9-20: операторская read-only поверхность не создаёт
/// файлов); поверхность обязана отличать «нечего проверять» от «чисто».
pub fn lint_at(db_path: &Path) -> Result<LintReport> {
    let mut report = LintReport::default();
    if !db_path.exists() {
        return Ok(report);
    }
    report.db_present = true;
    let conn = open_readonly(db_path)?;

    // receipts-only базы (без таблицы memories) — легальная форма: ссылок
    // нет, находок нет, но база была реально открыта и проверена.
    if !table_exists(&conn, "memories")? {
        return Ok(report);
    }

    // Рёбра memory_refs: обе стороны через общий резолвер. Таблицы может не
    // быть на базах старой эпохи — пустой класс, не ошибка.
    if table_exists(&conn, "memory_refs")? {
        let mut stmt =
            conn.prepare("SELECT source_key, target_key FROM memory_refs ORDER BY id")?;
        let edges = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        for (source, target) in edges {
            report.refs_checked += 1;
            let holder = format!("ref {source} -> {target}");
            if !links::link_target_exists(&conn, &source)? {
                report.push(LintFinding {
                    class: LintClass::DanglingRefSource,
                    holder: holder.clone(),
                    dangling: source,
                });
            }
            if !links::link_target_exists(&conn, &target)? {
                report.push(LintFinding {
                    class: LintClass::DanglingRefTarget,
                    holder,
                    dangling: target,
                });
            }
        }
    }

    // superseded_by: sentinel — не ссылка, всё остальное резолвится общим
    // резолвером (полиморфизм key | row id — его правило, не наш SQL).
    let mut stmt = conn.prepare(
        "SELECT key, superseded_by FROM memories \
         WHERE superseded_by IS NOT NULL ORDER BY key",
    )?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    for (key, superseded_by) in rows {
        if links::is_archive_sentinel(&superseded_by) {
            continue;
        }
        report.superseded_checked += 1;
        if !links::link_target_exists(&conn, &superseded_by)? {
            report.push(LintFinding {
                class: LintClass::DanglingSupersededBy,
                holder: key,
                dangling: superseded_by,
            });
        }
    }

    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::SqliteMemory;
    use tempfile::TempDir;

    fn lint_db() -> (TempDir, std::path::PathBuf, Connection) {
        let tmp = TempDir::new().unwrap();
        let mem = SqliteMemory::new("test", tmp.path()).unwrap();
        drop(mem);
        let db = crate::receipts::brain_db_path(tmp.path());
        let conn = Connection::open(&db).unwrap();
        (tmp, db, conn)
    }

    fn insert_row(conn: &Connection, id: &str, key: &str, superseded_by: Option<&str>) {
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id,
                superseded_by)
             VALUES (?1, ?2, 'fact', 'core', '2026-12-03T00:00:00',
                     '2026-12-03T00:00:00', NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     NULL, 0, NULL, ?3)",
            params![id, key, superseded_by],
        )
        .unwrap();
    }

    #[test]
    fn clean_db_reports_no_findings() {
        let (_tmp, db, conn) = lint_db();
        insert_row(&conn, "id-a", "core_a", Some("core_b"));
        insert_row(&conn, "id-b", "core_b", None);
        conn.execute(
            "INSERT INTO memory_refs (source_key, target_key, created_at)
             VALUES ('core_a', 'core_b', '2026-12-03T00:00:00')",
            [],
        )
        .unwrap();

        let report = lint_at(&db).unwrap();
        assert_eq!(report.refs_checked, 1);
        assert_eq!(report.superseded_checked, 1);
        assert_eq!(report.findings_total, 0);
        assert!(report.findings.is_empty());
    }

    #[test]
    fn dangling_refs_caught_on_both_sides() {
        let (_tmp, db, conn) = lint_db();
        insert_row(&conn, "id-a", "core_a", None);
        conn.execute(
            "INSERT INTO memory_refs (source_key, target_key, created_at)
             VALUES ('core_ghost', 'core_a', '2026-12-03T00:00:00'),
                    ('core_a', 'core_phantom', '2026-12-03T00:00:00')",
            [],
        )
        .unwrap();

        let report = lint_at(&db).unwrap();
        assert_eq!(report.refs_checked, 2);
        assert_eq!(report.findings_total, 2);
        assert!(
            report
                .findings
                .iter()
                .any(|f| { f.class == LintClass::DanglingRefSource && f.dangling == "core_ghost" })
        );
        assert!(
            report.findings.iter().any(|f| {
                f.class == LintClass::DanglingRefTarget && f.dangling == "core_phantom"
            })
        );
    }

    #[test]
    fn dangling_superseded_by_caught_and_sentinel_skipped() {
        let (_tmp, db, conn) = lint_db();
        insert_row(&conn, "id-a", "core_a", Some("core_ghost"));
        insert_row(&conn, "id-b", "core_b", Some(crate::ARCHIVED_SENTINEL));
        insert_row(&conn, "id-c", "core_c", Some("id-a"));

        let report = lint_at(&db).unwrap();
        assert_eq!(
            report.superseded_checked, 2,
            "sentinel is not a link and is not counted"
        );
        assert_eq!(report.findings_total, 1);
        assert_eq!(report.findings[0].class, LintClass::DanglingSupersededBy);
        assert_eq!(report.findings[0].holder, "core_a");
        assert_eq!(report.findings[0].dangling, "core_ghost");
    }

    #[test]
    fn row_id_links_resolve_and_are_not_findings() {
        // Полиморфизм: superseded_by в форме row id — не находка (правило
        // общего резолвера, а не линтера).
        let (_tmp, db, conn) = lint_db();
        insert_row(&conn, "id-old", "core_old", None);
        insert_row(&conn, "id-new", "core_new", Some("id-old"));
        conn.execute(
            "INSERT INTO memory_refs (source_key, target_key, created_at)
             VALUES ('core_new', 'id-old', '2026-12-03T00:00:00')",
            [],
        )
        .unwrap();

        let report = lint_at(&db).unwrap();
        assert_eq!(
            report.findings_total, 0,
            "id-form links resolve: {report:?}"
        );
    }

    #[test]
    fn missing_db_and_missing_refs_table_are_empty_not_errors() {
        let tmp = TempDir::new().unwrap();
        let db = crate::receipts::brain_db_path(tmp.path());
        let report = lint_at(&db).unwrap();
        assert_eq!(report.findings_total, 0);
        assert!(!report.db_present, "missing db is reported, not 'clean'");
        assert!(!db.exists(), "read-only lint must not create brain.db");

        // База с memories, но без memory_refs (эпоха до 9-2/9-19).
        let (_tmp2, db2, conn2) = lint_db();
        conn2.execute("DROP TABLE memory_refs", []).unwrap();
        insert_row(&conn2, "id-a", "core_a", None);
        let report = lint_at(&db2).unwrap();
        assert!(report.db_present);
        assert_eq!(report.refs_checked, 0);
        assert_eq!(report.findings_total, 0);
    }

    #[test]
    fn receipts_only_db_without_memories_table_is_clean_not_error() {
        let tmp = TempDir::new().unwrap();
        let db = crate::receipts::brain_db_path(tmp.path());
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = Connection::open(&db).unwrap();
        conn.execute("CREATE TABLE memory_meta (k TEXT PRIMARY KEY, v TEXT)", [])
            .unwrap();
        drop(conn);
        let report = lint_at(&db).unwrap();
        assert!(report.db_present);
        assert_eq!(report.findings_total, 0);
    }

    #[test]
    fn findings_list_is_capped_but_counters_are_full() {
        let (_tmp, db, conn) = lint_db();
        insert_row(&conn, "id-a", "core_a", None);
        for i in 0..(FINDINGS_LIST_CAP + 10) {
            conn.execute(
                "INSERT INTO memory_refs (source_key, target_key, created_at)
                 VALUES (?1, 'core_a', '2026-12-03T00:00:00')",
                params![format!("ghost_{i}")],
            )
            .unwrap();
        }
        let report = lint_at(&db).unwrap();
        assert_eq!(report.findings_total, (FINDINGS_LIST_CAP + 10) as u64);
        assert_eq!(
            report
                .findings
                .iter()
                .filter(|f| f.class == LintClass::DanglingRefSource)
                .count(),
            FINDINGS_LIST_CAP
        );
        assert!(report.truncated);
    }
}

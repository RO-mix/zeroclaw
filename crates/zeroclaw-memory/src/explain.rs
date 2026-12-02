//! Read-only «explain» для записей памяти (эпик 9-20, этап 3 каркаса графа):
//! supersession-цепочка в обе стороны + рёбра `memory_refs`. Sync-фасад по
//! паттерну `proposals::counts_at` — операторские поверхности (CLI) читают
//! brain.db напрямую, без фабрики памяти и без hygiene на старте.

use anyhow::Result;
use rusqlite::{Connection, OpenFlags, params};
use std::collections::{HashSet, VecDeque};
use std::path::Path;

/// Предел обхода: данные писались разными эпохами, цикл в `superseded_by`
/// возможен — читатель не имеет права зависнуть.
pub const EXPLAIN_MAX_DEPTH: usize = 32;

/// Длина превью контента в символах; полный текст — через `memory get`.
const PREVIEW_CHARS: usize = 120;

/// Одна запись цепочки в человекочитаемом виде.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExplainedRecord {
    pub key: String,
    pub category: String,
    pub created_at: String,
    pub updated_at: String,
    /// Начало контента в одну строку, обрезанное до [`PREVIEW_CHARS`].
    pub preview: String,
    /// Сырое значение `superseded_by` (key | row id | sentinel), как в БД.
    pub superseded_by: Option<String>,
    /// `superseded_by` — архивный sentinel 9-2, а не ключ записи.
    pub archived: bool,
}

/// Объяснение записи: кто её заменял, кого заменила она, кто на неё ссылается.
#[derive(Debug, Clone)]
pub struct MemoryExplanation {
    pub record: ExplainedRecord,
    /// Предки от старейшего к ближайшему (без самой записи). При ветвлении
    /// (несколько строк указывают на одну) — порядок обнаружения.
    pub older: Vec<ExplainedRecord>,
    /// Потомки от ближайшего к новейшему (без самой записи).
    pub newer: Vec<ExplainedRecord>,
    /// `memory_refs`: эта запись ссылается на (source_key = key).
    pub refs_out: Vec<String>,
    /// `memory_refs`: ссылаются на эту запись (target_key = key).
    pub refs_in: Vec<String>,
    /// `superseded_by` указывает на запись, которой нет в базе (обрыв
    /// цепочки) — для диагностики это сигнал, а не конец истории.
    pub broken_link: Option<String>,
}

/// Строго read-only: файл не создаётся, WAL не трогается (паттерн
/// `proposals::counts_at`).
fn open_connection(db_path: &Path) -> Result<Connection> {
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

fn to_record(row: &rusqlite::Row<'_>) -> rusqlite::Result<ExplainedRecord> {
    let content: String = row.get(2)?;
    let superseded_by: Option<String> = row.get(5)?;
    let archived = superseded_by.as_deref() == Some(crate::ARCHIVED_SENTINEL);
    let collapsed: String = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let truncated = collapsed.chars().count() > PREVIEW_CHARS;
    let mut preview: String = collapsed.chars().take(PREVIEW_CHARS).collect();
    if truncated {
        preview.push('…');
    }
    Ok(ExplainedRecord {
        key: row.get(0)?,
        category: row.get(1)?,
        created_at: row.get(3)?,
        updated_at: row.get(4)?,
        preview,
        superseded_by,
        archived,
    })
}

const SELECT_FIELDS: &str =
    "SELECT key, category, content, created_at, updated_at, superseded_by, id FROM memories";

fn record_by_key(conn: &Connection, key: &str) -> Result<Option<(ExplainedRecord, String)>> {
    let mut stmt = conn.prepare(&format!("{SELECT_FIELDS} WHERE key = ?1 LIMIT 1"))?;
    let mut rows = stmt.query_map(params![key], |row| {
        Ok((to_record(row)?, row.get::<_, String>(6)?))
    })?;
    match rows.next() {
        Some(row) => Ok(Some(row?)),
        None => Ok(None),
    }
}

/// `superseded_by` исторически полиморфен: proposals пишут row id,
/// консолидация — key. Резолвим оба варианта; коллизия key/id практически
/// недостижима (uuid против префиксных ключей).
fn record_by_key_or_id(
    conn: &Connection,
    id_or_key: &str,
) -> Result<Option<(ExplainedRecord, String)>> {
    let mut stmt = conn.prepare(&format!(
        "{SELECT_FIELDS} WHERE key = ?1 OR id = ?1 LIMIT 1"
    ))?;
    let mut rows = stmt.query_map(params![id_or_key], |row| {
        Ok((to_record(row)?, row.get::<_, String>(6)?))
    })?;
    match rows.next() {
        Some(row) => Ok(Some(row?)),
        None => Ok(None),
    }
}

fn refs_where(conn: &Connection, column: &str, key: &str) -> Result<Vec<String>> {
    debug_assert!(matches!(column, "source_key" | "target_key"));
    let mut stmt = conn.prepare(&format!(
        "SELECT {} FROM memory_refs WHERE {} = ?1 ORDER BY {}",
        if column == "source_key" {
            "target_key"
        } else {
            "source_key"
        },
        column,
        if column == "source_key" {
            "target_key"
        } else {
            "source_key"
        }
    ))?;
    let rows = stmt.query_map(params![key], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
}

/// Объяснение записи по точному ключу. `None` — записи с таким ключом нет
/// (в том числе когда brain.db ещё не существует).
pub fn explain_at(db_path: &Path, key: &str) -> Result<Option<MemoryExplanation>> {
    if !db_path.exists() {
        return Ok(None);
    }
    let conn = open_connection(db_path)?;
    let Some((record, record_id)) = record_by_key(&conn, key)? else {
        return Ok(None);
    };

    // Вперёд по цепочке: кем заменена эта запись, кем — та, и так далее.
    let mut newer = Vec::new();
    let mut broken_link = None;
    let mut visited: HashSet<String> = HashSet::from([record_id.clone()]);
    let mut cursor = record.superseded_by.clone();
    while let Some(next) = cursor {
        if next == crate::ARCHIVED_SENTINEL || newer.len() >= EXPLAIN_MAX_DEPTH {
            break;
        }
        let Some((row, row_id)) = record_by_key_or_id(&conn, &next)? else {
            broken_link = Some(next);
            break;
        };
        if !visited.insert(row_id) {
            break;
        }
        cursor = row.superseded_by.clone();
        newer.push(row);
    }

    // Назад: чьей заменой является запись. Fan-in возможен (несколько строк
    // указывают на одну) — обход в ширину, ближайшие предки первыми, затем
    // разворот: старейшие в начале.
    let mut older = Vec::new();
    let mut frontier: VecDeque<(String, String)> =
        VecDeque::from([(record.key.clone(), record_id.clone())]);
    let mut back_visited: HashSet<String> = HashSet::from([record_id]);
    while let Some((cur_key, cur_id)) = frontier.pop_front() {
        if older.len() >= EXPLAIN_MAX_DEPTH {
            break;
        }
        let mut stmt = conn.prepare(&format!(
            "{SELECT_FIELDS} WHERE (superseded_by = ?1 OR superseded_by = ?2) \
             AND superseded_by IS NOT NULL"
        ))?;
        let parents = stmt
            .query_map(params![cur_key, cur_id], |row| {
                Ok((to_record(row)?, row.get::<_, String>(6)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (parent, parent_id) in parents {
            if parent.archived || !back_visited.insert(parent_id.clone()) {
                continue;
            }
            older.push(parent.clone());
            frontier.push_back((parent.key.clone(), parent_id));
        }
    }
    older.reverse();

    // memory_refs появилась в 9-2, но brain.db старой эпохи может её не
    // иметь — для explain это пустой граф, а не ошибка.
    let (refs_out, refs_in) = if table_exists(&conn, "memory_refs")? {
        (
            refs_where(&conn, "source_key", key)?,
            refs_where(&conn, "target_key", key)?,
        )
    } else {
        (Vec::new(), Vec::new())
    };

    Ok(Some(MemoryExplanation {
        refs_out,
        refs_in,
        record,
        older,
        newer,
        broken_link,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::SqliteMemory;
    use tempfile::TempDir;

    /// Схему создаёт SqliteMemory; строки вставляем сырым SQL, как тесты
    /// proposals — explain обязан читать данные любой эпохи.
    fn explain_db() -> (TempDir, std::path::PathBuf, Connection) {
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
             VALUES (?1, ?2, ?3, 'core', '2026-12-01T00:00:00', '2026-12-02T00:00:00',
                     NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     NULL, 0, NULL, ?4)",
            params![id, key, format!("content of {key}"), superseded_by],
        )
        .unwrap();
    }

    #[test]
    fn chain_reads_from_any_end_and_resolves_mixed_formats() {
        // A → B (key-форма) → C (id-форма): обе исторические записи
        // superseded_by читаются одной цепочкой с любого конца.
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-a", "core_a", Some("core_b"));
        insert_row(&conn, "id-b", "core_b", Some("id-c"));
        insert_row(&conn, "id-c", "core_c", None);

        let from_a = explain_at(&db, "core_a").unwrap().expect("A exists");
        assert_eq!(
            from_a
                .newer
                .iter()
                .map(|r| r.key.as_str())
                .collect::<Vec<_>>(),
            vec!["core_b", "core_c"],
            "forward walk resolves key and id forms"
        );
        assert!(from_a.older.is_empty());

        let from_c = explain_at(&db, "core_c").unwrap().expect("C exists");
        assert_eq!(
            from_c
                .older
                .iter()
                .map(|r| r.key.as_str())
                .collect::<Vec<_>>(),
            vec!["core_a", "core_b"],
            "backward walk returns oldest first"
        );
        assert!(from_c.newer.is_empty());

        let from_b = explain_at(&db, "core_b").unwrap().expect("B exists");
        assert_eq!(from_b.older.len(), 1);
        assert_eq!(from_b.newer.len(), 1);
    }

    #[test]
    fn archived_sentinel_is_flagged_not_followed() {
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-x", "core_x", Some(crate::ARCHIVED_SENTINEL));

        let ex = explain_at(&db, "core_x").unwrap().expect("row exists");
        assert!(ex.record.archived, "sentinel recognized as archive");
        assert!(ex.newer.is_empty(), "sentinel is not a walkable key");
    }

    #[test]
    fn cycle_in_superseded_by_terminates() {
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-a", "core_a", Some("core_b"));
        insert_row(&conn, "id-b", "core_b", Some("core_a"));

        let ex = explain_at(&db, "core_a").unwrap().expect("row exists");
        assert!(
            ex.newer.len() <= EXPLAIN_MAX_DEPTH,
            "cycle must not hang or overflow"
        );
        assert_eq!(ex.newer.len(), 1, "visited-set stops the second visit");
    }

    #[test]
    fn refs_read_in_both_directions() {
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-a", "core_a", None);
        conn.execute(
            "INSERT INTO memory_refs (source_key, target_key, created_at)
             VALUES ('core_a', 'daily_src', '2026-12-03T00:00:00'),
                    ('core_other', 'core_a', '2026-12-03T00:00:00')",
            [],
        )
        .unwrap();

        let ex = explain_at(&db, "core_a").unwrap().expect("row exists");
        assert_eq!(ex.refs_out, vec!["daily_src".to_string()]);
        assert_eq!(ex.refs_in, vec!["core_other".to_string()]);
    }

    #[test]
    fn unknown_key_returns_none() {
        let (_tmp, db, _conn) = explain_db();
        assert!(explain_at(&db, "no_such_key").unwrap().is_none());
    }

    #[test]
    fn missing_db_returns_none_without_creating_file() {
        let tmp = TempDir::new().unwrap();
        let db = crate::receipts::brain_db_path(tmp.path());
        assert!(explain_at(&db, "any").unwrap().is_none());
        assert!(!db.exists(), "read-only explain must not create brain.db");
    }

    #[test]
    fn depth_cap_cuts_long_chain() {
        let (_tmp, db, conn) = explain_db();
        // Цепочка длиннее лимита: key_i → key_{i+1}.
        let total = EXPLAIN_MAX_DEPTH + 5;
        for i in 0..total {
            let next = (i + 1 < total).then(|| format!("core_{}", i + 1));
            insert_row(
                &conn,
                &format!("id-{i}"),
                &format!("core_{i}"),
                next.as_deref(),
            );
        }
        let ex = explain_at(&db, "core_0").unwrap().expect("row exists");
        assert_eq!(
            ex.newer.len(),
            EXPLAIN_MAX_DEPTH,
            "walk stops at the documented depth cap"
        );
    }

    #[test]
    fn fan_in_older_is_nearest_first_after_reverse() {
        // Две строки указывают на одну (fan-in), одна из них имеет своего
        // предка: старейший предок оказывается в начале списка.
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-root", "core_root", None);
        insert_row(&conn, "id-p1", "core_p1", Some("core_root"));
        insert_row(&conn, "id-p2", "core_p2", Some("core_root"));
        insert_row(&conn, "id-gp", "core_gp", Some("core_p1"));

        let ex = explain_at(&db, "core_root").unwrap().expect("row exists");
        let keys: Vec<&str> = ex.older.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], "core_gp", "oldest ancestor first: {keys:?}");
        assert!(keys.contains(&"core_p1") && keys.contains(&"core_p2"));
    }

    #[test]
    fn dangling_superseded_by_is_reported_not_silent() {
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-a", "core_a", Some("core_ghost"));

        let ex = explain_at(&db, "core_a").unwrap().expect("row exists");
        assert!(ex.newer.is_empty());
        assert_eq!(ex.broken_link.as_deref(), Some("core_ghost"));
    }

    #[test]
    fn cycle_does_not_repeat_the_queried_record_in_older() {
        let (_tmp, db, conn) = explain_db();
        insert_row(&conn, "id-a", "core_a", Some("core_b"));
        insert_row(&conn, "id-b", "core_b", Some("core_a"));

        let ex = explain_at(&db, "core_a").unwrap().expect("row exists");
        assert!(
            ex.older.iter().all(|r| r.key != "core_a"),
            "the record must not be its own ancestor"
        );
    }
}

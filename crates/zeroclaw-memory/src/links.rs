//! Единый резолвер ссылок памяти (эпик 9-21, флажок HC витка 9): правила
//! разрешения полиморфных ссылок живут здесь и только здесь — explain,
//! supersede-рёбра и линтер зовут этот код, иначе копии молча разъедутся.
//!
//! Полиморфизм исторический: proposals пишут row id, консолидация — key,
//! архив 9-2 — sentinel. Коллизия key/id практически недостижима (uuid
//! против префиксных ключей), поэтому резолв — «key ИЛИ id».

use anyhow::Result;
use rusqlite::{Connection, params};

/// Ссылка — архивный sentinel 9-2, а не ключ записи.
pub fn is_archive_sentinel(value: &str) -> bool {
    value == crate::ARCHIVED_SENTINEL
}

/// Резолв ссылки в `key` записи; `None` — записи с таким key/id нет.
/// Приоритет явный и детерминированный: key-совпадение важнее id-совпадения
/// (при гипотетической коллизии key/id все потребители резолвят одинаково).
pub fn resolve_key(conn: &Connection, id_or_key: &str) -> Result<Option<String>> {
    let by_key = conn.query_row(
        "SELECT key FROM memories WHERE key = ?1 LIMIT 1",
        params![id_or_key],
        |row| row.get(0),
    );
    match by_key {
        Ok(key) => return Ok(Some(key)),
        Err(rusqlite::Error::QueryReturnedNoRows) => {}
        Err(e) => return Err(e.into()),
    }
    let by_id = conn.query_row(
        "SELECT key FROM memories WHERE id = ?1 LIMIT 1",
        params![id_or_key],
        |row| row.get(0),
    );
    match by_id {
        Ok(key) => Ok(Some(key)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Существует ли цель ссылки (key или row id). Sentinel сюда не передавать —
/// вызывающий отфильтровывает его через [`is_archive_sentinel`].
pub fn link_target_exists(conn: &Connection, id_or_key: &str) -> Result<bool> {
    Ok(resolve_key(conn, id_or_key)?.is_some())
}

/// Резолв в `key` ЖИВОЙ записи (`superseded_by IS NULL`): для поверхностей,
/// где заменённая запись — дыра в гарантии, а не валидная цель (T6
/// safety-манифест: доставка устаревшей политики хуже её отсутствия).
pub fn resolve_live_key(conn: &Connection, id_or_key: &str) -> Result<Option<String>> {
    let by_key = conn.query_row(
        "SELECT key FROM memories WHERE key = ?1 AND superseded_by IS NULL LIMIT 1",
        params![id_or_key],
        |row| row.get(0),
    );
    match by_key {
        Ok(key) => return Ok(Some(key)),
        Err(rusqlite::Error::QueryReturnedNoRows) => {}
        Err(e) => return Err(e.into()),
    }
    let by_id = conn.query_row(
        "SELECT key FROM memories WHERE id = ?1 AND superseded_by IS NULL LIMIT 1",
        params![id_or_key],
        |row| row.get(0),
    );
    match by_id {
        Ok(key) => Ok(Some(key)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn links_db() -> (tempfile::TempDir, Connection) {
        let tmp = tempfile::TempDir::new().unwrap();
        let mem = crate::sqlite::SqliteMemory::new("test", tmp.path()).unwrap();
        drop(mem);
        let conn = Connection::open(crate::receipts::brain_db_path(tmp.path())).unwrap();
        conn.execute(
            "INSERT INTO memories (id, key, content, category, created_at, updated_at,
                session_id, namespace, importance, agent_id, kind, pinned, tenant_id)
             VALUES ('row-id-1', 'core_one', 'fact', 'core', '2026-12-03T00:00:00',
                     '2026-12-03T00:00:00', NULL, 'default', 0.5,
                     (SELECT id FROM agents WHERE alias = 'default' LIMIT 1),
                     NULL, 0, NULL)",
            [],
        )
        .unwrap();
        (tmp, conn)
    }

    #[test]
    fn resolves_both_key_and_row_id_forms() {
        let (_tmp, conn) = links_db();
        assert_eq!(
            resolve_key(&conn, "core_one").unwrap().as_deref(),
            Some("core_one")
        );
        assert_eq!(
            resolve_key(&conn, "row-id-1").unwrap().as_deref(),
            Some("core_one"),
            "row id resolves to the record's key"
        );
        assert!(resolve_key(&conn, "ghost").unwrap().is_none());
        assert!(link_target_exists(&conn, "core_one").unwrap());
        assert!(!link_target_exists(&conn, "ghost").unwrap());
    }

    #[test]
    fn sentinel_is_recognized_not_resolved() {
        let (_tmp, conn) = links_db();
        assert!(is_archive_sentinel(crate::ARCHIVED_SENTINEL));
        assert!(!is_archive_sentinel("core_one"));
    }
}

//! SQLite-backed [`ObservationStore`] for cognitive observations (dreaming / deriver).
//!
//! Stored in `{workspace}/memory/cognitive_observations.db` (separate file from `brain.db`
//! to avoid lock contention with the main memory path).

use crate::memory::observations::{Observation, ObservationLevel, ObservationStore};
use crate::memory::vector::cosine_similarity;
use anyhow::Context;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn level_to_str(level: &ObservationLevel) -> &'static str {
    match level {
        ObservationLevel::Explicit => "explicit",
        ObservationLevel::Deductive => "deductive",
        ObservationLevel::Inductive => "inductive",
        ObservationLevel::Contradiction => "contradiction",
    }
}

fn str_to_level(s: &str) -> ObservationLevel {
    match s {
        "explicit" => ObservationLevel::Explicit,
        "deductive" => ObservationLevel::Deductive,
        "inductive" => ObservationLevel::Inductive,
        "contradiction" => ObservationLevel::Contradiction,
        _ => ObservationLevel::Explicit,
    }
}

fn embedding_to_blob(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn blob_to_embedding(b: &[u8]) -> Option<Vec<f32>> {
    if b.is_empty() || b.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(b.len() / 4);
    for c in b.chunks_exact(4) {
        let arr: [u8; 4] = c.try_into().ok()?;
        out.push(f32::from_le_bytes(arr));
    }
    Some(out)
}

/// SQLite observation store.
pub struct SqliteObservationStore {
    conn: Arc<Mutex<Connection>>,
    #[allow(dead_code)]
    db_path: PathBuf,
}

impl SqliteObservationStore {
    /// Open or create the observation database under `workspace_dir/memory/`.
    pub fn new(workspace_dir: &Path) -> anyhow::Result<Self> {
        let dir = workspace_dir.join("memory");
        std::fs::create_dir_all(&dir)?;
        let db_path = dir.join("cognitive_observations.db");
        let conn =
            Connection::open(&db_path).with_context(|| format!("open {}", db_path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;",
        )?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS observations (
                id TEXT PRIMARY KEY NOT NULL,
                peer_id TEXT NOT NULL,
                content TEXT NOT NULL,
                level TEXT NOT NULL,
                source_message_ids TEXT NOT NULL DEFAULT '[]',
                embedding BLOB,
                created_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_observations_peer ON observations(peer_id);
            CREATE INDEX IF NOT EXISTS idx_observations_level ON observations(level);",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            db_path,
        })
    }

    fn upsert_sync(conn: &Connection, obs: &Observation) -> anyhow::Result<()> {
        let sources = serde_json::to_string(&obs.source_message_ids)?;
        let emb = obs
            .embedding
            .as_ref()
            .map(|e| embedding_to_blob(e.as_slice()));
        conn.execute(
            "INSERT INTO observations (id, peer_id, content, level, source_message_ids, embedding, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(id) DO UPDATE SET
               peer_id = excluded.peer_id,
               content = excluded.content,
               level = excluded.level,
               source_message_ids = excluded.source_message_ids,
               embedding = excluded.embedding,
               created_at = excluded.created_at",
            params![
                obs.id,
                obs.peer_id,
                obs.content,
                level_to_str(&obs.level),
                sources,
                emb,
                obs.created_at.to_rfc3339(),
            ],
        )?;
        Ok(())
    }

    fn row_to_observation(
        id: String,
        peer_id: String,
        content: String,
        level_s: String,
        source_json: String,
        embedding_blob: Option<Vec<u8>>,
        created_s: String,
    ) -> anyhow::Result<Observation> {
        let source_message_ids: Vec<String> =
            serde_json::from_str(&source_json).unwrap_or_default();
        let created_at = DateTime::parse_from_rfc3339(&created_s)
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());
        let embedding = embedding_blob.and_then(|b| blob_to_embedding(&b));
        Ok(Observation {
            id,
            content,
            level: str_to_level(&level_s),
            source_message_ids,
            embedding,
            created_at,
            peer_id,
        })
    }
}

#[async_trait]
impl ObservationStore for SqliteObservationStore {
    async fn upsert(&self, obs: &Observation) -> anyhow::Result<()> {
        let obs = obs.clone();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let g = conn.lock();
            Self::upsert_sync(&g, &obs)
        })
        .await
        .map_err(|e| anyhow::anyhow!("join: {e}"))?
    }

    async fn list(
        &self,
        peer_id: &str,
        level: Option<ObservationLevel>,
        limit: usize,
    ) -> anyhow::Result<Vec<Observation>> {
        let peer_id = peer_id.to_string();
        let level_s = level.map(|l| level_to_str(&l).to_string());
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let g = conn.lock();
            let mut out = Vec::new();
            if let Some(lv) = level_s {
                let mut stmt = g.prepare(
                    "SELECT id, peer_id, content, level, source_message_ids, embedding, created_at
                     FROM observations WHERE peer_id = ?1 AND level = ?2
                     ORDER BY created_at DESC LIMIT ?3",
                )?;
                let rows = stmt.query_map(params![peer_id, lv, limit as i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<Vec<u8>>>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                })?;
                for r in rows {
                    let (id, pid, content, lvs, sj, emb, ca) = r?;
                    out.push(SqliteObservationStore::row_to_observation(
                        id, pid, content, lvs, sj, emb, ca,
                    )?);
                }
            } else {
                let mut stmt = g.prepare(
                    "SELECT id, peer_id, content, level, source_message_ids, embedding, created_at
                     FROM observations WHERE peer_id = ?1
                     ORDER BY created_at DESC LIMIT ?2",
                )?;
                let rows = stmt.query_map(params![peer_id, limit as i64], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, Option<Vec<u8>>>(5)?,
                        row.get::<_, String>(6)?,
                    ))
                })?;
                for r in rows {
                    let (id, pid, content, lvs, sj, emb, ca) = r?;
                    out.push(SqliteObservationStore::row_to_observation(
                        id, pid, content, lvs, sj, emb, ca,
                    )?);
                }
            }
            Ok(out)
        })
        .await
        .map_err(|e| anyhow::anyhow!("join: {e}"))?
    }

    async fn search(
        &self,
        peer_id: &str,
        query_embedding: &[f32],
        limit: usize,
    ) -> anyhow::Result<Vec<Observation>> {
        let peer_id = peer_id.to_string();
        let qemb = query_embedding.to_vec();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let g = conn.lock();
            let mut stmt = g.prepare(
                "SELECT id, peer_id, content, level, source_message_ids, embedding, created_at
                 FROM observations WHERE peer_id = ?1 AND embedding IS NOT NULL",
            )?;
            let rows = stmt.query_map(params![peer_id], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<Vec<u8>>>(5)?,
                    row.get::<_, String>(6)?,
                ))
            })?;
            let mut scored: Vec<(f32, Observation)> = Vec::new();
            let qslice = qemb.as_slice();
            for r in rows {
                let (id, pid, content, lv, sj, emb, ca) = r?;
                let obs =
                    SqliteObservationStore::row_to_observation(id, pid, content, lv, sj, emb, ca)?;
                if let Some(ref e) = obs.embedding {
                    let sim = cosine_similarity(qslice, e);
                    scored.push((sim, obs));
                }
            }
            scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
            scored.truncate(limit);
            Ok(scored.into_iter().map(|(_, o)| o).collect::<Vec<_>>())
        })
        .await
        .map_err(|e| anyhow::anyhow!("join: {e}"))?
    }

    async fn delete(&self, id: &str) -> anyhow::Result<bool> {
        let id = id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let g = conn.lock();
            let n = g.execute("DELETE FROM observations WHERE id = ?1", params![id])?;
            Ok(n > 0)
        })
        .await
        .map_err(|e| anyhow::anyhow!("join: {e}"))?
    }

    async fn count(&self, peer_id: &str) -> anyhow::Result<usize> {
        let peer_id = peer_id.to_string();
        let conn = self.conn.clone();
        tokio::task::spawn_blocking(move || {
            let g = conn.lock();
            let n: i64 = g.query_row(
                "SELECT COUNT(*) FROM observations WHERE peer_id = ?1",
                params![peer_id],
                |row| row.get(0),
            )?;
            #[allow(clippy::cast_sign_loss)]
            Ok(n as usize)
        })
        .await
        .map_err(|e| anyhow::anyhow!("join: {e}"))?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[tokio::test]
    async fn round_trip_upsert_list() {
        let dir = tempdir().unwrap();
        let store = SqliteObservationStore::new(dir.path()).unwrap();
        let mut obs = Observation::explicit("p1", "likes Rust");
        obs.id = "id1".into();
        store.upsert(&obs).await.unwrap();
        let list = store.list("p1", None, 10).await.unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].content, "likes Rust");
    }
}

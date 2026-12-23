//! SQLite WAL + FTS5 BM25 storage engine for SeaVoice.
//! Powers: Transcript History, Dual-Channel Meetings, Auto-Chapters, Dubbing Projects, and MCP Search.

use rusqlite::{params, Connection};
use serde::{Deserialize, Serialize};
use std::path::Path;
use thiserror::Error;

#[derive(Error, Debug)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sql(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSummary {
    pub id: i64,
    pub title: String,
    pub mode: String,
    pub started: f64,
    pub ended: Option<f64>,
    pub entry_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscriptEntry {
    pub id: i64,
    pub session_id: i64,
    pub ts: f64,
    pub dur: f64,
    pub speaker: String,
    pub lang: String,
    pub original: String,
    pub translation: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchHit {
    pub entry: TranscriptEntry,
    pub rank: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeetingChapter {
    pub id: i64,
    pub session_id: i64,
    pub start_ts: f64,
    pub title: String,
    pub summary: String,
}

pub struct SeaVoiceStore {
    conn: Connection,
}

impl SeaVoiceStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StorageError> {
        if let Some(parent) = path.as_ref().parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.migrate()?;
        Ok(store)
    }

    fn migrate(&self) -> Result<(), StorageError> {
        self.conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA foreign_keys=ON;
             CREATE TABLE IF NOT EXISTS sessions (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 title TEXT NOT NULL DEFAULT '',
                 mode TEXT NOT NULL DEFAULT 'live',
                 started REAL NOT NULL,
                 ended REAL,
                 notes TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS entries (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 ts REAL NOT NULL,
                 dur REAL NOT NULL DEFAULT 2.0,
                 speaker TEXT NOT NULL DEFAULT 'them',
                 lang TEXT NOT NULL DEFAULT '',
                 original TEXT NOT NULL,
                 translation TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX IF NOT EXISTS idx_entries_session ON entries(session_id, ts);
             CREATE VIRTUAL TABLE IF NOT EXISTS entries_fts USING fts5(
                 original,
                 translation,
                 content='entries',
                 content_rowid='id',
                 tokenize='unicode61'
             );
             CREATE TRIGGER IF NOT EXISTS entries_ai AFTER INSERT ON entries BEGIN
                 INSERT INTO entries_fts(rowid, original, translation)
                 VALUES (new.id, new.original, new.translation);
             END;
             CREATE TRIGGER IF NOT EXISTS entries_ad AFTER DELETE ON entries BEGIN
                 INSERT INTO entries_fts(entries_fts, rowid, original, translation)
                 VALUES ('delete', old.id, old.original, old.translation);
             END;
             CREATE TABLE IF NOT EXISTS chapters (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 session_id INTEGER NOT NULL REFERENCES sessions(id) ON DELETE CASCADE,
                 start_ts REAL NOT NULL,
                 title TEXT NOT NULL,
                 summary TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE IF NOT EXISTS dub_projects (
                 project_id TEXT PRIMARY KEY,
                 title TEXT NOT NULL,
                 updated_at REAL NOT NULL,
                 payload_json TEXT NOT NULL
             );",
        )?;
        Ok(())
    }

    pub fn new_session(&self, title: &str, mode: &str, started: f64) -> Result<i64, StorageError> {
        self.conn.execute(
            "INSERT INTO sessions(title, mode, started) VALUES (?1, ?2, ?3)",
            params![title, mode, started],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn end_session(&self, session_id: i64, ended: f64) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE sessions SET ended = ?1 WHERE id = ?2",
            params![ended, session_id],
        )?;
        Ok(())
    }

    pub fn set_session_notes(&self, session_id: i64, title: &str, notes: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "UPDATE sessions SET title = ?1, notes = ?2 WHERE id = ?3",
            params![title, notes, session_id],
        )?;
        Ok(())
    }

    pub fn add_entry(
        &self,
        session_id: i64,
        ts: f64,
        dur: f64,
        speaker: &str,
        lang: &str,
        original: &str,
        translation: &str,
    ) -> Result<i64, StorageError> {
        self.conn.execute(
            "INSERT INTO entries(session_id, ts, dur, speaker, lang, original, translation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![session_id, ts, dur, speaker, lang, original, translation],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn add_chapter(
        &self,
        session_id: i64,
        start_ts: f64,
        title: &str,
        summary: &str,
    ) -> Result<i64, StorageError> {
        self.conn.execute(
            "INSERT INTO chapters(session_id, start_ts, title, summary) VALUES (?1, ?2, ?3, ?4)",
            params![session_id, start_ts, title, summary],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.title, s.mode, s.started, s.ended, COUNT(e.id) AS cnt
             FROM sessions s
             LEFT JOIN entries e ON e.session_id = s.id
             GROUP BY s.id
             ORDER BY s.started DESC
             LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            Ok(SessionSummary {
                id: r.get(0)?,
                title: r.get(1)?,
                mode: r.get(2)?,
                started: r.get(3)?,
                ended: r.get(4)?,
                entry_count: r.get(5)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_entries(&self, session_id: i64) -> Result<Vec<TranscriptEntry>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, ts, dur, speaker, lang, original, translation
             FROM entries WHERE session_id = ?1 ORDER BY ts ASC, id ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(TranscriptEntry {
                id: r.get(0)?,
                session_id: r.get(1)?,
                ts: r.get(2)?,
                dur: r.get(3)?,
                speaker: r.get(4)?,
                lang: r.get(5)?,
                original: r.get(6)?,
                translation: r.get(7)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn get_chapters(&self, session_id: i64) -> Result<Vec<MeetingChapter>, StorageError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, session_id, start_ts, title, summary
             FROM chapters WHERE session_id = ?1 ORDER BY start_ts ASC",
        )?;
        let rows = stmt.query_map(params![session_id], |r| {
            Ok(MeetingChapter {
                id: r.get(0)?,
                session_id: r.get(1)?,
                start_ts: r.get(2)?,
                title: r.get(3)?,
                summary: r.get(4)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// BM25-ranked full-text search across original & translated transcripts (supports Persian & Latin).
    pub fn search_bm25(&self, query: &str, limit: usize) -> Result<Vec<SearchHit>, StorageError> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        // Quote tokens cleanly so special punctuation never breaks FTS5 syntax
        let safe_q = trimmed
            .split_whitespace()
            .map(|w| format!("\"{}\"", w.replace('"', "")))
            .collect::<Vec<_>>()
            .join(" ");

        let mut stmt = self.conn.prepare(
            "SELECT e.id, e.session_id, e.ts, e.dur, e.speaker, e.lang, e.original, e.translation,
                    bm25(entries_fts) AS rank
             FROM entries_fts
             JOIN entries e ON e.id = entries_fts.rowid
             WHERE entries_fts MATCH ?1
             ORDER BY rank ASC, e.ts DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![safe_q, limit as i64], |r| {
            Ok(SearchHit {
                entry: TranscriptEntry {
                    id: r.get(0)?,
                    session_id: r.get(1)?,
                    ts: r.get(2)?,
                    dur: r.get(3)?,
                    speaker: r.get(4)?,
                    lang: r.get(5)?,
                    original: r.get(6)?,
                    translation: r.get(7)?,
                },
                rank: r.get(8)?,
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn save_dub_project(&self, project_id: &str, title: &str, updated_at: f64, payload_json: &str) -> Result<(), StorageError> {
        self.conn.execute(
            "INSERT INTO dub_projects(project_id, title, updated_at, payload_json)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(project_id) DO UPDATE SET
               title = excluded.title,
               updated_at = excluded.updated_at,
               payload_json = excluded.payload_json",
            params![project_id, title, updated_at, payload_json],
        )?;
        Ok(())
    }

    pub fn load_dub_project(&self, project_id: &str) -> Result<Option<String>, StorageError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload_json FROM dub_projects WHERE project_id = ?1")?;
        let mut rows = stmt.query(params![project_id])?;
        if let Some(row) = rows.next()? {
            Ok(Some(row.get(0)?))
        } else {
            Ok(None)
        }
    }
}

fn format_srt_ts(seconds: f64) -> String {
    let ms = (seconds.max(0.0) * 1000.0).round() as u64;
    let h = ms / 3_600_000;
    let m = (ms % 3_600_000) / 60_000;
    let s = (ms % 60_000) / 1_000;
    let rem = ms % 1_000;
    format!("{h:02}:{m:02}:{s:02},{rem:03}")
}

pub fn render_srt(entries: &[TranscriptEntry]) -> String {
    let Some(first) = entries.first() else {
        return String::new();
    };
    let origin = first.ts;
    let mut out = String::new();
    for (i, e) in entries.iter().enumerate() {
        let start = (e.ts - origin).max(0.0);
        let mut end = start + e.dur.max(1.2);
        // Prevent overlapping cues when dialogue cadence is faster than `dur`.
        if let Some(next) = entries.get(i + 1) {
            let next_start = (next.ts - origin).max(start);
            if next_start > start + 0.35 && end > next_start - 0.05 {
                end = next_start - 0.05;
            }
        }
        out.push_str(&format!("{}\n{} --> {}\n", i + 1, format_srt_ts(start), format_srt_ts(end)));
        if !e.translation.is_empty() {
            out.push_str(&e.translation);
            out.push('\n');
        }
        if !e.original.is_empty() {
            out.push_str(&e.original);
            out.push('\n');
        }
        out.push('\n');
    }
    out
}

pub fn render_markdown(title: &str, entries: &[TranscriptEntry], chapters: &[MeetingChapter]) -> String {
    let mut out = format!("# {}\n\n", if title.is_empty() { "SeaVoice Session" } else { title });
    if !chapters.is_empty() {
        out.push_str("## Chapters\n\n");
        for ch in chapters {
            out.push_str(&format!("- **{}**: {}\n", ch.title, ch.summary));
        }
        out.push('\n');
    }
    out.push_str("## Transcript\n\n");
    for e in entries {
        let who = if e.speaker == "you" { "You" } else { "Them" };
        out.push_str(&format!("- **{who}** (`{}`): {}\n", e.lang, e.original));
        if !e.translation.is_empty() {
            out.push_str(&format!("  > {}\n", e.translation));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fts5_bm25_search_and_exports_work_with_persian_and_english() {
        let store = SeaVoiceStore::open_in_memory().unwrap();
        let sid = store.new_session("Product Kickoff", "meetings", 1000.0).unwrap();
        store
            .add_entry(sid, 1001.0, 2.5, "them", "en", "Let us review the release schedule", "بیایید برنامه انتشار را مرور کنیم")
            .unwrap();
        store
            .add_entry(sid, 1005.0, 3.0, "you", "fa", "عالیه، لیپ‌سینک هم آماده است", "Great, lip-sync is ready too")
            .unwrap();
        store.add_chapter(sid, 1000.0, "Release Plan", "Reviewed Q4 dates").unwrap();

        let hits_en = store.search_bm25("schedule", 10).unwrap();
        assert_eq!(hits_en.len(), 1);
        assert_eq!(hits_en[0].entry.speaker, "them");

        let hits_fa = store.search_bm25("انتشار", 10).unwrap();
        assert_eq!(hits_fa.len(), 1);
        assert!(hits_fa[0].entry.translation.contains("انتشار"));

        let entries = store.get_entries(sid).unwrap();
        let srt = render_srt(&entries);
        assert!(srt.contains("00:00:00,000 -->"));
        assert!(srt.contains("بیایید برنامه انتشار را مرور کنیم"));

        let md = render_markdown("Product Kickoff", &entries, &store.get_chapters(sid).unwrap());
        assert!(md.contains("## Chapters"));
        assert!(md.contains("**You**"));

        // Non-overlapping SRT clamp when utterances are 1.0s apart with 2.5s dur
        let sid2 = store.new_session("Fast Dialogue", "live", 2000.0).unwrap();
        store.add_entry(sid2, 2000.0, 2.5, "them", "en", "First line", "خط اول").unwrap();
        store.add_entry(sid2, 2001.0, 2.5, "them", "en", "Second line", "خط دوم").unwrap();
        let srt2 = render_srt(&store.get_entries(sid2).unwrap());
        assert!(srt2.contains("00:00:00,000 --> 00:00:00,950"), "expected clamped end timestamp, got:\n{srt2}");
    }
}

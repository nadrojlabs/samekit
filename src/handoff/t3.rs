//! T3 Code (optimize milestone 10): which T3 thread a session belongs to.
//!
//! T3 Code runs the real agents, so their own logs are written as usual and samekit reads
//! them like any other session. T3's database (`~/.t3/userdata/statev2.sqlite`) adds the
//! grouping: each T3 thread names the native session behind it, per provider, in
//! `orchestration_v2_projection_provider_threads` (`nativeThreadRef.nativeId`). samekit reads
//! thread titles and those ids, never messages.
//!
//! Antigravity chats run by T3 live in T3's own files, which samekit can't read yet.

use crate::model::Harness;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// A T3 Code thread a session belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct T3Thread {
    pub id: String,
    pub title: String,
    /// True when this session is the thread's current one (T3 starts a new native session
    /// when the thread moves to another provider).
    pub active: bool,
    /// When T3 ran this session, as (start, end) Unix seconds; no end while running.
    /// Threads T3 imported from a tool's own sessions have none until T3 runs them, so their
    /// earlier responses aren't T3's.
    pub runs: Vec<(u64, Option<u64>)>,
}

/// Leeway around a run's times, for log timestamps written just before or after them.
const SLACK_SECS: u64 = 5;

impl T3Thread {
    /// True when a response at `at` happened during one of T3's runs.
    pub fn ran_at(&self, at: u64) -> bool {
        self.runs.iter().any(|&(start, end)| {
            at + SLACK_SECS >= start && end.is_none_or(|e| at <= e + SLACK_SECS)
        })
    }

    /// True when the session's latest main-chat response came from T3, so T3 is where the
    /// user is working in it now.
    pub fn runs_now(&self, d: &crate::handoff::digest::SessionDigest) -> bool {
        d.turns
            .iter()
            .rev()
            .find(|t| !t.subagent)
            .and_then(|t| t.at)
            .is_some_and(|at| self.ran_at(at))
    }
}

pub fn db_path(home: &Path) -> PathBuf {
    home.join(".t3").join("userdata").join("statev2.sqlite")
}

/// The tool behind a T3 driver name.
pub fn harness_for(driver: &str) -> Option<Harness> {
    match driver {
        "claudeAgent" | "claude" | "claudeCode" => Some(Harness::Claude),
        "codex" => Some(Harness::Codex),
        "antigravity" | "gemini" => Some(Harness::Antigravity),
        "grok" | "grokBuild" | "cursor" => Some(Harness::Cursor),
        _ => None,
    }
}

/// Native sessions run through T3 Code, keyed by tool and session id. Empty when T3 isn't
/// installed or its database can't be read: T3 only adds labels, so nothing fails.
#[derive(Debug, Clone, Default)]
pub struct T3Index {
    by_session: HashMap<(Harness, String), T3Thread>,
}

impl T3Index {
    pub fn load(home: &Path) -> Self {
        read(&db_path(home)).unwrap_or_default()
    }

    pub fn get(&self, harness: Harness, session_id: &str) -> Option<&T3Thread> {
        self.by_session.get(&(harness, session_id.to_string()))
    }

    pub fn is_empty(&self) -> bool {
        self.by_session.is_empty()
    }

    pub fn insert(&mut self, harness: Harness, session_id: &str, thread: T3Thread) {
        self.by_session
            .insert((harness, session_id.to_string()), thread);
    }
}

fn open(db: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    // A read-only open of a database in WAL mode needs T3 running (for its -shm file);
    // without it, read the file as it stands.
    let con = Connection::open_with_flags(db, flags)?;
    if con
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        })
        .is_ok()
    {
        return Ok(con);
    }
    let uri = format!(
        "file:{}?immutable=1",
        db.to_string_lossy().replace('?', "%3f")
    );
    Connection::open_with_flags(uri, flags)
}

/// Reads the index from a T3 database. `None` when it's missing or not the shape expected.
pub fn read(db: &Path) -> Option<T3Index> {
    if !db.is_file() {
        return None;
    }
    let con = open(db).ok()?;
    let mut stmt = con
        .prepare(
            "SELECT p.provider_thread_id,
                    coalesce(p.driver, p.provider),
                    json_extract(p.payload_json, '$.nativeThreadRef.nativeId'),
                    t.thread_id,
                    t.title,
                    t.active_provider_thread_id
               FROM orchestration_v2_projection_provider_threads p
               JOIN orchestration_v2_projection_threads t ON t.thread_id = p.thread_id
              WHERE t.deleted_at IS NULL",
        )
        .ok()?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<String>>(5)?,
            ))
        })
        .ok()?;
    let rows: Vec<_> = rows.flatten().collect();
    let mut runs: HashMap<String, Vec<(u64, Option<u64>)>> = HashMap::new();
    if let Ok(mut stmt) = con.prepare(
        "SELECT provider_thread_id,
                CAST(strftime('%s', requested_at) AS INTEGER),
                CAST(strftime('%s', completed_at) AS INTEGER)
           FROM orchestration_v2_projection_runs
          WHERE provider_thread_id IS NOT NULL",
    ) {
        if let Ok(found) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<i64>>(1)?,
                r.get::<_, Option<i64>>(2)?,
            ))
        }) {
            for (pt, start, end) in found.flatten() {
                if let Some(start) = start {
                    runs.entry(pt)
                        .or_default()
                        .push((start.max(0) as u64, end.map(|e| e.max(0) as u64)));
                }
            }
        }
    }
    let mut index = T3Index::default();
    for (provider_thread, driver, native, thread, title, active) in rows {
        let (Some(harness), Some(native)) = (driver.as_deref().and_then(harness_for), native)
        else {
            continue;
        };
        index.insert(
            harness,
            &native,
            T3Thread {
                id: thread,
                title,
                active: active.as_deref() == Some(provider_thread.as_str()),
                runs: runs.remove(&provider_thread).unwrap_or_default(),
            },
        );
    }
    Some(index)
}

//! Helpers shared by the handoff test files.

use rusqlite::Connection;
use serde_json::Value;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

/// Builds a Grok Build `state.vscdb` (same tables as the real one) from
/// `tests/fixtures/handoff/grok/state.json` after placeholders are filled in.
/// `{{NOW_MS}}` becomes the current time, so the chats fall inside the lookback window.
pub fn write_grok_db(db: &Path, fixture: &str) {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let fixture = fixture.replace("\"{{NOW_MS}}\"", &now_ms.to_string());
    let data: Value = serde_json::from_str(&fixture).unwrap();
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let con = Connection::open(db).unwrap();
    con.execute_batch(
        "CREATE TABLE composerHeaders (composerId TEXT PRIMARY KEY, workspaceId TEXT, \
         createdAt INTEGER, lastUpdatedAt INTEGER, isArchived INTEGER, isSubagent INTEGER, \
         recency INTEGER, checkpointAt INTEGER, subagentTypeName TEXT, value TEXT);
         CREATE TABLE cursorDiskKV (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);
         CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB);",
    )
    .unwrap();
    for h in data["composerHeaders"].as_array().unwrap() {
        con.execute(
            "INSERT INTO composerHeaders (composerId, workspaceId, lastUpdatedAt, isArchived, \
             isSubagent, value) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                h["composerId"].as_str(),
                h["workspaceId"].as_str(),
                h["lastUpdatedAt"].as_i64(),
                h["isArchived"].as_i64(),
                h["isSubagent"].as_i64(),
                h["value"].to_string(),
            ],
        )
        .unwrap();
    }
    for (key, value) in data["cursorDiskKV"].as_object().unwrap() {
        // Grok Build stores values as BLOBs; the reader must handle that.
        con.execute(
            "INSERT INTO cursorDiskKV (key, value) VALUES (?1, ?2)",
            rusqlite::params![key, value.as_str().unwrap().as_bytes()],
        )
        .unwrap();
    }
}

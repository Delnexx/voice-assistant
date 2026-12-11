use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Duration as ChronoDuration, Local, NaiveDateTime, NaiveTime, TimeZone};
use rusqlite::{Connection, TransactionBehavior, params};

/// Process-wide store initialized once by `main`; tools read it through
/// `memory::global()` because the LLM tool dispatcher does not carry a handle.
static GLOBAL: OnceLock<MemoryStore> = OnceLock::new();

#[derive(Clone)]
pub struct MemoryStore {
    conn: Arc<Mutex<Connection>>,
}

#[derive(Debug, Clone)]
pub struct Memory {
    pub id: i64,
    pub category: String,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct Note {
    pub id: i64,
    pub content: String,
    pub done: bool,
}

#[derive(Debug, Clone)]
pub struct Reminder {
    pub id: i64,
    pub label: String,
    pub trigger_at_unix: i64,
}

impl Reminder {
    pub fn local_time(&self) -> String {
        Local
            .timestamp_opt(self.trigger_at_unix, 0)
            .earliest()
            .map(|time| time.format("%Y-%m-%d %H:%M").to_string())
            .unwrap_or_else(|| self.trigger_at_unix.to_string())
    }
}

impl MemoryStore {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("не удалось создать {}", parent.display()))?;
        }
        let conn = Connection::open(path)
            .with_context(|| format!("не удалось открыть базу {}", path.display()))?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS memories (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 category TEXT NOT NULL,
                 content TEXT NOT NULL,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS notes (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 content TEXT NOT NULL,
                 done INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS reminders (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 label TEXT NOT NULL,
                 trigger_at_unix INTEGER NOT NULL,
                 fired INTEGER NOT NULL DEFAULT 0,
                 created_at TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_reminders_due
                 ON reminders(fired, trigger_at_unix);",
        )?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
        })
    }

    fn conn(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|_| anyhow!("память: соединение с базой заблокировано"))
    }

    // ---- memories -----------------------------------------------------

    pub fn save_memory(&self, category: &str, content: &str) -> Result<i64> {
        let content = content.trim();
        if content.is_empty() {
            bail!("пустая запись памяти");
        }
        let category = if category.trim().is_empty() {
            "general"
        } else {
            category.trim()
        };
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO memories(category, content, created_at) VALUES (?1, ?2, ?3)",
            params![category, content, now_text()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn search_memories(&self, query: &str, limit: usize) -> Result<Vec<Memory>> {
        let limit = limit.clamp(1, 50) as i64;
        let query = query.trim();
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, category, content FROM memories
             WHERE ?1 = '' OR content LIKE ?2 OR category LIKE ?2
             ORDER BY id DESC LIMIT ?3",
        )?;
        let pattern = format!("%{query}%");
        let rows = stmt.query_map(params![query, pattern, limit], memory_from_row)?;
        collect(rows)
    }

    pub fn list_memories(&self, limit: usize) -> Result<Vec<Memory>> {
        self.search_memories("", limit)
    }

    pub fn delete_memory(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        Ok(conn.execute("DELETE FROM memories WHERE id = ?1", [id])? > 0)
    }

    // ---- notes --------------------------------------------------------

    pub fn add_note(&self, content: &str) -> Result<i64> {
        let content = content.trim();
        if content.is_empty() {
            bail!("пустая заметка");
        }
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO notes(content, done, created_at) VALUES (?1, 0, ?2)",
            params![content, now_text()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_notes(&self) -> Result<Vec<Note>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, content, done FROM notes
             ORDER BY done ASC, id DESC LIMIT 50",
        )?;
        let rows = stmt.query_map([], note_from_row)?;
        collect(rows)
    }

    pub fn complete_note(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        Ok(conn.execute("UPDATE notes SET done = 1 WHERE id = ?1 AND done = 0", [id])? > 0)
    }

    pub fn delete_note(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        Ok(conn.execute("DELETE FROM notes WHERE id = ?1", [id])? > 0)
    }

    // ---- reminders ----------------------------------------------------

    pub fn set_timer(&self, duration_secs: i64, label: &str) -> Result<Reminder> {
        if duration_secs <= 0 {
            bail!("duration_secs должен быть больше нуля");
        }
        let trigger = Local::now() + ChronoDuration::seconds(duration_secs);
        self.insert_reminder(label, trigger.timestamp())
    }

    pub fn set_reminder(&self, at_local: &str, label: &str) -> Result<Reminder> {
        let trigger = resolve_local_time(at_local, Local::now())?;
        self.insert_reminder(label, trigger.timestamp())
    }

    fn insert_reminder(&self, label: &str, trigger_at_unix: i64) -> Result<Reminder> {
        let label = if label.trim().is_empty() {
            "Напоминание"
        } else {
            label.trim()
        };
        let created_at = now_text();
        let conn = self.conn()?;
        conn.execute(
            "INSERT INTO reminders(label, trigger_at_unix, fired, created_at)
             VALUES (?1, ?2, 0, ?3)",
            params![label, trigger_at_unix, created_at],
        )?;
        let id = conn.last_insert_rowid();
        Ok(Reminder {
            id,
            label: label.to_string(),
            trigger_at_unix,
        })
    }

    pub fn list_reminders(&self) -> Result<Vec<Reminder>> {
        let conn = self.conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, label, trigger_at_unix FROM reminders
             WHERE fired = 0 ORDER BY trigger_at_unix, id LIMIT 50",
        )?;
        let rows = stmt.query_map([], reminder_from_row)?;
        collect(rows)
    }

    pub fn cancel_reminder(&self, id: i64) -> Result<bool> {
        let conn = self.conn()?;
        Ok(conn.execute("DELETE FROM reminders WHERE id = ?1 AND fired = 0", [id])? > 0)
    }

    /// Atomically claim due reminders. The `UPDATE fired = 1` and the SELECT
    /// share an IMMEDIATE transaction, so concurrent workers cannot fire the
    /// same reminder twice.
    pub fn due_reminders(&self, now_unix: i64) -> Result<Vec<Reminder>> {
        let mut conn = self.conn()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut due = Vec::new();
        {
            let mut stmt = tx.prepare(
                "SELECT id, label, trigger_at_unix FROM reminders
                 WHERE fired = 0 AND trigger_at_unix <= ?1
                 ORDER BY trigger_at_unix, id",
            )?;
            let rows = stmt.query_map([now_unix], reminder_from_row)?;
            for row in rows {
                due.push(row?);
            }
        }
        if !due.is_empty() {
            let mut update =
                tx.prepare("UPDATE reminders SET fired = 1 WHERE id = ?1 AND fired = 0")?;
            for reminder in &due {
                update.execute([reminder.id])?;
            }
        }
        tx.commit()?;
        Ok(due)
    }
}

pub fn init_global(path: &Path) -> Result<()> {
    let store = MemoryStore::open(path)?;
    let _ = GLOBAL.set(store);
    Ok(())
}

pub fn global() -> Option<&'static MemoryStore> {
    GLOBAL.get()
}

/// Resolve `HH:MM` (next occurrence) or an absolute local date/time.
fn resolve_local_time(input: &str, now: DateTime<Local>) -> Result<DateTime<Local>> {
    let input = input.trim();
    if input.is_empty() {
        bail!("не указано время напоминания");
    }
    if let Ok(time) = NaiveTime::parse_from_str(input, "%H:%M") {
        let mut naive = now.date_naive().and_time(time);
        let mut resolved = local_datetime(naive)?;
        if resolved <= now {
            naive += ChronoDuration::days(1);
            resolved = local_datetime(naive)?;
        }
        return Ok(resolved);
    }
    for format in ["%Y-%m-%d %H:%M", "%Y-%m-%dT%H:%M", "%d.%m.%Y %H:%M"] {
        if let Ok(naive) = NaiveDateTime::parse_from_str(input, format) {
            return local_datetime(naive);
        }
    }
    bail!("не понял время «{input}»: используй HH:MM или YYYY-MM-DD HH:MM")
}

fn local_datetime(naive: NaiveDateTime) -> Result<DateTime<Local>> {
    Local
        .from_local_datetime(&naive)
        .earliest()
        .ok_or_else(|| anyhow!("некорректное локальное время"))
}

fn now_text() -> String {
    Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
}

fn collect<T, F>(rows: rusqlite::MappedRows<'_, F>) -> Result<Vec<T>>
where
    F: FnMut(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
{
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn memory_from_row(row: &rusqlite::Row) -> rusqlite::Result<Memory> {
    Ok(Memory {
        id: row.get(0)?,
        category: row.get(1)?,
        content: row.get(2)?,
    })
}

fn note_from_row(row: &rusqlite::Row) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get(0)?,
        content: row.get(1)?,
        done: row.get::<_, i64>(2)? != 0,
    })
}

fn reminder_from_row(row: &rusqlite::Row) -> rusqlite::Result<Reminder> {
    Ok(Reminder {
        id: row.get(0)?,
        label: row.get(1)?,
        trigger_at_unix: row.get(2)?,
    })
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    use chrono::{Datelike, TimeZone, Timelike};

    use super::*;

    fn temp_db(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        std::env::temp_dir().join(format!(
            "jarvis-memory-test-{}-{}-{name}.db",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ))
    }

    fn cleanup(path: &Path) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }

    #[test]
    fn memories_crud_and_search() {
        let path = temp_db("memories");
        let store = MemoryStore::open(&path).unwrap();

        let rust = store
            .save_memory("project", "Пользователь пишет jarvis-rs на Rust")
            .unwrap();
        store
            .save_memory("music", "Любит локальный плейлист")
            .unwrap();

        let found = store.search_memories("Rust", 10).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, rust);
        assert_eq!(store.list_memories(10).unwrap().len(), 2);

        assert!(store.delete_memory(rust).unwrap());
        assert!(!store.delete_memory(rust).unwrap());
        assert_eq!(store.list_memories(10).unwrap().len(), 1);
        cleanup(&path);
    }

    #[test]
    fn notes_crud() {
        let path = temp_db("notes");
        let store = MemoryStore::open(&path).unwrap();

        let id = store.add_note("Купить молоко").unwrap();
        assert_eq!(store.list_notes().unwrap()[0].id, id);
        assert!(store.complete_note(id).unwrap());
        assert!(store.list_notes().unwrap()[0].done);
        assert!(!store.complete_note(id).unwrap());
        assert!(store.delete_note(id).unwrap());
        assert!(store.list_notes().unwrap().is_empty());
        cleanup(&path);
    }

    #[test]
    fn timer_creation_and_atomic_claim() {
        let path = temp_db("timers");
        let store = MemoryStore::open(&path).unwrap();
        let now = Local::now();
        let reminder = store.set_timer(5, "проверка").unwrap();
        assert!(reminder.trigger_at_unix >= now.timestamp() + 4);

        let future = now.timestamp() + 10;
        let first = store.due_reminders(future).unwrap();
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].label, "проверка");
        assert!(store.due_reminders(future).unwrap().is_empty());
        assert!(store.list_reminders().unwrap().is_empty());
        cleanup(&path);
    }

    #[test]
    fn due_reminder_is_claimed_once_across_threads() {
        let path = temp_db("atomic");
        let store = MemoryStore::open(&path).unwrap();
        store.set_timer(1, "once").unwrap();
        let future = Local::now().timestamp() + 10;

        let a = store.clone();
        let b = store.clone();
        let first = std::thread::spawn(move || a.due_reminders(future).unwrap().len());
        let second = std::thread::spawn(move || b.due_reminders(future).unwrap().len());
        assert_eq!(
            first.join().unwrap() + second.join().unwrap(),
            1,
            "reminder must be claimed exactly once"
        );
        cleanup(&path);
    }

    #[test]
    fn resolves_hhmm_locally() {
        let now = Local
            .with_ymd_and_hms(2026, 1, 1, 12, 0, 0)
            .single()
            .unwrap();

        let later = resolve_local_time("12:30", now).unwrap();
        assert_eq!((later.day(), later.hour(), later.minute()), (1, 12, 30));

        let tomorrow = resolve_local_time("11:30", now).unwrap();
        assert_eq!(
            (tomorrow.month(), tomorrow.day(), tomorrow.hour()),
            (1, 2, 11)
        );

        let absolute = resolve_local_time("2026-01-02 09:15", now).unwrap();
        assert_eq!(
            (absolute.day(), absolute.hour(), absolute.minute()),
            (2, 9, 15)
        );
        assert!(resolve_local_time("потом", now).is_err());
    }
}

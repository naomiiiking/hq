//! Cards and profile runs in a local SQLite file.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Result, Row, params};

use crate::collector::{Pressure, System, Usage, now_ms};

pub const COLUMNS: usize = 3;

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS board_columns (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL
);
INSERT OR IGNORE INTO board_columns (id, name) VALUES (0, 'To do'), (1, 'Doing'), (2, 'Done');

-- AUTOINCREMENT stops a deleted card's id being reused by a card a run is not linked to.
CREATE TABLE IF NOT EXISTS cards (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    text       TEXT NOT NULL,
    column_id  INTEGER NOT NULL,
    position   INTEGER NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS card_tags (
    card_id INTEGER NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
    tag     TEXT NOT NULL,
    PRIMARY KEY (card_id, tag)
);

CREATE TABLE IF NOT EXISTS profile_runs (
    id          INTEGER PRIMARY KEY AUTOINCREMENT,
    name        TEXT NOT NULL,
    target      TEXT NOT NULL,
    is_group    INTEGER NOT NULL,
    model       TEXT NOT NULL DEFAULT '',
    card_id     INTEGER,
    started_at  INTEGER NOT NULL,
    ended_at    INTEGER,
    end_reason  TEXT NOT NULL DEFAULT '',
    notes       TEXT NOT NULL DEFAULT ''
);

CREATE TABLE IF NOT EXISTS profile_samples (
    run_id      INTEGER NOT NULL REFERENCES profile_runs(id) ON DELETE CASCADE,
    at          INTEGER NOT NULL,
    cpu         REAL,
    footprint   INTEGER,
    rss         INTEGER,
    read_bytes  INTEGER,
    write_bytes INTEGER
);
CREATE INDEX IF NOT EXISTS profile_samples_run ON profile_samples (run_id, at);

CREATE TABLE IF NOT EXISTS system_samples (
    run_id   INTEGER NOT NULL REFERENCES profile_runs(id) ON DELETE CASCADE,
    at       INTEGER NOT NULL,
    cpu      REAL,
    ram      INTEGER,
    gpu      REAL,
    swap     INTEGER,
    pressure INTEGER
);
CREATE INDEX IF NOT EXISTS system_samples_run ON system_samples (run_id, at);
";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub id: i64,
    pub text: String,
    pub column: usize,
    pub created: i64,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct NewRun {
    pub name: String,
    pub target: String,
    pub is_group: bool,
    pub model: String,
    pub card_id: Option<i64>,
}

#[derive(Clone, Debug)]
pub struct Run {
    pub id: i64,
    pub name: String,
    pub target: String,
    pub is_group: bool,
    pub model: String,
    pub card_id: Option<i64>,
    pub started: i64,
    /// `None` while the run is recording.
    pub ended: Option<i64>,
    pub end_reason: String,
    pub notes: String,
    pub summary: Summary,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    pub cpu_avg: Option<f64>,
    pub cpu_peak: Option<f64>,
    pub ram_peak: Option<u64>,
    pub rss_peak: Option<u64>,
    pub read: Option<u64>,
    pub written: Option<u64>,
    /// Last swap reading minus the first, so it can be negative.
    pub swap_growth: Option<i64>,
    pub system_cpu_avg: Option<f64>,
    pub system_ram_peak: Option<u64>,
    pub system_gpu_avg: Option<f64>,
    pub pressure_peak: Option<Pressure>,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Sample {
    /// Seconds since the run started.
    pub t: f64,
    pub cpu: Option<f64>,
    pub footprint: Option<f64>,
    pub rss: Option<f64>,
    pub read: Option<f64>,
    pub write: Option<f64>,
    pub system_cpu: Option<f64>,
    pub system_ram: Option<f64>,
    pub system_gpu: Option<f64>,
    pub system_swap: Option<f64>,
}

pub struct Store {
    db: Connection,
    path: PathBuf,
}

/// `~/Library/Application Support/hq/hq.sqlite3`, unless `HQ_DB` says otherwise.
pub fn default_path() -> PathBuf {
    if let Some(path) = std::env::var_os("HQ_DB") {
        return path.into();
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let data = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".local/share")
    };
    data.join("hq/hq.sqlite3")
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            // A failure here surfaces as a clearer error from the next line.
            let _ = std::fs::create_dir_all(parent);
        }
        let db = Connection::open(path)?;
        // The interface and the collector thread each hold a connection.
        db.busy_timeout(Duration::from_secs(2))?;
        db.pragma_update(None, "journal_mode", "WAL")?;
        db.pragma_update(None, "synchronous", "NORMAL")?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.execute_batch(SCHEMA)?;
        Ok(Self {
            db,
            path: path.to_owned(),
        })
    }

    pub fn reopen(&self) -> Result<Self> {
        Self::open(&self.path)
    }

    /// Closes runs left open by a crash or power cut, using their last sample.
    pub fn close_interrupted_runs(&self) -> Result<usize> {
        self.db.execute(
            "UPDATE profile_runs SET end_reason = 'interrupted', ended_at = COALESCE(
                 (SELECT MAX(at) FROM profile_samples WHERE run_id = profile_runs.id), started_at)
             WHERE ended_at IS NULL",
            [],
        )
    }

    pub fn column_names(&self) -> Result<[String; COLUMNS]> {
        let mut names = [const { String::new() }; COLUMNS];
        let mut query = self.db.prepare("SELECT id, name FROM board_columns")?;
        let rows = query.query_map([], |r| Ok((r.get::<_, usize>(0)?, r.get(1)?)))?;
        for row in rows {
            let (id, name) = row?;
            if let Some(slot) = names.get_mut(id) {
                *slot = name;
            }
        }
        Ok(names)
    }

    pub fn rename_column(&self, column: usize, name: &str) -> Result<()> {
        self.db.execute(
            "UPDATE board_columns SET name = ?2 WHERE id = ?1",
            params![column, name],
        )?;
        Ok(())
    }

    /// Every card, in board order within each column.
    pub fn cards(&self) -> Result<Vec<Card>> {
        let mut tags: HashMap<i64, Vec<String>> = HashMap::new();
        let mut query = self
            .db
            .prepare("SELECT card_id, tag FROM card_tags ORDER BY rowid")?;
        for row in query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))? {
            let (id, tag) = row?;
            tags.entry(id).or_default().push(tag);
        }
        self.db
            .prepare("SELECT id, text, column_id, created_at FROM cards ORDER BY column_id, position, id")?
            .query_map([], |r| {
                let id = r.get(0)?;
                Ok(Card {
                    id,
                    text: r.get(1)?,
                    column: r.get::<_, usize>(2)?.min(COLUMNS - 1),
                    created: r.get(3)?,
                    tags: tags.remove(&id).unwrap_or_default(),
                })
            })?
            .collect()
    }

    /// Adds an empty card at the end of a column.
    pub fn add_card(&self, column: usize) -> Result<Card> {
        let now = now_ms();
        self.db.execute(
            "INSERT INTO cards (text, column_id, position, created_at, updated_at)
             VALUES ('', ?1, (SELECT COALESCE(MAX(position) + 1, 0) FROM cards WHERE column_id = ?1), ?2, ?2)",
            params![column, now],
        )?;
        Ok(Card {
            id: self.db.last_insert_rowid(),
            text: String::new(),
            column,
            created: now,
            tags: Vec::new(),
        })
    }

    pub fn set_card_text(&self, id: i64, text: &str) -> Result<()> {
        self.db.execute(
            "UPDATE cards SET text = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, text, now_ms()],
        )?;
        Ok(())
    }

    pub fn set_card_tags(&mut self, id: i64, tags: &[String]) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM card_tags WHERE card_id = ?1", [id])?;
        add_tags(&tx, id, tags)?;
        tx.execute(
            "UPDATE cards SET updated_at = ?2 WHERE id = ?1",
            params![id, now_ms()],
        )?;
        tx.commit()
    }

    /// Moves a card, or puts back a deleted one, so that it ends up at `index`.
    pub fn place_card(&mut self, card: &Card, column: usize, index: usize) -> Result<()> {
        let now = now_ms();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO cards (id, text, column_id, position, created_at, updated_at)
             VALUES (?1, ?2, ?3, 0, ?4, ?5)
             ON CONFLICT (id) DO UPDATE SET column_id = ?3, updated_at = ?5",
            params![card.id, card.text, column, card.created, now],
        )?;
        // Deleting a card deleted its tags too.
        add_tags(&tx, card.id, &card.tags)?;
        let mut order: Vec<i64> = tx
            .prepare(
                "SELECT id FROM cards WHERE column_id = ?1 AND id <> ?2 ORDER BY position, id",
            )?
            .query_map(params![column, card.id], |r| r.get(0))?
            .collect::<Result<_>>()?;
        order.insert(index.min(order.len()), card.id);
        for (position, id) in order.iter().enumerate() {
            tx.execute(
                "UPDATE cards SET position = ?2 WHERE id = ?1",
                params![id, position],
            )?;
        }
        tx.commit()
    }

    pub fn delete_card(&self, id: i64) -> Result<()> {
        self.db.execute("DELETE FROM cards WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn start_run(&self, run: &NewRun, started: i64) -> Result<i64> {
        self.db.execute(
            "INSERT INTO profile_runs (name, target, is_group, model, card_id, started_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                run.name,
                run.target,
                run.is_group,
                run.model,
                run.card_id,
                started
            ],
        )?;
        Ok(self.db.last_insert_rowid())
    }

    pub fn finish_run(&self, id: i64, ended: i64, reason: &str) -> Result<()> {
        self.db.execute(
            "UPDATE profile_runs SET ended_at = ?2, end_reason = ?3 WHERE id = ?1 AND ended_at IS NULL",
            params![id, ended, reason],
        )?;
        Ok(())
    }

    pub fn update_run(&self, id: i64, name: &str, model: &str, notes: &str) -> Result<()> {
        self.db.execute(
            "UPDATE profile_runs SET name = ?2, model = ?3, notes = ?4 WHERE id = ?1",
            params![id, name, model, notes],
        )?;
        Ok(())
    }

    pub fn delete_run(&self, id: i64) -> Result<()> {
        self.db
            .execute("DELETE FROM profile_runs WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn add_sample(&mut self, run: i64, at: i64, usage: &Usage, system: &System) -> Result<()> {
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO profile_samples VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                run,
                at,
                usage.cpu,
                usage.footprint.map(|v| v as i64),
                usage.rss.map(|v| v as i64),
                usage.read_delta.map(|v| v as i64),
                usage.write_delta.map(|v| v as i64),
            ],
        )?;
        tx.execute(
            "INSERT INTO system_samples VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                run,
                at,
                system.cpu,
                system.memory.map(|m| m.used as i64),
                system.gpu.map(|g| g.percent),
                system.swap_used.map(|v| v as i64),
                system.pressure.map(Pressure::level),
            ],
        )?;
        tx.commit()
    }

    /// Finished runs, newest first.
    pub fn runs(&self) -> Result<Vec<Run>> {
        self.db
            .prepare(
                "SELECT r.id, r.name, r.target, r.is_group, r.model, r.card_id, r.started_at,
                        r.ended_at, r.end_reason, r.notes
                 FROM profile_runs r WHERE r.ended_at IS NOT NULL
                 ORDER BY r.started_at DESC, r.id DESC",
            )?
            .query_map([], |r| self.run_from(r))?
            .collect()
    }

    fn run_from(&self, r: &Row) -> Result<Run> {
        let id = r.get(0)?;
        Ok(Run {
            id,
            name: r.get(1)?,
            target: r.get(2)?,
            is_group: r.get(3)?,
            model: r.get(4)?,
            card_id: r.get(5)?,
            started: r.get(6)?,
            ended: r.get(7)?,
            end_reason: r.get(8)?,
            notes: r.get(9)?,
            summary: self.summary(id)?,
        })
    }

    pub fn summary(&self, run: i64) -> Result<Summary> {
        let bytes = |v: Option<i64>| v.map(|v| v as u64);
        let mut summary = self.db.query_row(
            "SELECT AVG(cpu), MAX(cpu), MAX(footprint), MAX(rss), SUM(read_bytes), SUM(write_bytes)
             FROM profile_samples WHERE run_id = ?1",
            [run],
            |r| {
                Ok(Summary {
                    cpu_avg: r.get(0)?,
                    cpu_peak: r.get(1)?,
                    ram_peak: bytes(r.get(2)?),
                    rss_peak: bytes(r.get(3)?),
                    read: bytes(r.get(4)?),
                    written: bytes(r.get(5)?),
                    ..Default::default()
                })
            },
        )?;
        self.db.query_row(
            "SELECT AVG(cpu), MAX(ram), AVG(gpu), MAX(pressure) FROM system_samples WHERE run_id = ?1",
            [run],
            |r| {
                summary.system_cpu_avg = r.get(0)?;
                summary.system_ram_peak = bytes(r.get(1)?);
                summary.system_gpu_avg = r.get(2)?;
                summary.pressure_peak = r.get::<_, Option<i64>>(3)?.and_then(Pressure::from_level);
                Ok(())
            },
        )?;
        let swap = |order: &str| -> Result<Option<i64>> {
            let sql = format!(
                "SELECT swap FROM system_samples WHERE run_id = ?1 AND swap IS NOT NULL ORDER BY at {order} LIMIT 1"
            );
            self.db.query_row(&sql, [run], |r| r.get(0)).optional()
        };
        if let (Some(first), Some(last)) = (swap("ASC")?, swap("DESC")?) {
            summary.swap_growth = Some(last - first);
        }
        Ok(summary)
    }

    pub fn samples(&self, run: &Run) -> Result<Vec<Sample>> {
        self.db
            .prepare(
                "SELECT p.at, p.cpu, p.footprint, p.rss, p.read_bytes, p.write_bytes,
                        s.cpu, s.ram, s.gpu, s.swap
                 FROM profile_samples p JOIN system_samples s ON s.run_id = p.run_id AND s.at = p.at
                 WHERE p.run_id = ?1 ORDER BY p.at",
            )?
            .query_map([run.id], |r| {
                Ok(Sample {
                    t: (r.get::<_, i64>(0)? - run.started) as f64 / 1000.0,
                    cpu: r.get(1)?,
                    footprint: r.get(2)?,
                    rss: r.get(3)?,
                    read: r.get(4)?,
                    write: r.get(5)?,
                    system_cpu: r.get(6)?,
                    system_ram: r.get(7)?,
                    system_gpu: r.get(8)?,
                    system_swap: r.get(9)?,
                })
            })?
            .collect()
    }
}

fn add_tags(db: &Connection, card: i64, tags: &[String]) -> Result<()> {
    for tag in tags {
        db.execute(
            "INSERT OR IGNORE INTO card_tags (card_id, tag) VALUES (?1, ?2)",
            params![card, tag],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> (tempfile::TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("sub/test.sqlite3")).unwrap();
        (dir, store)
    }

    fn order(store: &Store, column: usize) -> Vec<String> {
        let cards = store.cards().unwrap();
        let texts = cards.into_iter().filter(|c| c.column == column);
        texts.map(|c| c.text).collect()
    }

    fn add(store: &Store, column: usize, text: &str) -> Card {
        let mut card = store.add_card(column).unwrap();
        store.set_card_text(card.id, text).unwrap();
        card.text = text.into();
        card
    }

    #[test]
    fn cards_move_and_survive_reopening() {
        let (_dir, mut store) = temp();
        let a = add(&store, 0, "a");
        let b = add(&store, 0, "b");
        add(&store, 0, "c");
        store.place_card(&a, 0, 2).unwrap();
        assert_eq!(order(&store, 0), ["b", "c", "a"]);
        store.place_card(&b, 2, 0).unwrap();
        store.rename_column(2, "Shipped").unwrap();
        let again = store.reopen().unwrap();
        assert_eq!(order(&again, 0), ["c", "a"]);
        assert_eq!(order(&again, 2), ["b"]);
        assert_eq!(again.column_names().unwrap()[2], "Shipped");
    }

    #[test]
    fn deleted_card_returns_with_the_same_id_and_place() {
        let (_dir, mut store) = temp();
        add(&store, 1, "a");
        let b = add(&store, 1, "b");
        add(&store, 1, "c");
        store.delete_card(b.id).unwrap();
        assert_eq!(order(&store, 1), ["a", "c"]);
        store.place_card(&b, 1, 1).unwrap();
        assert_eq!(order(&store, 1), ["a", "b", "c"]);
        assert_eq!(store.cards().unwrap()[1].id, b.id);
    }

    #[test]
    fn tags_follow_a_card_through_moves_and_undo() {
        let (_dir, mut store) = temp();
        let mut card = add(&store, 0, "a");
        card.tags = vec!["ui".into(), "bug".into()];
        store.set_card_tags(card.id, &card.tags).unwrap();
        store.place_card(&card, 1, 0).unwrap();
        assert_eq!(store.cards().unwrap()[0].tags, ["ui", "bug"]);
        store.delete_card(card.id).unwrap();
        store.place_card(&card, 1, 0).unwrap();
        assert_eq!(
            store.reopen().unwrap().cards().unwrap()[0].tags,
            ["ui", "bug"]
        );
        store.set_card_tags(card.id, &["bug".into()]).unwrap();
        assert_eq!(store.cards().unwrap()[0].tags, ["bug"]);
    }

    fn system(swap: u64, pressure: Pressure) -> System {
        System {
            cpu: Some(50.0),
            cores: vec![],
            memory: None,
            swap_used: Some(swap),
            pressure: Some(pressure),
            gpu: None,
            read_rate: None,
            write_rate: None,
            space: None,
            sensors: Default::default(),
        }
    }

    #[test]
    fn summary_covers_the_run() {
        let (_dir, mut store) = temp();
        let new = NewRun {
            name: "r".into(),
            ..Default::default()
        };
        let id = store.start_run(&new, 1000).unwrap();
        assert!(store.runs().unwrap().is_empty(), "still recording");
        for (i, cpu) in [100.0, 300.0].into_iter().enumerate() {
            let usage = Usage {
                cpu: Some(cpu),
                footprint: Some(10 * (i as u64 + 1)),
                read_delta: Some(5),
                ..Default::default()
            };
            let swap = 500 - 100 * i as u64;
            let at = 1000 + 1000 * i as i64;
            store
                .add_sample(id, at, &usage, &system(swap, Pressure::Warning))
                .unwrap();
        }
        store.finish_run(id, 3000, "stopped").unwrap();
        let run = store.runs().unwrap().remove(0);
        let s = run.summary;
        assert_eq!((s.cpu_avg, s.cpu_peak), (Some(200.0), Some(300.0)));
        assert_eq!((s.ram_peak, s.read, s.written), (Some(20), Some(10), None));
        assert_eq!(s.swap_growth, Some(-100));
        assert_eq!(s.pressure_peak, Some(Pressure::Warning));
        assert_eq!(s.system_gpu_avg, None);
        assert_eq!(store.samples(&run).unwrap()[1].t, 1.0);

        store.delete_run(id).unwrap();
        assert_eq!(store.summary(id).unwrap(), Summary::default());
    }

    #[test]
    fn interrupted_run_ends_at_its_last_sample() {
        let (_dir, mut store) = temp();
        let id = store.start_run(&NewRun::default(), 1000).unwrap();
        store
            .add_sample(id, 5000, &Usage::default(), &system(0, Pressure::Normal))
            .unwrap();
        assert_eq!(store.close_interrupted_runs().unwrap(), 1);
        let run = store.runs().unwrap().remove(0);
        assert_eq!(run.ended, Some(5000));
        assert_eq!(run.end_reason, "interrupted");
    }
}

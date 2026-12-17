//! The achievements each player has unlocked, kept in an SQLite database
//! next to the config file, so they last from one run to the next.
//!
//! The schema is built by [`MIGRATIONS`], in order: the database's
//! `user_version` counts those already applied, so a newer runtime brings an
//! older file up to date and keeps what is in it. Add a migration to change
//! the schema; never edit one that has shipped.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, params};

/// The file's name, in the data directory.
pub const FILE_NAME: &str = "achievements.db";

/// The schema, one step at a time.
const MIGRATIONS: &[&str] = &[
    // 1: an unlock per title, player and achievement. A XUID is a u64,
    // kept as SQLite's i64 by its bits; the time is in Unix seconds.
    "CREATE TABLE unlocked_achievements (
        title_id       INTEGER NOT NULL,
        xuid           INTEGER NOT NULL,
        achievement_id INTEGER NOT NULL,
        unlocked_at    INTEGER NOT NULL,
        PRIMARY KEY (title_id, xuid, achievement_id)
    ) WITHOUT ROWID;",
];

pub struct Database {
    /// The game's threads share the one connection.
    connection: Mutex<Connection>,
}

fn sql_error(what: &str, err: rusqlite::Error) -> io::Error {
    io::Error::other(format!("achievements database: {what}: {err}"))
}

impl Database {
    /// Opens the database at `path`, making it if there is none, and brings
    /// its schema up to date.
    pub fn open(path: &Path) -> io::Result<Database> {
        let connection = Connection::open(path)
            .map_err(|err| sql_error(&format!("opening {}", path.display()), err))?;
        Database::with_connection(connection)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> io::Result<Database> {
        let connection =
            Connection::open_in_memory().map_err(|err| sql_error("opening in memory", err))?;
        Database::with_connection(connection)
    }

    fn with_connection(mut connection: Connection) -> io::Result<Database> {
        migrate(&mut connection)?;
        Ok(Database {
            connection: Mutex::new(connection),
        })
    }

    /// The achievements player `xuid` has unlocked in title `title_id`, by
    /// ID, with when each was, in Unix seconds.
    pub fn unlocked(&self, title_id: u32, xuid: u64) -> io::Result<HashMap<u16, u64>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection
            .prepare_cached(
                "SELECT achievement_id, unlocked_at FROM unlocked_achievements
                 WHERE title_id = ?1 AND xuid = ?2",
            )
            .map_err(|err| sql_error("reading unlocks", err))?;
        let rows = statement
            .query_map(params![title_id, xuid as i64], |row| {
                Ok((row.get::<_, u16>(0)?, row.get::<_, i64>(1)?.max(0) as u64))
            })
            .map_err(|err| sql_error("reading unlocks", err))?;
        rows.collect::<Result<_, _>>()
            .map_err(|err| sql_error("reading unlocks", err))
    }

    #[allow(dead_code, reason = "for the unlock message, in the next step")]
    /// Records that player `xuid` unlocked achievement `achievement_id` of
    /// title `title_id` at `unlocked_at` (Unix seconds). Returns false if
    /// they already had it, which keeps its first time.
    pub fn unlock(
        &self,
        title_id: u32,
        xuid: u64,
        achievement_id: u16,
        unlocked_at: u64,
    ) -> io::Result<bool> {
        let connection = self.connection.lock().unwrap();
        let changed = connection
            .prepare_cached(
                "INSERT OR IGNORE INTO unlocked_achievements
                 (title_id, xuid, achievement_id, unlocked_at) VALUES (?1, ?2, ?3, ?4)",
            )
            .and_then(|mut statement| {
                statement.execute(params![
                    title_id,
                    xuid as i64,
                    achievement_id,
                    unlocked_at as i64
                ])
            })
            .map_err(|err| sql_error("recording an unlock", err))?;
        Ok(changed == 1)
    }
}

/// Applies the migrations the database has not had yet, all in one
/// transaction.
fn migrate(connection: &mut Connection) -> io::Result<()> {
    let applied: i64 = connection
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(|err| sql_error("reading the schema version", err))?;
    let applied = applied.max(0) as usize;
    if applied > MIGRATIONS.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "achievements database: its schema is version {applied}, newer than this \
                 runtime's {}",
                MIGRATIONS.len()
            ),
        ));
    }
    let transaction = connection
        .transaction()
        .map_err(|err| sql_error("starting the migration", err))?;
    for (i, migration) in MIGRATIONS.iter().enumerate().skip(applied) {
        transaction
            .execute_batch(migration)
            .map_err(|err| sql_error(&format!("migration {}", i + 1), err))?;
    }
    transaction
        .pragma_update(None, "user_version", MIGRATIONS.len() as i64)
        .map_err(|err| sql_error("setting the schema version", err))?;
    transaction
        .commit()
        .map_err(|err| sql_error("committing the migration", err))
}

/// The current time, in Unix seconds.
#[allow(dead_code, reason = "for the unlock message, in the next step")]
pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

static DATABASE: OnceLock<Database> = OnceLock::new();

/// Opens the database in `data_dir`, for [`get`], and returns its path.
pub fn open(data_dir: &Path) -> io::Result<std::path::PathBuf> {
    let path = data_dir.join(FILE_NAME);
    let database = Database::open(&path)?;
    DATABASE
        .set(database)
        .map_err(|_| io::Error::other("the achievements database is already open"))?;
    Ok(path)
}

/// The database, once open.
pub fn get() -> &'static Database {
    DATABASE
        .get()
        .expect("the achievements database has not been opened")
}

#[cfg(test)]
mod tests {
    use super::*;

    const TITLE: u32 = 0x5451_07D1;
    /// With its top bit set, as the runtime's is: it must survive i64.
    const XUID: u64 = 0xB13E_BABE_BABE_BABE;

    #[test]
    fn unlocks_are_kept_once_per_player() {
        let db = Database::open_in_memory().unwrap();
        assert!(db.unlocked(TITLE, XUID).unwrap().is_empty());

        assert!(db.unlock(TITLE, XUID, 1, 1_000).unwrap());
        // Again: already unlocked, and the first time stays.
        assert!(!db.unlock(TITLE, XUID, 1, 2_000).unwrap());
        assert!(db.unlock(TITLE, XUID, 4, 3_000).unwrap());
        // Another player, and another title, have their own.
        assert!(db.unlock(TITLE, 1, 1, 4_000).unwrap());
        assert!(db.unlock(TITLE + 1, XUID, 2, 5_000).unwrap());

        assert_eq!(
            db.unlocked(TITLE, XUID).unwrap(),
            HashMap::from([(1, 1_000), (4, 3_000)])
        );
    }

    #[test]
    fn a_file_keeps_its_unlocks_and_refuses_a_newer_schema() {
        let dir = std::env::temp_dir().join(format!("saints-recomp-db-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE_NAME);
        let _ = std::fs::remove_file(&path);

        Database::open(&path)
            .unwrap()
            .unlock(TITLE, XUID, 7, 42)
            .unwrap();
        // Opened again, nothing to migrate, and the unlock is still there.
        let db = Database::open(&path).unwrap();
        assert_eq!(db.unlocked(TITLE, XUID).unwrap(), HashMap::from([(7, 42)]));
        drop(db);

        let newer = Connection::open(&path).unwrap();
        newer
            .pragma_update(None, "user_version", MIGRATIONS.len() as i64 + 1)
            .unwrap();
        drop(newer);
        assert!(Database::open(&path).is_err());

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

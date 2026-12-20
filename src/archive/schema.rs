use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};
use tempfile::{Builder, TempPath};

use super::{check_owner, read_only, read_write};
use crate::parent;

const APPLICATION_ID: i32 = i32::from_be_bytes(*b"YMST");
const SCHEMA_V1: &str = include_str!("../schema.sql");
// Each entry upgrades one released schema, starting with v1 -> v2.
const RELEASE_UPGRADES: &[&str] = &[];
pub const SCHEMA_VERSION: i32 = 1 + RELEASE_UPGRADES.len() as i32;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Version {
    Empty,
    LegacyV4,
    Release(i32),
}

impl Version {
    pub(super) fn needs_upgrade(self) -> bool {
        match self {
            Self::Empty => false,
            Self::LegacyV4 => true,
            Self::Release(version) => version < SCHEMA_VERSION,
        }
    }
}

pub(super) fn version(db: &Connection) -> Result<Version> {
    let application: i32 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: i32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if application == APPLICATION_ID {
        ensure!(
            (1..=SCHEMA_VERSION).contains(&version),
            "Версия архива v{version} не поддерживается (поддержка до v{SCHEMA_VERSION})"
        );
        return Ok(Version::Release(version));
    }
    ensure!(
        application == 0 && version == 0,
        "Файл содержит другую базу данных"
    );
    let has_meta: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='meta')",
        [],
        |row| row.get(0),
    )?;
    if has_meta {
        let legacy: Option<String> = db
            .query_row(
                "SELECT value FROM meta WHERE key='schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        ensure!(
            legacy.as_deref() == Some("4"),
            "Неизвестная дорелизная версия архива"
        );
        return Ok(Version::LegacyV4);
    }
    let empty: bool = db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)",
        [],
        |row| row.get(0),
    )?;
    ensure!(empty, "Файл содержит другую базу данных");
    Ok(Version::Empty)
}

pub(crate) fn check_readable(db: &Connection) -> Result<()> {
    match version(db)? {
        Version::LegacyV4 => Ok(()),
        Version::Release(version) if version == SCHEMA_VERSION => Ok(()),
        Version::Release(version) => bail!("Архив v{version} нужно обновить до v{SCHEMA_VERSION}"),
        Version::Empty => bail!("Файл архива пуст"),
    }
}

fn release_steps(db: &Transaction, from: i32) -> Result<()> {
    for (offset, sql) in RELEASE_UPGRADES
        .iter()
        .skip((from - 1) as usize)
        .enumerate()
    {
        let previous = from + offset as i32;
        db.execute_batch(sql)
            .with_context(|| format!("Миграция v{previous} → v{}", previous + 1))?;
    }
    db.pragma_update(None, "application_id", APPLICATION_ID)?;
    db.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

pub(super) fn create(db: &Transaction) -> Result<()> {
    db.execute_batch(SCHEMA_V1)?;
    release_steps(db, 1)
}

fn check_legacy_layout(db: &Connection) -> Result<()> {
    let reference = Connection::open_in_memory()?;
    reference.execute_batch(SCHEMA_V1)?;
    let layout = |connection: &Connection| -> Result<_> {
        let mut query = connection.prepare(
            "SELECT s.name, c.name, upper(c.type), c.[notnull], c.dflt_value, c.pk, c.hidden
             FROM sqlite_schema s JOIN pragma_table_xinfo(s.name, 'main') c
             WHERE s.type='table' AND substr(s.name, 1, 7) != 'sqlite_'
             ORDER BY s.name, c.cid",
        )?;
        Ok(query
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, i64>(6)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    };
    ensure!(
        layout(db)? == layout(&reference)?,
        "Структура дорелизного архива v4 не совпадает с ожидаемой"
    );
    let meta_triggers: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND tbl_name='meta' COLLATE NOCASE)",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        !meta_triggers,
        "Триггер на таблице meta мешает безопасно заменить маркер дорелизной схемы"
    );
    Ok(())
}

fn check_integrity(db: &Connection) -> Result<()> {
    let result: String = db.pragma_query_value(None, "quick_check", |row| row.get(0))?;
    ensure!(
        result == "ok",
        "Проверка целостности архива SQLite завершилась ошибкой: {result}"
    );
    Ok(())
}

fn upgrade(db: &Transaction, version: Version) -> Result<()> {
    let from = match version {
        Version::LegacyV4 => {
            check_legacy_layout(db)?;
            db.execute_batch(
                "CREATE INDEX IF NOT EXISTS history_entries_by_track_date
                 ON history_entries (track_id, date);
                 DELETE FROM meta WHERE key='schema_version';",
            )?;
            1
        }
        Version::Release(version) => version,
        Version::Empty => bail!("Файл архива пуст"),
    };
    release_steps(db, from)?;
    check_integrity(db)
}

fn snapshot(source: &Connection, dir: &Path, prefix: &str) -> Result<TempPath> {
    let file = Builder::new()
        .prefix(prefix)
        .suffix(".sqlite3")
        .tempfile_in(dir)?
        .into_temp_path();
    let mut copy = read_write(&file, false)?;
    {
        let backup = Backup::new(source, &mut copy)?;
        ensure!(
            matches!(backup.step(-1)?, StepResult::Done),
            "SQLite не завершила резервное копирование"
        );
    }
    // The returned path must be safe to publish without a separate WAL file.
    let journal_mode: String =
        copy.query_row("PRAGMA journal_mode=DELETE", [], |row| row.get(0))?;
    ensure!(
        journal_mode.eq_ignore_ascii_case("delete"),
        "Не удалось завершить журнал резервной копии"
    );
    check_integrity(&copy)?;
    Ok(file)
}

pub(super) fn migrate_open(
    db: &mut Connection,
    path: &Path,
    account: Option<&str>,
) -> Result<Option<PathBuf>> {
    if !version(db)?.needs_upgrade() {
        return Ok(None);
    }
    // Recheck once SQLite has suspended other writers. The read-only connection
    // backs up exactly the pre-migration state while the write lock is held.
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let original_version = version(&tx)?;
    if !original_version.needs_upgrade() {
        return Ok(None);
    }
    if let Some(account) = account {
        check_owner(&tx, account)?;
    }
    let backup = upgrade_with_backup(&tx, path, original_version)?;
    tx.commit().with_context(|| {
        format!(
            "Обновление архива не завершилось. Резервная копия {}",
            backup.display()
        )
    })?;
    Ok(Some(backup))
}

pub(super) fn upgrade_with_backup(
    tx: &Transaction,
    path: &Path,
    original_version: Version,
) -> Result<PathBuf> {
    let source = read_only(path)?;
    let copy = snapshot(&source, parent(path), "history-before-migration-")?;
    drop(source);
    let backup = copy.keep()?;
    upgrade(tx, original_version).with_context(|| {
        format!(
            "Обновление архива не завершилось. Резервная копия {}",
            backup.display()
        )
    })?;
    Ok(backup)
}

/// Upgrade an existing archive in a transaction. Returns the path of its
/// pre-migration backup, or `None` when the archive is already current.
pub fn migrate_archive(path: impl AsRef<Path>) -> Result<Option<PathBuf>> {
    let path = path.as_ref();
    let existing = version(&read_only(path)?)?;
    ensure!(existing != Version::Empty, "Файл архива пуст");
    if !existing.needs_upgrade() {
        return Ok(None);
    }
    let mut db = read_write(path, false)?;
    migrate_open(&mut db, path, None)
}

pub(super) fn prepare_import(source: &Path, dir: &Path) -> Result<TempPath> {
    let source = read_only(source)?;
    ensure!(version(&source)? != Version::Empty, "Файл архива пуст");
    let file = snapshot(&source, dir, "history-import-")?;
    drop(source);
    {
        let mut copy = read_write(&file, false)?;
        let tx = copy.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let original_version = version(&tx)?;
        if original_version.needs_upgrade() {
            upgrade(&tx, original_version)?;
        }
        check_readable(&tx)?;
        tx.commit()?;
    }
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AppPaths, MetricsOptions, compute_metrics};

    fn legacy(path: &Path) -> Result<Connection> {
        let db = read_write(path, true)?;
        db.execute_batch(SCHEMA_V1)?;
        db.execute_batch(
            "DROP INDEX history_entries_by_track_date;
             CREATE VIEW history AS SELECT id FROM history_entries;
             INSERT INTO meta VALUES ('schema_version', '4'), ('account_uid', '42');
             INSERT INTO tracks VALUES ('27', 'Track', 120000);
             INSERT INTO history_entries VALUES
                 ('first-play', '2026-12-12', '27', '27', NULL, NULL, '2026-12-12T01:00:00+00:00');",
        )?;
        Ok(db)
    }

    #[test]
    fn legacy_migration_keeps_metrics_and_backup() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = dir.path().join("history.sqlite3");
        drop(legacy(&path)?);
        let original = compute_metrics(&path, MetricsOptions::default())?;
        let backup = migrate_archive(&path)?.context("Резервная копия отсутствует")?;
        assert!(migrate_archive(&path)?.is_none());
        let migrated = read_only(&path)?;
        assert!(version(&migrated)? == Version::Release(1));
        let id: String =
            migrated.query_row("SELECT id FROM history_entries", [], |row| row.get(0))?;
        assert_eq!(id, "first-play");
        let view_id: String = migrated.query_row("SELECT id FROM history", [], |row| row.get(0))?;
        assert_eq!(view_id, id);
        assert_eq!(compute_metrics(&path, MetricsOptions::default())?, original);
        assert_eq!(
            compute_metrics(&backup, MetricsOptions::default())?,
            original
        );
        assert!(version(&read_only(&backup)?)? == Version::LegacyV4);
        Ok(())
    }

    #[test]
    fn import_copies_committed_wal_and_keeps_source() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = dir.path().join("legacy.sqlite3");
        let source = legacy(&path)?;
        source.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()))?;
        source.pragma_update(None, "wal_autocheckpoint", 0)?;
        source.execute(
            "INSERT INTO history_entries VALUES
             ('second-play', '2026-12-13', '27', '27', NULL, NULL, '2026-12-13T01:00:00+00:00')",
            [],
        )?;
        let app = AppPaths::new(dir.path());
        app.import_history(&path)?;
        assert!(app.import_history(&path).is_err());
        assert!(version(&source)? == Version::LegacyV4);
        let installed = read_only(&app.archive())?;
        assert!(version(&installed)? == Version::Release(1));
        let count: usize =
            installed.query_row("SELECT count(*) FROM history_entries", [], |row| row.get(0))?;
        assert_eq!(count, 2);
        Ok(())
    }

    #[test]
    fn interrupted_upgrade_rolls_back_marker_and_index() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = dir.path().join("legacy.sqlite3");
        let mut db = legacy(&path)?;
        {
            let tx = db.transaction()?;
            upgrade(&tx, Version::LegacyV4)?;
            assert!(version(&tx)? == Version::Release(1));
        }
        assert!(version(&db)? == Version::LegacyV4);
        let has_index: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='history_entries_by_track_date')",
            [],
            |row| row.get(0),
        )?;
        assert!(!has_index);
        assert!(migrate_archive(&path)?.is_some());
        Ok(())
    }

    #[test]
    fn concurrent_migrations_publish_one_backup() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = dir.path().join("legacy.sqlite3");
        drop(legacy(&path)?);
        let start = std::sync::Barrier::new(2);
        let backups = std::thread::scope(|scope| -> Result<_> {
            let migrate = || {
                start.wait();
                migrate_archive(&path)
            };
            let left = scope.spawn(migrate);
            let right = scope.spawn(migrate);
            Ok([left.join().unwrap()?, right.join().unwrap()?])
        })?;
        assert_eq!(backups.iter().flatten().count(), 1);
        assert!(version(&read_only(&path)?)? == Version::Release(1));
        Ok(())
    }

    #[test]
    fn rejects_incompatible_legacy_and_foreign_databases() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let path = dir.path().join("legacy.sqlite3");
        let db = legacy(&path)?;
        db.execute_batch("ALTER TABLE tracks ADD COLUMN unexpected TEXT;")?;
        assert!(migrate_archive(&path).is_err());
        assert!(version(&db)? == Version::LegacyV4);
        let app = AppPaths::new(dir.path());
        assert!(app.import_history(&path).is_err());
        assert!(!app.archive().exists());
        db.pragma_update(None, "application_id", 42)?;
        db.pragma_update(None, "user_version", 1)?;
        assert!(migrate_archive(&path).is_err());
        Ok(())
    }
}

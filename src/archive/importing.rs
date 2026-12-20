use std::path::Path;

use anyhow::{Context, Result, ensure};
use rusqlite::TransactionBehavior;

use super::{owner_uid, read_only, read_write, schema};
use crate::{coordination, parent};

const MERGE_RELATED: &str = include_str!("merge_related.sql");

pub(crate) fn import_history(source: &Path, destination: &Path, merge: bool) -> Result<usize> {
    let (destination, lock) = coordination::open_collection_lock(destination)?;
    lock.lock().context("Не удалось заблокировать архив")?;
    let exists = destination.try_exists()?;
    ensure!(
        merge || !exists,
        "Архив уже существует: {}",
        destination.display()
    );

    let source_path = source
        .canonicalize()
        .with_context(|| format!("Не удалось найти выбранный архив {}", source.display()))?;
    if source_path == destination {
        schema::check_readable(&read_only(&destination)?)?;
        return Ok(0);
    }

    let prepared = schema::prepare_import(&source_path, parent(&destination))?;
    if exists {
        return merge_archive(&destination, &prepared);
    }

    let added =
        read_only(&prepared)?
            .query_row("SELECT count(*) FROM history_entries", [], |row| row.get(0))?;
    prepared.persist_noclobber(&destination).with_context(|| {
        format!(
            "Не удалось сохранить импортированный архив {}",
            destination.display()
        )
    })?;
    Ok(added)
}

fn merge_archive(destination: &Path, prepared: &Path) -> Result<usize> {
    let account = owner_uid(&read_only(prepared)?)?
        .filter(|uid| !uid.trim().is_empty())
        .context("В выбранном архиве не указан аккаунт Яндекс Музыки")?;
    let mut db = read_write(destination, false)?;
    let path = prepared
        .to_str()
        .context("Путь к копии архива не в UTF-8")?;
    db.execute("ATTACH DATABASE ?1 AS imported", [path])?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let original_version = schema::version(&tx)?;
    if original_version == schema::Version::Empty {
        schema::create(&tx)?;
        tx.execute("INSERT INTO meta VALUES ('account_uid', ?)", [&account])?;
    } else {
        let current_account = owner_uid(&tx)?
            .filter(|uid| !uid.trim().is_empty())
            .context("В текущем архиве не указан аккаунт Яндекс Музыки")?;
        ensure!(
            current_account == account,
            "Архивы принадлежат разным аккаунтам Яндекс Музыки"
        );
        if original_version.needs_upgrade() {
            schema::upgrade_with_backup(&tx, destination, original_version)?;
        }
    }
    schema::check_readable(&tx)?;

    let added = tx.execute(
        "INSERT INTO main.history_entries (id, date, track_key, track_id, album_id, context_id, first_seen_at)
         SELECT id, date, track_key, track_id, album_id, context_id, first_seen_at
         FROM imported.history_entries WHERE true ON CONFLICT(id) DO NOTHING",
        [],
    )?;
    tx.execute_batch(MERGE_RELATED)?;
    tx.commit()?;
    Ok(added)
}

#[cfg(test)]
mod tests {
    use std::{sync::Barrier, thread, time::Duration};

    use rusqlite::{Connection, params};

    use super::*;
    use crate::{AppPaths, archive::history_uuid};

    fn archive(path: &Path, owner: &str) -> Result<Connection> {
        let mut db = read_write(path, true)?;
        let tx = db.transaction()?;
        schema::create(&tx)?;
        tx.execute("INSERT INTO meta VALUES ('account_uid', ?)", [owner])?;
        tx.commit()?;
        Ok(db)
    }

    fn play(db: &Connection, date: &str, ordinal: usize, context: &str) -> Result<String> {
        let id = history_uuid(date, "27", Some("7"), ordinal);
        db.execute(
            "INSERT INTO history_entries VALUES (?1, ?2, '27:7', '27', '7', ?3, '2026-12-15T12:00:00+00:00')",
            params![id, date, context],
        )?;
        Ok(id)
    }

    #[test]
    fn import_keeps_distinct_repeats_and_merges_catalog_and_snapshots() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let app = AppPaths::new(dir.path());
        let source_path = dir.path().join("source.sqlite3");
        let source = archive(&source_path, "42")?;
        source.execute_batch(
            "PRAGMA application_id=0; PRAGMA user_version=0;
             INSERT INTO meta VALUES ('schema_version', '4'), ('last_collected_at', 'old');
             INSERT INTO contexts VALUES ('old', 'album', '7', NULL, NULL, NULL);
             INSERT INTO tracks VALUES ('27:7', 'Imported name', 60000);
             INSERT INTO artists VALUES ('12', 'An artist');
             INSERT INTO albums VALUES ('7', 'An album', 2025, NULL, NULL);
             INSERT INTO album_artists VALUES ('7', '12');
             INSERT INTO track_artists VALUES ('27:7', '12');
             INSERT INTO track_albums VALUES ('27:7', '7');
             INSERT INTO album_genres VALUES ('7', 'rock');
             INSERT INTO day_snapshots VALUES ('2026-12-11', '2026-12-11T03:00:00+00:00'),
                 ('2026-12-12', '2026-12-12T03:00:00+00:00');
             INSERT INTO snapshot_groups VALUES ('2026-12-11', 0, 'old'), ('2026-12-12', 0, 'old');
             INSERT INTO snapshot_tracks VALUES ('2026-12-11', 0, 0, '27', '7'), ('2026-12-12', 0, 0, '27', '7');",
        )?;
        let duplicate = play(&source, "2026-12-11", 1, "old")?;
        play(&source, "2026-12-11", 2, "old")?;
        play(&source, "2026-12-12", 1, "old")?;

        let current = archive(&app.archive(), "42")?;
        current.execute_batch(
            "INSERT INTO meta VALUES ('last_collected_at', 'recent');
             INSERT INTO contexts VALUES ('live', 'radio', NULL, NULL, NULL, NULL);
             INSERT INTO tracks VALUES ('27:7', 'Current name', NULL);
             INSERT INTO day_snapshots VALUES ('2026-12-11', '2026-12-11T04:00:00+00:00'),
                 ('2026-12-12', '2026-12-12T02:00:00+00:00');
             INSERT INTO snapshot_groups VALUES ('2026-12-11', 0, 'live'), ('2026-12-12', 1, 'live');
             INSERT INTO snapshot_tracks VALUES ('2026-12-12', 1, 0, '99', NULL);",
        )?;
        assert_eq!(play(&current, "2026-12-11", 1, "live")?, duplicate);
        assert_eq!(app.import_or_merge_history(&source_path)?, 2);
        assert_eq!(app.import_or_merge_history(&source_path)?, 0);
        assert_eq!(app.import_or_merge_history(app.archive())?, 0);

        assert!(schema::version(&source)? == schema::Version::LegacyV4);
        assert_eq!(
            current.query_row("SELECT count(*) FROM history_entries", [], |row| row
                .get::<_, usize>(0))?,
            3
        );
        let kept: String = current.query_row(
            "SELECT context_id FROM history_entries WHERE id=?",
            [&duplicate],
            |row| row.get(0),
        )?;
        assert_eq!(kept, "live");
        let track: (String, i64) = current.query_row(
            "SELECT title, duration_ms FROM tracks WHERE id='27:7'",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(track, ("Current name".into(), 60000));
        let genre: String = current.query_row(
            "SELECT genre FROM album_genres WHERE album_id='7'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(genre, "rock");
        let groups: String = current.query_row(
            "SELECT group_concat(context_id ORDER BY date) FROM snapshot_groups",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(groups, "live,old");
        let tracks: String = current.query_row(
            "SELECT group_concat(track_id ORDER BY date) FROM snapshot_tracks",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(tracks, "27");
        let last: String = current.query_row(
            "SELECT value FROM meta WHERE key='last_collected_at'",
            [],
            |row| row.get(0),
        )?;
        assert_eq!(last, "recent");
        Ok(())
    }

    #[test]
    fn import_rechecks_destination_under_the_collection_lock() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let app = AppPaths::new(dir.path().join("installed"));
        let source = dir.path().join("source.sqlite3");
        play(&archive(&source, "42")?, "2026-12-11", 1, "old")?;
        play(&read_write(&source, false)?, "2026-12-11", 2, "old")?;
        let started = Barrier::new(2);
        thread::scope(|scope| -> Result<()> {
            let (destination, collector) = coordination::open_collection_lock(&app.archive())?;
            collector.lock()?;
            let importing = scope.spawn(|| {
                started.wait();
                app.import_or_merge_history(&source)
            });
            started.wait();
            thread::sleep(Duration::from_millis(50));
            assert!(!importing.is_finished());
            play(&archive(&destination, "42")?, "2026-12-11", 1, "new")?;
            drop(collector);
            assert_eq!(importing.join().unwrap()?, 1);
            Ok(())
        })
    }

    #[test]
    fn import_checks_account_and_rolls_back_a_failed_merge() -> Result<()> {
        let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let app = AppPaths::new(dir.path());
        let source_path = dir.path().join("source.sqlite3");
        let source = archive(&source_path, "42")?;
        play(&source, "2026-12-11", 1, "old")?;
        source.execute("INSERT INTO tracks VALUES ('27:7', 'Track', 60000)", [])?;
        let current = archive(&app.archive(), "99")?;
        assert!(
            app.import_or_merge_history(&source_path)
                .unwrap_err()
                .to_string()
                .contains("разным аккаунтам")
        );
        current.execute("DELETE FROM meta WHERE key='account_uid'", [])?;
        assert!(
            app.import_or_merge_history(&source_path)
                .unwrap_err()
                .to_string()
                .contains("не указан аккаунт")
        );
        current.execute_batch(
            "INSERT INTO meta VALUES ('account_uid', '42');
             CREATE TRIGGER reject_track BEFORE INSERT ON tracks BEGIN SELECT RAISE(ABORT, 'fixture failure'); END;",
        )?;
        assert!(app.import_or_merge_history(&source_path).is_err());
        assert_eq!(
            current.query_row("SELECT count(*) FROM history_entries", [], |row| row
                .get::<_, usize>(0))?,
            0
        );
        current.execute_batch("DROP TRIGGER reject_track")?;
        assert_eq!(app.import_or_merge_history(&source_path)?, 1);
        Ok(())
    }
}

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior, params,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{Album, Artist, History, Track, WavePreset};
use crate::parent;

mod importing;
mod schema;
pub(crate) use importing::import_history;
pub use schema::{SCHEMA_VERSION, migrate_archive};

/// Years with at least one recorded play, most recent first.
pub fn history_years(path: impl AsRef<Path>) -> Result<Vec<i32>> {
    let db = read_only(path.as_ref())?;
    schema::check_readable(&db)?;
    let mut query = db.prepare(
        "SELECT DISTINCT CAST(substr(date, 1, 4) AS INTEGER) AS year
         FROM history_entries WHERE year BETWEEN 1 AND 9999 ORDER BY year DESC",
    )?;
    Ok(query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}
pub(crate) use schema::check_readable;

pub(crate) fn read_only(path: &Path) -> Result<Connection> {
    let db = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .with_context(|| format!("Не удалось открыть архив {}", path.display()))?;
    db.busy_timeout(Duration::from_secs(30))?;
    Ok(db)
}

fn read_write(path: &Path, create: bool) -> Result<Connection> {
    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE;
    flags.set(OpenFlags::SQLITE_OPEN_CREATE, create);
    let db = Connection::open_with_flags(path, flags)
        .with_context(|| format!("Не удалось открыть архив {} на запись", path.display()))?;
    db.busy_timeout(Duration::from_secs(30))?;
    Ok(db)
}

fn owner_uid(db: &Connection) -> Result<Option<String>> {
    Ok(db
        .query_row(
            "SELECT value FROM meta WHERE key='account_uid'",
            [],
            |row| row.get::<_, String>(0),
        )
        .optional()?)
}

fn check_owner(db: &Connection, account: &str) -> Result<()> {
    let owner = owner_uid(db)?;
    ensure!(
        owner.as_deref() == Some(account),
        "Архив принадлежит другому аккаунту Яндекс Музыки"
    );
    Ok(())
}

#[derive(Default)]
pub(crate) struct Cache {
    pub tracks: BTreeSet<String>,
    pub artists: BTreeSet<String>,
    pub missing_tracks: BTreeSet<String>,
    pub missing_artists: BTreeSet<String>,
}

pub(crate) fn read_cache(path: &Path, account: &str) -> Result<Cache> {
    if !path.try_exists()? {
        return Ok(Cache::default());
    }
    let mut db = read_only(path)?;
    let db = db.transaction()?;
    check_readable(&db)?;
    check_owner(&db, account)?;
    let read = |sql: &str| -> Result<BTreeSet<String>> {
        let mut query = db.prepare(sql)?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    };
    Ok(Cache {
        tracks: read("SELECT id FROM tracks")?,
        artists: read("SELECT id FROM artists")?,
        missing_tracks: read("SELECT track_key FROM history_entries EXCEPT SELECT id FROM tracks")?,
        missing_artists: read(
            "SELECT artist_id FROM track_artists WHERE artist_id != '0' EXCEPT SELECT id FROM artists",
        )?,
    })
}

pub(crate) fn collection_since(
    path: &Path,
    account: &str,
    since: DateTime<Utc>,
) -> Result<Option<(DateTime<Utc>, usize)>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let mut db = read_only(path)?;
    let db = db.transaction()?;
    check_readable(&db)?;
    check_owner(&db, account)?;
    let last: Option<String> = db
        .query_row(
            "SELECT value FROM meta WHERE key='last_collected_at'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    // Older archives can omit this value or use a timestamp without a time zone.
    let Some(last) = last.and_then(|value| DateTime::parse_from_rfc3339(&value).ok()) else {
        return Ok(None);
    };
    let last = last.with_timezone(&Utc);
    if last < since || last > Utc::now() {
        return Ok(None);
    }
    let total = db.query_row("SELECT count(*) FROM history_entries", [], |row| row.get(0))?;
    Ok(Some((last, total)))
}

pub(crate) fn track_key(track: &str, album: Option<&str>) -> String {
    match album {
        Some(album) => format!("{track}:{album}"),
        None => track.to_owned(),
    }
}

pub(crate) fn history_uuid(day: &str, track: &str, album: Option<&str>, number: usize) -> String {
    let identity = json!(["ym-history-v1", day, track, album, number]);
    Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.to_string().as_bytes()).to_string()
}

fn text(value: &Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value.clone()),
        Value::Number(value) => Some(value.to_string()),
        _ => None,
    }
}

fn save_context(db: &Transaction, context: Option<&Value>) -> Result<Option<String>> {
    let Some(context) =
        context.filter(|context| context.as_object().is_some_and(|object| !object.is_empty()))
    else {
        return Ok(None);
    };
    let item = &context["data"]["itemId"];
    let fields = [&context["type"], &item["id"], &item["kind"], &item["uid"]];
    let seed = item["seeds"].as_array().and_then(|values| {
        if context["type"] == "wave"
            && let Some(preset) = values
                .iter()
                .find(|value| value.as_str().and_then(WavePreset::from_seed).is_some())
        {
            return Some(preset);
        }
        values.first()
    });
    let identity = json!([
        "ym-context-v1",
        fields,
        seed.into_iter().collect::<Vec<_>>()
    ]);
    let id = Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.to_string().as_bytes()).to_string();
    db.execute(
        "INSERT OR IGNORE INTO contexts VALUES (?, ?, ?, ?, ?, ?)",
        params![
            id,
            text(fields[0]),
            text(fields[1]),
            text(fields[2]),
            text(fields[3]),
            seed.and_then(text)
        ],
    )?;
    Ok(Some(id))
}

fn configure(db: &Transaction, account: &str) -> Result<()> {
    let version = schema::version(db)?;
    if version == schema::Version::Empty {
        schema::create(db)?;
        db.execute("INSERT INTO meta VALUES ('account_uid', ?)", [account])?;
        return Ok(());
    }
    ensure!(
        version == schema::Version::Release(SCHEMA_VERSION),
        "Перед записью архив нужно обновить"
    );
    check_owner(db, account)
}

fn save_history(db: &Transaction, history: &History, now: &str) -> Result<usize> {
    let mut added = 0;
    for tab in &history.history_tabs {
        let day = &tab.date;
        let snapshot = db.execute(
            "INSERT INTO day_snapshots VALUES (?, ?) ON CONFLICT(date) DO UPDATE
             SET fetched_at=excluded.fetched_at WHERE excluded.fetched_at >= day_snapshots.fetched_at",
            params![day, now],
        )? != 0;
        if snapshot {
            db.execute("DELETE FROM snapshot_tracks WHERE date=?", [day])?;
            db.execute("DELETE FROM snapshot_groups WHERE date=?", [day])?;
        }
        let mut counts = BTreeMap::<String, usize>::new();
        for (group_index, group) in tab.items.iter().enumerate() {
            let context = save_context(db, group.context.as_ref())?;
            if snapshot {
                db.execute(
                    "INSERT INTO snapshot_groups VALUES (?, ?, ?)",
                    params![day, group_index, context],
                )?;
            }
            for (position, item) in group.tracks.iter().enumerate() {
                let item = &item.data.item_id;
                let track = &item.track_id.0;
                let album = item.album_id.as_ref().map(|id| id.0.as_str());
                let key = track_key(track, album);
                let number = counts.entry(key.clone()).or_default();
                *number += 1;
                added += db.execute(
                    "INSERT OR IGNORE INTO history_entries VALUES (?, ?, ?, ?, ?, ?, ?)",
                    params![
                        history_uuid(day, track, album, *number),
                        day,
                        key,
                        track,
                        album,
                        context,
                        now
                    ],
                )?;
                if let Some(album) = album {
                    db.execute(
                        "INSERT OR IGNORE INTO track_albums VALUES (?, ?)",
                        params![key, album],
                    )?;
                }
                if snapshot {
                    db.execute(
                        "INSERT INTO snapshot_tracks VALUES (?, ?, ?, ?, ?)",
                        params![day, group_index, position, track, album],
                    )?;
                }
            }
        }
    }
    Ok(added)
}

fn save_album(db: &Transaction, album: &Album) -> Result<()> {
    let id = &album.id.0;
    db.execute(
        "INSERT OR REPLACE INTO albums VALUES (?, ?, ?, ?, ?)",
        params![
            id,
            album.title,
            album.year,
            album.release_date,
            album.cover_uri
        ],
    )?;
    db.execute("DELETE FROM album_artists WHERE album_id=?", [id])?;
    for artist in album
        .artists
        .iter()
        .flatten()
        .filter_map(|artist| artist.id.as_ref())
    {
        db.execute(
            "INSERT OR IGNORE INTO album_artists VALUES (?, ?)",
            params![id, artist.0],
        )?;
    }
    if let Some(genre) = album.genre.as_ref().filter(|genre| !genre.is_empty()) {
        db.execute(
            "INSERT OR IGNORE INTO album_genres VALUES (?, ?)",
            params![id, genre],
        )?;
    }
    Ok(())
}

pub(crate) fn save_collection(
    path: &Path,
    account: &str,
    now: &str,
    history: &History,
    tracks: &BTreeMap<String, &Track>,
    artists: &[Artist],
) -> Result<(usize, usize)> {
    std::fs::create_dir_all(parent(path))?;
    let mut db = read_write(path, true)?;
    schema::migrate_open(&mut db, path, Some(account))?;
    let db = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    configure(&db, account)?;
    let added = save_history(&db, history, now)?;
    for (key, track) in tracks {
        db.execute(
            "INSERT OR REPLACE INTO tracks VALUES (?, ?, ?)",
            params![key, track.title, track.duration_ms],
        )?;
        for artist in track
            .artists
            .iter()
            .flatten()
            .filter_map(|artist| artist.id.as_ref())
        {
            db.execute(
                "INSERT OR IGNORE INTO track_artists VALUES (?, ?)",
                params![key, artist.0],
            )?;
        }
        for album in track.albums.iter().flatten() {
            save_album(&db, album)?;
            db.execute(
                "INSERT OR IGNORE INTO track_albums VALUES (?, ?)",
                params![key, album.id.0],
            )?;
        }
    }
    for artist in artists {
        db.execute(
            "INSERT OR REPLACE INTO artists VALUES (?, ?)",
            params![artist.id.0, artist.name],
        )?;
        for genre in artist.genres.iter().flatten() {
            db.execute(
                "INSERT OR IGNORE INTO artist_genres VALUES (?, ?)",
                params![artist.id.0, genre],
            )?;
        }
    }
    db.execute(
        "INSERT INTO meta VALUES ('last_collected_at', ?) ON CONFLICT(key) DO UPDATE
         SET value=MAX(meta.value, excluded.value)",
        [Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false)],
    )?;
    let total = db.query_row("SELECT COUNT(*) FROM history_entries", [], |row| row.get(0))?;
    db.commit()?;
    Ok((added, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_existing_archive_format() {
        assert_eq!(
            history_uuid("2026-12-13", "123", None, 1),
            "48c9ed07-068e-52e1-ba9f-5bc075f636fa"
        );
        assert_eq!(
            history_uuid("2026-12-13", "123", Some("456"), 2),
            "bcde76eb-57e3-5ed7-b19a-91c4999aabe0"
        );
        assert_eq!(
            history_uuid("2026-12-13", "тест", Some("456"), 1),
            "28cf5127-202c-5a9e-a47b-2449f58832fa"
        );
    }

    #[test]
    fn saves_wave_preset_even_when_my_wave_is_listed_first() -> Result<()> {
        let mut db = Connection::open_in_memory()?;
        db.execute_batch(include_str!("schema.sql"))?;
        let transaction = db.transaction()?;
        let wave = json!({"type":"wave", "data":{"itemId":{
            "seeds":["user:onyourwave", "settingMoodEnergy:sad", "settingDiversity:discover"]
        }}});
        save_context(&transaction, Some(&wave))?;
        let seed: String =
            transaction.query_row("SELECT seed FROM contexts", [], |row| row.get(0))?;
        assert_eq!(seed, "settingMoodEnergy:sad");
        Ok(())
    }

    #[test]
    fn archive_replay_is_idempotent_and_checks_owner() -> Result<()> {
        let directory = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
        let archive = directory.path().join("history.sqlite3");
        let context = json!({"type":"playlist","data":{"itemId":{"kind":78,"uid":42}}});
        let item = json!({"type":"track","data":{"itemId":{"trackId":123,"albumId":"456"}}});
        let history: History = serde_json::from_value(json!({"historyTabs":[
            {"date":"2026-12-13","items":[{"context":context,"tracks":[item,item]}]}
        ]}))?;
        let time = "2026-12-13T00:00:00.000000+00:00";
        assert_eq!(
            save_collection(&archive, "42", time, &history, &BTreeMap::new(), &[])?,
            (2, 2)
        );
        assert_eq!(
            save_collection(&archive, "42", time, &history, &BTreeMap::new(), &[])?,
            (0, 2)
        );
        assert!(save_collection(&archive, "99", time, &history, &BTreeMap::new(), &[]).is_err());
        let db = read_only(&archive)?;
        assert!(schema::version(&db)? == schema::Version::Release(1));
        let context_id: String = db.query_row("SELECT id FROM contexts", [], |row| row.get(0))?;
        assert_eq!(context_id, "50123677-707f-5ffd-b1bd-7591fa300748");
        Ok(())
    }
}

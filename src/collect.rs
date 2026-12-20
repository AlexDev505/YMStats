use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use chrono::{DateTime, SecondsFormat, TimeDelta, Utc};
use serde::Serialize;

use crate::api::{Artist, Catalog, History, Track, YandexClient};
use crate::{archive, coordination, parse_date};

#[derive(Clone, Copy, Debug)]
pub struct CollectOptions {
    pub concurrency: usize,
    pub batch_size: usize,
}

impl Default for CollectOptions {
    fn default() -> Self {
        Self {
            concurrency: 4,
            batch_size: 50,
        }
    }
}

#[derive(Debug, Serialize)]
pub struct CollectionResult {
    pub path: PathBuf,
    pub added: usize,
    pub total: usize,
    pub days: usize,
    pub missing_tracks: Vec<String>,
    pub missing_artists: Vec<String>,
}

#[derive(Debug)]
pub enum CollectionOutcome {
    Collected(CollectionResult),
    AlreadyCurrent {
        result: CollectionResult,
        collected_at: DateTime<Utc>,
    },
}

fn keys(history: &History) -> Result<BTreeSet<String>> {
    let mut days = BTreeSet::new();
    let mut tracks = BTreeSet::new();
    for tab in &history.history_tabs {
        parse_date(&tab.date)?;
        ensure!(
            days.insert(&tab.date),
            "В ответе повторяется дата {}",
            tab.date
        );
        for item in tab.items.iter().flat_map(|group| &group.tracks) {
            ensure!(
                item.kind == "track",
                "Неожиданный тип элемента истории: {}",
                item.kind
            );
            let identity = &item.data.item_id;
            ensure!(!identity.track_id.0.is_empty(), "Пустой ID трека");
            tracks.insert(archive::track_key(
                &identity.track_id.0,
                identity.album_id.as_ref().map(|album| album.0.as_str()),
            ));
        }
    }
    Ok(tracks)
}

fn match_tracks(keys: &BTreeSet<String>, tracks: &[Track]) -> BTreeMap<String, usize> {
    let mut by_id = BTreeMap::<_, Vec<_>>::new();
    for (index, track) in tracks.iter().enumerate() {
        by_id.entry(track.id.0.as_str()).or_default().push(index);
    }
    keys.iter()
        .filter_map(|key| {
            let (id, album) = key.split_once(':').unwrap_or((key.as_str(), ""));
            let candidates = by_id.get(id)?;
            let index = candidates
                .iter()
                .copied()
                .rev()
                .find(|&index| {
                    tracks[index]
                        .albums
                        .iter()
                        .flatten()
                        .any(|entry| entry.id.0 == album)
                })
                .unwrap_or(candidates[0]);
            Some((key.clone(), index))
        })
        .collect()
}

/// Collect history with asynchronous API requests. SQLite operations are run
/// on a blocking worker. A successful overlapping collection is reused.
pub async fn collect_history(
    path: impl AsRef<Path>,
    client: &YandexClient,
    options: CollectOptions,
) -> Result<CollectionResult> {
    match collect_history_if_due(path, client, options, Duration::ZERO).await? {
        CollectionOutcome::Collected(result) | CollectionOutcome::AlreadyCurrent { result, .. } => {
            Ok(result)
        }
    }
}

/// Collect under the archive's OS lock, or reuse a collection that finished
/// while waiting for the lock or is younger than `fresh_for`.
pub async fn collect_history_if_due(
    path: impl AsRef<Path>,
    client: &YandexClient,
    options: CollectOptions,
    fresh_for: Duration,
) -> Result<CollectionOutcome> {
    ensure!(
        options.concurrency > 0 && (1..=50).contains(&options.batch_size),
        "concurrency должен быть больше нуля; batch_size должен быть от 1 до 50"
    );
    let requested = Utc::now();
    let fresh_for = TimeDelta::from_std(fresh_for).context("Слишком большой интервал сбора")?;
    let path = path.as_ref().to_owned();
    let (archive_path, lock) = {
        let path = path.clone();
        tokio::task::spawn_blocking(move || coordination::open_collection_lock(&path)).await??
    };
    let mut waited = false;
    while !coordination::try_lock(&lock)? {
        waited = true;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let account = client.account_uid().await?;
    if waited || !fresh_for.is_zero() {
        let since = requested
            .checked_sub_signed(fresh_for)
            .context("Слишком большой интервал сбора")?;
        let previous = {
            let path = archive_path.clone();
            let account = account.clone();
            tokio::task::spawn_blocking(move || archive::collection_since(&path, &account, since))
                .await??
        };
        if let Some((collected_at, total)) = previous {
            return Ok(CollectionOutcome::AlreadyCurrent {
                result: CollectionResult {
                    path,
                    added: 0,
                    total,
                    days: 0,
                    missing_tracks: vec![],
                    missing_artists: vec![],
                },
                collected_at,
            });
        }
    }
    let cache = {
        let path = archive_path.clone();
        let account = account.clone();
        tokio::task::spawn_blocking(move || archive::read_cache(&path, &account)).await??
    };
    let history = client.history().await?;
    let now = Utc::now().to_rfc3339_opts(SecondsFormat::Micros, false);
    let mut needed = keys(&history)?;
    needed.retain(|key| !cache.tracks.contains(key));
    needed.extend(cache.missing_tracks);
    let tracks: Vec<Track> = client
        .catalog(
            Catalog::Tracks,
            needed.clone(),
            options.batch_size,
            options.concurrency,
        )
        .await?;
    let matched = match_tracks(&needed, &tracks);
    let missing_tracks = needed
        .into_iter()
        .filter(|key| !matched.contains_key(key))
        .collect();
    let mut wanted = cache.missing_artists;
    for track in matched.values().map(|&index| &tracks[index]) {
        wanted.extend(
            track
                .artists
                .iter()
                .flatten()
                .filter_map(|artist| artist.id.as_ref().map(|id| id.0.clone())),
        );
    }
    wanted.retain(|id| id != "0" && !cache.artists.contains(id));
    let artists: Vec<Artist> = client
        .catalog(
            Catalog::Artists,
            wanted.clone(),
            options.batch_size,
            options.concurrency,
        )
        .await?;
    let found: BTreeSet<_> = artists.iter().map(|artist| artist.id.0.as_str()).collect();
    let missing_artists = wanted
        .into_iter()
        .filter(|id| !found.contains(id.as_str()))
        .collect();

    let days = history.history_tabs.len();
    let (added, total) = tokio::task::spawn_blocking(move || {
        // A cancelled async caller must not release the lock during the SQLite write.
        let _lock = lock;
        let tracks = matched
            .into_iter()
            .map(|(key, index)| (key, &tracks[index]))
            .collect();
        archive::save_collection(&archive_path, &account, &now, &history, &tracks, &artists)
    })
    .await??;
    Ok(CollectionOutcome::Collected(CollectionResult {
        path,
        added,
        total,
        days,
        missing_tracks,
        missing_artists,
    }))
}

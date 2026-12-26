use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Result, ensure};
use chrono::{Datelike, NaiveDate};
use rusqlite::{Connection, Row, params};
use serde_json::{Value, json};

use crate::api::WavePreset;
use crate::{archive, path_suffix, write_atomic};

#[derive(Clone, Copy, Debug)]
pub struct MetricsOptions {
    pub start_date: Option<NaiveDate>,
    pub end_date: Option<NaiveDate>,
    pub limit: usize,
    pub include_all_contexts: bool,
}

impl Default for MetricsOptions {
    fn default() -> Self {
        Self {
            start_date: None,
            end_date: None,
            limit: 20,
            include_all_contexts: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MetricsDetails {
    Standard,
    PeriodHighlights,
    MonthlyDiscoveries,
}

type Counts<K = String> = BTreeMap<K, usize>;
type Metadata = BTreeMap<String, Value>;
type Credits = BTreeMap<String, BTreeMap<String, Option<String>>>;

fn increment<K: Ord>(counts: &mut Counts<K>, key: K) {
    *counts.entry(key).or_default() += 1;
}

fn ratio(numerator: usize, denominator: usize) -> Option<f64> {
    (denominator > 0).then(|| {
        (numerator as f64 / denominator as f64 * 1_000_000.0).round_ties_even() / 1_000_000.0
    })
}

fn sorted<K: Ord>(counts: &Counts<K>) -> Vec<(&K, usize)> {
    let mut list: Vec<_> = counts.iter().map(|(key, &count)| (key, count)).collect();
    list.sort_by(|(left, a), (right, b)| b.cmp(a).then_with(|| left.cmp(right)));
    list
}

fn ranked(
    counts: &Counts,
    key: &str,
    metadata: &Metadata,
    total: usize,
    limit: usize,
) -> Vec<Value> {
    sorted(counts)
        .into_iter()
        .take(limit)
        .map(|(id, count)| {
            let mut item = metadata.get(id).cloned().unwrap_or_else(|| json!({}));
            item[key] = json!(id);
            item["entries"] = json!(count);
            item["share"] = json!(ratio(count, total));
            item
        })
        .collect()
}

fn context_type(kind: Option<String>, seed: Option<&str>) -> Option<String> {
    if kind.as_deref() == Some("q2v_wave") {
        return Some("other_wave".into());
    }
    if kind.as_deref() != Some("wave") {
        return kind;
    }
    let kind = match seed {
        Some("user:onyourwave") => "my_wave",
        Some(seed) if WavePreset::from_seed(seed).is_some() => "preset_wave",
        Some(seed) => match seed.split(':').next() {
            Some("track") => "track_wave",
            Some("playlist") => "playlist_wave",
            _ => "other_wave",
        },
        None => "other_wave",
    };
    Some(kind.into())
}

fn context_distribution(counts: &Counts<Option<String>>) -> Vec<Value> {
    let total = counts.values().sum();
    sorted(counts)
        .into_iter()
        .map(|(kind, count)| {
            json!({
                "type":kind, "entries":count, "share":ratio(count, total)
            })
        })
        .collect()
}

#[derive(Default)]
struct GenreCounts {
    known: usize,
    labels: Counts,
}

impl GenreCounts {
    fn count(&mut self, labels: &[String]) {
        if !labels.is_empty() {
            self.known += 1;
            for label in labels {
                increment(&mut self.labels, label.clone());
            }
        }
    }

    fn report(&self, total: usize, limit: usize) -> Value {
        let top: Vec<_> = sorted(&self.labels)
            .into_iter()
            .take(limit)
            .map(|(genre, count)| {
                json!({
                    "genre":genre, "entries":count, "share":ratio(count, total)
                })
            })
            .collect();
        json!({
            "unique_genres": self.labels.len(), "entries_with_genre": self.known,
            "entries_without_genre": total - self.known, "coverage": ratio(self.known, total),
            "top_genres": top
        })
    }
}

#[derive(Default)]
struct Day {
    tracks: BTreeSet<String>,
    artists: BTreeSet<String>,
    albums: BTreeSet<String>,
    entries: usize,
    duration: i64,
    unknown_duration: usize,
    genres: GenreCounts,
    contexts: Counts<Option<String>>,
}

impl Day {
    fn report(&self, date: NaiveDate, limit: usize) -> Value {
        json!({
            "date": date, "entries": self.entries,
            "track_duration_ms": self.duration, "entries_without_duration": self.unknown_duration,
            "unique_tracks": self.tracks.len(), "unique_artists": self.artists.len(),
            "unique_albums": self.albums.len(), "genres": self.genres.report(self.entries, limit),
            "context_types": context_distribution(&self.contexts)
        })
    }
}

#[derive(Default)]
struct Month {
    calendar_days: usize,
    days_with_entries: usize,
    missing: Vec<NaiveDate>,
    tracks: Counts,
    new_tracks: usize,
    new_artists: usize,
    eligible: usize,
    repeated: usize,
    genres: GenreCounts,
}

impl Month {
    fn report(&self, name: String, limit: usize) -> Value {
        let entries = self.tracks.values().sum();
        let top_10: usize = sorted(&self.tracks)
            .iter()
            .take(10)
            .map(|(_, count)| count)
            .sum();
        json!({
            "month":name, "calendar_days":self.calendar_days,
            "days_with_entries":self.days_with_entries, "days_observed":self.calendar_days-self.missing.len(),
            "missing_dates":self.missing,
            "new_tracks":self.new_tracks, "new_artists":self.new_artists, "entries":entries,
            "unique_tracks":self.tracks.len(), "unique_tracks_per_100_entries":ratio(100*self.tracks.len(), entries),
            "top_10_track_share":ratio(top_10, entries), "tracks_with_30_day_followup":self.eligible,
            "tracks_repeated_within_30_days":self.repeated, "track_repeat_share_30_days":ratio(self.repeated, self.eligible),
            "genres":self.genres.report(entries, limit)
        })
    }
}

fn month_of(date: NaiveDate) -> NaiveDate {
    date.with_day(1).expect("every month has a first day")
}

struct RowData {
    date: NaiveDate,
    key: String,
    track: String,
    album: Option<String>,
    available: bool,
    title: Option<String>,
    duration: Option<i64>,
    album_title: Option<String>,
    year: Option<i64>,
    context: Option<String>,
    context_type: Option<String>,
    context_item: Option<String>,
    playlist_kind: Option<String>,
    playlist_uid: Option<String>,
    seed: Option<String>,
    album_cover_uri: Option<String>,
}

impl RowData {
    fn from_row(row: &Row) -> rusqlite::Result<Self> {
        Ok(Self {
            date: row.get(0)?,
            key: row.get(1)?,
            track: row.get(2)?,
            album: row.get(3)?,
            available: row.get::<_, Option<String>>(4)?.is_some(),
            title: row.get(5)?,
            duration: row.get_ref(6)?.as_i64().ok(),
            album_title: row.get(7)?,
            year: row.get(8)?,
            context: row.get(9)?,
            context_type: row.get(10)?,
            context_item: row.get(11)?,
            playlist_kind: row.get(12)?,
            playlist_uid: row.get(13)?,
            seed: row.get(14)?,
            album_cover_uri: row.get(15)?,
        })
    }
}

#[derive(Default)]
struct ArtistActivity {
    tracks: BTreeSet<String>,
    duration: u64,
}

#[derive(Default)]
struct Aggregates {
    tracks: Counts,
    artists: Counts,
    artist_activity: BTreeMap<String, ArtistActivity>,
    albums: Counts,
    contexts: Counts,
    context_types: Counts<Option<String>>,
    track_info: Metadata,
    track_editions: BTreeMap<String, (bool, String)>,
    artist_info: Metadata,
    album_info: Metadata,
    context_info: Metadata,
    wave_album_covers: Option<BTreeMap<String, Counts>>,
    daily: BTreeMap<NaiveDate, Day>,
    monthly: BTreeMap<NaiveDate, Month>,
    genres: GenreCounts,
    track_genres: Option<BTreeMap<String, GenreCounts>>,
    missing_tracks: usize,
    missing_artists: usize,
    missing_albums: usize,
}

impl Aggregates {
    fn add(&mut self, row: RowData, credits: &Credits, genres: &BTreeMap<String, Vec<String>>) {
        let day = self.daily.entry(row.date).or_default();
        let month = self.monthly.entry(month_of(row.date)).or_default();
        day.entries += 1;
        day.tracks.insert(row.track.clone());
        increment(&mut month.tracks, row.track.clone());
        increment(&mut self.tracks, row.track.clone());

        let duration = row.duration.filter(|duration| *duration > 0);
        if let Some(duration) = duration {
            day.duration += duration;
        } else {
            day.unknown_duration += 1;
        }
        let artists = credits.get(&row.key);
        if let Some(artists) = artists {
            for (id, name) in artists {
                day.artists.insert(id.clone());
                increment(&mut self.artists, id.clone());
                let activity = self.artist_activity.entry(id.clone()).or_default();
                activity.tracks.insert(row.track.clone());
                activity.duration += duration.unwrap_or_default() as u64;
                self.artist_info
                    .entry(id.clone())
                    .or_insert_with(|| json!({"name":name}));
            }
        } else {
            self.missing_artists += 1;
        }
        self.missing_tracks += usize::from(!row.available);
        if self
            .track_editions
            .get(&row.track)
            .is_none_or(|(available, key)| row.available && (!available || row.key < *key))
        {
            let names: Vec<_> = artists
                .into_iter()
                .flat_map(|artists| artists.values())
                .filter_map(|name| name.as_deref().filter(|name| !name.is_empty()))
                .collect();
            self.track_info.insert(
                row.track.clone(),
                json!({"title":row.title, "artists":names}),
            );
            self.track_editions
                .insert(row.track.clone(), (row.available, row.key));
        }
        let genre_labels = row
            .album
            .as_ref()
            .and_then(|id| genres.get(id))
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.genres.count(genre_labels);
        if let Some(tracks) = &mut self.track_genres
            && !genre_labels.is_empty()
        {
            tracks.entry(row.track).or_default().count(genre_labels);
        }
        day.genres.count(genre_labels);
        month.genres.count(genre_labels);
        if let Some(album) = row.album {
            day.albums.insert(album.clone());
            increment(&mut self.albums, album.clone());
            self.album_info
                .entry(album)
                .or_insert_with(|| json!({"title":row.album_title,"year":row.year}));
        } else {
            self.missing_albums += 1;
        }
        let kind = context_type(row.context_type, row.seed.as_deref());
        if matches!(kind.as_deref(), Some("preset_wave" | "other_wave"))
            && let (Some(waves), Some(seed), Some(cover)) = (
                &mut self.wave_album_covers,
                row.seed.as_ref(),
                row.album_cover_uri.filter(|uri| !uri.trim().is_empty()),
            )
        {
            increment(waves.entry(seed.clone()).or_default(), cover);
        }
        increment(&mut day.contexts, kind.clone());
        increment(&mut self.context_types, kind.clone());
        if let Some(context) = row.context {
            increment(&mut self.contexts, context.clone());
            self.context_info.entry(context).or_insert_with(|| {
                json!({
                    "type":kind, "item_id":row.context_item, "playlist_kind":row.playlist_kind,
                    "playlist_uid":row.playlist_uid, "seed":row.seed
                })
            });
        }
    }

    fn long_term(
        &mut self,
        db: &Connection,
        days: &BTreeSet<NaiveDate>,
        options: MetricsOptions,
        include_monthly: bool,
    ) -> Result<Value> {
        let start = options.start_date.or_else(|| days.first().copied());
        let end = options.end_date.or_else(|| days.last().copied());
        let span = start
            .zip(end)
            .map(|(start, end)| (end - start).num_days())
            .unwrap_or_default();
        let filtered = options.start_date.is_some() || options.end_date.is_some();
        let thresholds: Vec<i64> = [30, 90, 180]
            .into_iter()
            .filter(|gap| !filtered || span >= *gap)
            .collect();
        if thresholds.is_empty() && !include_monthly {
            return Ok(json!({}));
        }
        if let Some((start, end)) = start.zip(end) {
            for day in start.iter_days().take_while(|day| *day <= end) {
                let month = self.monthly.entry(month_of(day)).or_default();
                month.calendar_days += 1;
                month.days_with_entries += usize::from(self.daily.contains_key(&day));
                if !days.contains(&day) {
                    month.missing.push(day);
                }
            }
        }
        let followup = days
            .iter()
            .rev()
            .find(|day| options.end_date.is_none_or(|end| **day <= end));
        let mut track_days = BTreeMap::<String, Vec<NaiveDate>>::new();
        let mut query = db.prepare("SELECT DISTINCT date,track_id FROM history_entries WHERE (?1 IS NULL OR date<=?1) ORDER BY date")?;
        for result in query.query_map([options.end_date], |row| Ok((row.get(0)?, row.get(1)?)))? {
            let (day, track) = result?;
            track_days.entry(track).or_default().push(day);
        }
        let mut returns = Vec::new();
        let mut repeated_discoveries = Counts::new();
        for (track_id, occurrences) in track_days {
            let first = occurrences[0];
            if self.daily.contains_key(&first) {
                let month = self.monthly.entry(month_of(first)).or_default();
                month.new_tracks += 1;
                if include_monthly
                    && let Some(&plays) = month.tracks.get(&track_id)
                    && plays > 1
                {
                    repeated_discoveries.insert(track_id.clone(), plays);
                }
                if followup.is_some_and(|end| (*end - first).num_days() >= 30) {
                    month.eligible += 1;
                    if occurrences
                        .get(1)
                        .is_some_and(|next| (*next - first).num_days() <= 30)
                    {
                        month.repeated += 1;
                    }
                }
            }
            for dates in occurrences.windows(2) {
                let (previous, current) = (dates[0], dates[1]);
                let gap = (current - previous).num_days();
                if gap >= 30 && self.daily.contains_key(&current) {
                    returns.push((current, track_id.clone(), previous, gap));
                }
            }
        }
        let mut query = db.prepare(
            "SELECT MIN(h.date) FROM history_entries h JOIN track_artists ta ON ta.track_key=h.track_key
             WHERE ta.artist_id!='0' AND (?1 IS NULL OR h.date<=?1) GROUP BY ta.artist_id"
        )?;
        for result in query.query_map([options.end_date], |row| row.get::<_, NaiveDate>(0))? {
            let day = result?;
            if self.daily.contains_key(&day) {
                self.monthly.entry(month_of(day)).or_default().new_artists += 1;
            }
        }
        returns.sort();
        let counts: BTreeMap<_, _> = thresholds
            .into_iter()
            .map(|threshold| {
                (
                    threshold.to_string(),
                    returns.iter().filter(|event| event.3 >= threshold).count(),
                )
            })
            .collect();
        let events: Vec<_> = returns.into_iter().map(|(day,id,previous,gap)| json!({
            "date":day,"previous_date":previous,"track_id":id,"gap_days":gap,"title":self.track_info[&id]["title"]
        })).collect();
        let months: Vec<_> = self
            .monthly
            .iter()
            .map(|(day, month)| month.report(day.format("%Y-%m").to_string(), options.limit))
            .collect();
        let mut output = json!({"by_month":months,"track_returns":{"counts_by_min_gap_days":counts,"events":events}});
        if include_monthly {
            output["repeated_discoveries"] = json!(ranked(
                &repeated_discoveries,
                "track_id",
                &self.track_info,
                repeated_discoveries.values().sum(),
                3,
            ));
        }
        Ok(output)
    }

    fn highlight_track(&self, id: &str) -> Value {
        let track = &self.track_info[id];
        json!({
            "track_id": id,
            "title": track["title"],
            "artists": track["artists"],
            "entries": self.tracks[id],
        })
    }

    fn period_highlights(
        &self,
        db: &Connection,
        start: NaiveDate,
        end: NaiveDate,
    ) -> Result<Value> {
        if self.tracks.is_empty() {
            return Ok(json!({}));
        }
        let mut previous_play =
            db.prepare("SELECT MAX(date) FROM history_entries WHERE track_id=?1 AND date<?2")?;
        let mut first_plays = BTreeMap::new();
        for (&date, day) in &self.daily {
            for id in &day.tracks {
                first_plays.entry(id.as_str()).or_insert(date);
            }
        }
        let mut new_tracks = Counts::<&str>::new();
        let mut returns = Vec::new();
        for (id, &plays) in &self.tracks {
            let previous: Option<NaiveDate> =
                previous_play.query_row(params![id, start], |row| row.get(0))?;
            if let Some(previous) = previous {
                let gap = (first_plays[id.as_str()] - previous).num_days();
                if gap >= 30 && plays >= 3 {
                    returns.push((gap, plays, Reverse(id)));
                }
            } else {
                new_tracks.insert(id.as_str(), plays);
            }
        }
        let new_artists: usize = db.query_row(
            "SELECT COUNT(*) FROM (
                 SELECT ta.artist_id FROM history_entries h
                 JOIN track_artists ta ON ta.track_key=h.track_key
                 WHERE ta.artist_id!='0' AND h.date<=?2
                 GROUP BY ta.artist_id HAVING MIN(h.date)>=?1
             )",
            params![start, end],
            |row| row.get(0),
        )?;
        let returned = returns.into_iter().max().map(|(gap, _, Reverse(id))| {
            let mut item = self.highlight_track(id);
            item["gap_days"] = json!(gap);
            item
        });
        let top_new_tracks: Vec<_> = sorted(&new_tracks)
            .into_iter()
            .take(3)
            .map(|(id, _)| self.highlight_track(id))
            .collect();
        Ok(json!({
            "new_tracks": new_tracks.len(),
            "new_artists": new_artists,
            "top_new_tracks": top_new_tracks,
            "returned": returned,
            "unexpected": self.unexpected_track(),
        }))
    }

    fn unexpected_track(&self) -> Option<Value> {
        let known = self.genres.known;
        if known < 20
            || known < self.tracks.values().sum::<usize>().div_ceil(2)
            || self.genres.labels.len() < 3
        {
            return None;
        }
        let (genre_plays, _, id, genre) = self
            .track_genres
            .as_ref()?
            .iter()
            .filter_map(|(id, genres)| {
                let plays = self.tracks[id];
                if genres.known < 3 || genres.known < plays.div_ceil(2) {
                    return None;
                }
                let (share, _, Reverse(genre)) = genres
                    .labels
                    .iter()
                    .map(|(genre, &count)| (self.genres.labels[genre], count, Reverse(genre)))
                    .max()?;
                (share <= known * 15 / 100).then_some((share, Reverse(plays), id, genre))
            })
            .min()?;
        let mut item = self.highlight_track(id);
        item["genre"] = json!(genre);
        item["genre_share"] = json!(ratio(genre_plays, known));
        Some(item)
    }

    fn report(
        mut self,
        db: &Connection,
        archive_days: BTreeSet<NaiveDate>,
        opts: MetricsOptions,
        details: MetricsDetails,
    ) -> Result<Value> {
        let total = self.tracks.values().sum();
        let days: Vec<_> = archive_days
            .iter()
            .filter(|day| {
                opts.start_date.is_none_or(|start| **day >= start)
                    && opts.end_date.is_none_or(|end| **day <= end)
            })
            .copied()
            .collect();
        let empty = Day::default();
        let by_day: Vec<_> = days
            .iter()
            .map(|date| {
                self.daily
                    .get(date)
                    .unwrap_or(&empty)
                    .report(*date, opts.limit)
            })
            .collect();
        let mut output = self.long_term(
            db,
            &archive_days,
            opts,
            details == MetricsDetails::MonthlyDiscoveries,
        )?;
        if details == MetricsDetails::PeriodHighlights
            && let Some((start, end)) = opts.start_date.zip(opts.end_date)
        {
            output["period_highlights"] = self.period_highlights(db, start, end)?;
        }
        output["period"] = json!({"start_date":opts.start_date, "end_date":opts.end_date});
        output["limit"] = json!(opts.limit);
        output["summary"] = json!({
            "entries":total, "unique_tracks":self.tracks.len(), "unique_artists":self.artists.len(),
            "unique_albums":self.albums.len(), "days_with_entries":self.daily.len(), "days_observed":days.len(),
            "first_date":self.daily.keys().next(), "last_date":self.daily.keys().next_back(),
            "entries_without_track_metadata":self.missing_tracks, "entries_without_known_artists":self.missing_artists,
            "entries_without_album_id":self.missing_albums
        });
        output["top_tracks"] = json!(ranked(
            &self.tracks,
            "track_id",
            &self.track_info,
            total,
            opts.limit
        ));
        output["top_artists"] = json!(ranked(
            &self.artists,
            "artist_id",
            &self.artist_info,
            total,
            opts.limit
        ));
        let mut artists: Vec<_> = self.artists.iter().collect();
        artists.sort_by_cached_key(|(id, count)| {
            (
                Reverse(self.artist_activity[*id].duration),
                Reverse(**count),
                *id,
            )
        });
        output["top_artists_by_duration"] = json!(
            artists
                .into_iter()
                .take(opts.limit)
                .map(|(id, _)| {
                    let activity = &self.artist_activity[id];
                    json!({
                        "artist_id":id, "name":self.artist_info[id]["name"],
                        "track_duration_ms":activity.duration, "unique_tracks":activity.tracks.len()
                    })
                })
                .collect::<Vec<_>>()
        );
        output["top_albums"] = json!(ranked(
            &self.albums,
            "album_id",
            &self.album_info,
            total,
            opts.limit
        ));
        output["top_contexts"] = json!(ranked(
            &self.contexts,
            "context_id",
            &self.context_info,
            total,
            if opts.include_all_contexts {
                usize::MAX
            } else {
                opts.limit
            }
        ));
        output["context_types"] = json!(context_distribution(&self.context_types));
        if let Some(waves) = &self.wave_album_covers {
            let covers: BTreeMap<_, Vec<_>> = waves
                .iter()
                .map(|(seed, covers)| {
                    let urls = sorted(covers)
                        .into_iter()
                        .take(3)
                        .map(|(url, _)| url)
                        .collect();
                    (seed, urls)
                })
                .collect();
            output["wave_album_covers"] = json!(covers);
        }
        output["genres"] = self.genres.report(total, opts.limit);
        output["by_day"] = json!(by_day);
        Ok(output)
    }
}

/// Read an archive without modifying it. Date bounds are inclusive.
pub fn compute_metrics(path: impl AsRef<Path>, options: MetricsOptions) -> Result<Value> {
    compute_metrics_with_details(path, options, MetricsDetails::Standard)
}

pub(crate) fn compute_metrics_with_details(
    path: impl AsRef<Path>,
    options: MetricsOptions,
    details: MetricsDetails,
) -> Result<Value> {
    ensure!(options.limit > 0, "limit должен быть больше нуля");
    ensure!(
        options
            .start_date
            .zip(options.end_date)
            .is_none_or(|(from, to)| from <= to),
        "Начало периода позже окончания"
    );
    let mut db = archive::read_only(path.as_ref())?;
    let db = db.transaction()?;
    archive::check_readable(&db)?;
    let mut credits = Credits::new();
    let mut query = db.prepare(
        "SELECT ta.track_key, ta.artist_id, a.name FROM track_artists ta
         LEFT JOIN artists a ON a.id=ta.artist_id WHERE ta.artist_id!='0'",
    )?;
    for row in query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))? {
        let (key, id, name) = row?;
        credits.entry(key).or_default().insert(id, name);
    }
    let mut genres = BTreeMap::<String, Vec<String>>::new();
    let mut query = db.prepare("SELECT album_id, genre FROM album_genres WHERE genre!=''")?;
    for row in query.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))? {
        let (album, genre) = row?;
        genres.entry(album).or_default().push(genre);
    }
    let mut query =
        db.prepare("SELECT date FROM day_snapshots UNION SELECT date FROM history_entries")?;
    let days = query
        .query_map([], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut aggregates = Aggregates {
        wave_album_covers: options.include_all_contexts.then(BTreeMap::new),
        track_genres: (details == MetricsDetails::PeriodHighlights).then(BTreeMap::new),
        ..Default::default()
    };
    let mut query = db.prepare(
        "SELECT h.date,h.track_key,h.track_id,h.album_id,t.id,t.title,t.duration_ms,
                a.title,a.year,c.id,c.type,c.item_id,c.playlist_kind,c.playlist_uid,c.seed,a.cover_uri
         FROM history_entries h LEFT JOIN tracks t ON t.id=h.track_key
         LEFT JOIN albums a ON a.id=h.album_id LEFT JOIN contexts c ON c.id=h.context_id
         WHERE (?1 IS NULL OR h.date>=?1) AND (?2 IS NULL OR h.date<=?2)",
    )?;
    for row in query.query_map(
        params![options.start_date, options.end_date],
        RowData::from_row,
    )? {
        aggregates.add(row?, &credits, &genres);
    }
    aggregates.report(&db, days, options, details)
}

pub fn save_report(report: &Value, path: impl AsRef<Path>) -> Result<()> {
    let path = path.as_ref();
    ensure!(
        path_suffix(path).as_deref() == Some("json"),
        "Отчёту нужно расширение .json"
    );
    let mut json = serde_json::to_vec_pretty(report)?;
    json.push(b'\n');
    write_atomic(path, &json)
}

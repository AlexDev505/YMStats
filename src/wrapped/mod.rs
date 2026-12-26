//! Themeable landscape posters with optional catalog covers and 4K export.

mod artwork;
mod document;
mod export;
mod geometry;
mod markup;
#[cfg(test)]
mod tests;
mod theme;

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Datelike, Days, Months, NaiveDate};
use rand::{Rng, SeedableRng, rngs::StdRng};
use serde_json::Value;

use crate::api::WavePreset;
use crate::metrics::{MetricsDetails, compute_metrics_with_details};
use crate::{MetricsOptions, YandexClient, parse_date};
use artwork::{Artwork, CatalogArtwork};
use theme::{LayoutTemplate, Resources, Theme, Vars, escape, percent, substitute, vars};

pub use document::RenderedPoster;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Period {
    Day,
    Week,
    Month,
    Year,
}

impl Period {
    fn name(self) -> &'static str {
        match self {
            Self::Day => "day",
            Self::Week => "week",
            Self::Month => "month",
            Self::Year => "year",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Day => "День",
            Self::Week => "Неделя",
            Self::Month => "Месяц",
            Self::Year => "Год",
        }
    }

    pub fn dates(self, anchor: NaiveDate) -> Result<(NaiveDate, NaiveDate)> {
        ensure!(
            (1..=9999).contains(&anchor.year()),
            "Год должен быть от 1 до 9999"
        );
        let bounds = match self {
            Self::Day => (anchor, anchor),
            Self::Week => {
                let monday = anchor
                    .checked_sub_days(Days::new(anchor.weekday().num_days_from_monday().into()))
                    .context("Неверная неделя")?;
                (
                    monday,
                    monday
                        .checked_add_days(Days::new(6))
                        .context("Неверная неделя")?,
                )
            }
            Self::Month => {
                let first = anchor.with_day(1).context("Неверный месяц")?;
                let last = first
                    .checked_add_months(Months::new(1))
                    .and_then(|next| next.pred_opt())
                    .context("Неверный месяц")?;
                (first, last)
            }
            Self::Year => (
                NaiveDate::from_ymd_opt(anchor.year(), 1, 1).context("Неверный год")?,
                NaiveDate::from_ymd_opt(anchor.year(), 12, 31).context("Неверный год")?,
            ),
        };
        ensure!(
            bounds.0.year() > 0 && bounds.1.year() <= 9999,
            "Период выходит за диапазон дат архива"
        );
        Ok(bounds)
    }
}

impl fmt::Display for Period {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(self.name())
    }
}

impl FromStr for Period {
    type Err = anyhow::Error;
    fn from_str(name: &str) -> Result<Self> {
        match name {
            "day" => Ok(Self::Day),
            "week" => Ok(Self::Week),
            "month" => Ok(Self::Month),
            "year" => Ok(Self::Year),
            _ => bail!("Период: day, week, month или year"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PosterRange {
    period: Period,
    first: NaiveDate,
    last: NaiveDate,
}

impl PosterRange {
    pub fn calendar(period: Period, anchor: NaiveDate) -> Result<Self> {
        let (first, last) = period.dates(anchor)?;
        Ok(Self {
            period,
            first,
            last,
        })
    }

    /// Render inclusive dates using the weekly poster layout.
    pub fn week(first: NaiveDate, last: NaiveDate) -> Result<Self> {
        ensure!(first <= last, "Дата начала позже даты окончания");
        ensure!(
            first.year() > 0 && last.year() <= 9999,
            "Период выходит за диапазон дат архива"
        );
        Ok(Self {
            period: Period::Week,
            first,
            last,
        })
    }

    pub fn rolling_week(today: NaiveDate) -> Result<Self> {
        Self::week(
            today
                .checked_sub_days(Days::new(6))
                .context("Неверная неделя")?,
            today,
        )
    }

    pub fn period(self) -> Period {
        self.period
    }

    pub fn dates(self) -> (NaiveDate, NaiveDate) {
        (self.first, self.last)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PosterFormat {
    Html,
    Png,
    Jpeg,
}

impl PosterFormat {
    fn suffix(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Png => "png",
            Self::Jpeg => "jpeg",
        }
    }
}

impl FromStr for PosterFormat {
    type Err = anyhow::Error;
    fn from_str(name: &str) -> Result<Self> {
        match name {
            "html" => Ok(Self::Html),
            "png" => Ok(Self::Png),
            "jpeg" | "jpg" => Ok(Self::Jpeg),
            _ => bail!("Формат постера: html, png, jpg или jpeg"),
        }
    }
}

#[derive(Clone, Copy)]
pub struct WrappedOptions<'a> {
    pub style: &'a str,
    pub output: Option<&'a Path>,
    pub format: Option<PosterFormat>,
    pub themes_dir: Option<&'a Path>,
    pub assets_dir: Option<&'a Path>,
    pub seed: Option<u64>,
    pub artwork: Option<&'a YandexClient>,
}

#[derive(Clone, Copy)]
pub struct PosterOptions<'a> {
    pub style: &'a str,
    pub themes_dir: Option<&'a Path>,
    pub assets_dir: Option<&'a Path>,
    pub seed: Option<u64>,
    pub artwork: Option<&'a YandexClient>,
}

impl Default for PosterOptions<'_> {
    fn default() -> Self {
        WrappedOptions::default().into()
    }
}

impl<'a> From<WrappedOptions<'a>> for PosterOptions<'a> {
    fn from(options: WrappedOptions<'a>) -> Self {
        Self {
            style: options.style,
            themes_dir: options.themes_dir,
            assets_dir: options.assets_dir,
            seed: options.seed,
            artwork: options.artwork,
        }
    }
}

impl Default for WrappedOptions<'_> {
    fn default() -> Self {
        Self {
            style: "prism",
            output: None,
            format: None,
            themes_dir: None,
            assets_dir: None,
            seed: None,
            artwork: None,
        }
    }
}

/// List embedded and user-editable poster themes by identifier and title.
pub fn list_themes(
    themes_dir: Option<&Path>,
    assets_dir: Option<&Path>,
) -> Result<BTreeMap<String, String>> {
    Ok(Resources::new(themes_dir, assets_dir)?.list())
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn value(item: &Value, key: &str) -> usize {
    item[key].as_u64().unwrap_or_default() as usize
}

fn number(n: usize) -> String {
    let text = n.to_string();
    let mut formatted = String::new();
    for (index, character) in text.chars().enumerate() {
        if index > 0 && (text.len() - index) % 3 == 0 {
            formatted.push('\u{a0}');
        }
        formatted.push(character);
    }
    formatted
}

fn plural(count: usize, forms: [&str; 3]) -> &str {
    match (count % 100, count % 10) {
        (11..=14, _) => forms[2],
        (_, 1) => forms[0],
        (_, 2..=4) => forms[1],
        _ => forms[2],
    }
}

fn empty(theme: &Theme, message: &str) -> Result<String> {
    theme.render("empty.html", &vars([("text", escape(message))]))
}

const NO_DATA: &str = "За этот период данных нет.";

fn thumb(theme: &Theme, image: Option<&str>) -> Result<String> {
    match image {
        Some(image) => theme.render("image.html", &vars([("image", escape(image))])),
        None => theme.render("placeholder.html", &vars([])),
    }
}

const TRACK_TURNS: [(f64, f64); 5] = [
    (8.0, 10.0),
    (-8.0, -5.0),
    (-11.0, -9.0),
    (3.0, 5.0),
    (5.5, 7.5),
];
const SOURCE_TURNS: [(f64, f64); 6] = [
    (-3.0, -2.0),
    (2.5, 3.4),
    (0.5, 1.6),
    (-3.8, -2.8),
    (1.8, 2.6),
    (-1.6, -0.5),
];

fn card_turn((min, max): (f64, f64), rng: &mut StdRng) -> String {
    let angle = rng.random_range(min..=max);
    format!("{angle:.2}deg")
}

fn track_artists(item: &Value) -> String {
    rows(&item["artists"])
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(" · ")
}

#[derive(Clone, Copy)]
enum RankingValue {
    Entries,
    ArtistActivity,
}

impl RankingValue {
    fn label(self) -> &'static str {
        match self {
            Self::Entries => "Записи",
            Self::ArtistActivity => "Треки и время",
        }
    }

    fn format(self, item: &Value) -> String {
        match self {
            Self::Entries => number(value(item, "entries")),
            Self::ArtistActivity => {
                let duration = item["track_duration_ms"].as_u64().unwrap_or_default();
                let minutes = duration / 60_000;
                let time = match (duration, minutes / 60, minutes % 60) {
                    (0, _, _) => "—".into(),
                    (_, 0, 0) => "<\u{a0}1\u{a0}мин".into(),
                    (_, 0, minutes) => format!("{minutes}\u{a0}мин"),
                    (_, hours, 0) => format!("{hours}\u{a0}ч"),
                    (_, hours, minutes) => format!("{hours}\u{a0}ч\u{a0}{minutes}\u{a0}мин"),
                };
                let tracks = value(item, "unique_tracks");
                let label = plural(tracks, ["трек", "трека", "треков"]);
                format!("{}\u{a0}{label}\u{a0}{time}", number(tracks))
            }
        }
    }
}

fn ranked(
    theme: &Theme,
    items: &[Value],
    field: &str,
    fallback: &str,
    metric: RankingValue,
    mut illustrations: Option<(&Artwork, &mut StdRng)>,
) -> Result<String> {
    if items.is_empty() {
        return empty(theme, NO_DATA);
    }
    let mut list = String::new();
    for (item, turn) in items.iter().zip(TRACK_TURNS) {
        let name = item[field]
            .as_str()
            .filter(|value| !value.is_empty())
            .unwrap_or(fallback);
        let subtitle = track_artists(item);
        let detail = if subtitle.is_empty() {
            String::new()
        } else {
            theme.render("subtitle.html", &vars([("text", escape(&subtitle))]))?
        };
        let (image, turn) = match &mut illustrations {
            Some((artwork, rng)) => (
                thumb(
                    theme,
                    item["track_id"]
                        .as_str()
                        .and_then(|id| artwork.get(id))
                        .and_then(|(_, image)| image.as_deref()),
                )?,
                card_turn(turn, rng),
            ),
            None => (String::new(), "0deg".into()),
        };
        list.push_str(&theme.render(
            "ranking-item.html",
            &vars([
                ("thumb", image),
                ("name", escape(name)),
                ("detail", detail),
                ("entries", escape(&metric.format(item))),
                ("turn", turn),
                ("title_length", name.chars().count().to_string()),
                ("detail_length", subtitle.chars().count().to_string()),
            ]),
        )?);
    }
    theme.render(
        "ranking.html",
        &vars([
            ("items", list),
            ("metric", metric.label().into()),
            (
                "classes",
                if illustrations.is_some() {
                    "ranking illustrated"
                } else {
                    "ranking"
                }
                .into(),
            ),
        ]),
    )
}

fn discovery_tracks(theme: &Theme, items: &[Value]) -> Result<String> {
    let mut tracks = String::new();
    for item in items {
        let name = item["title"]
            .as_str()
            .filter(|text| !text.is_empty())
            .unwrap_or("Трек без названия");
        let mut artists = track_artists(item);
        if artists.is_empty() {
            artists = "Исполнитель неизвестен".into();
        }
        tracks.push_str(&theme.render(
            "discovery-track.html",
            &vars([
                ("name", escape(name)),
                ("artists", escape(&artists)),
                ("title_length", name.chars().count().to_string()),
                ("detail_length", artists.chars().count().to_string()),
            ]),
        )?);
    }
    theme.render("discovery-tracks.html", &vars([("tracks", tracks)]))
}

fn context_label(kind: &str) -> &str {
    match kind {
        "my_wave" => "Моя волна",
        "track_wave" => "Волна по треку",
        "playlist_wave" => "Волна по плейлисту",
        "preset_wave" => "Настроения и занятия",
        "other_wave" => "Другие волны",
        "playlist" => "Плейлист",
        "album" => "Альбом",
        "search" => "Поиск",
        "" => "Контекст неизвестен",
        other => other,
    }
}

struct Source<'a> {
    kind: &'a str,
    id: String,
    entries: usize,
}

impl Source<'_> {
    fn is_station(&self) -> bool {
        matches!(self.kind, "preset_wave" | "other_wave")
    }

    fn label(&self) -> &str {
        match WavePreset::from_seed(&self.id) {
            Some(WavePreset::Mood) => "Волна по настроению",
            Some(WavePreset::Activity) => "Волна по занятию",
            None if self.is_station() => "Волна",
            None => context_label(self.kind),
        }
    }
}

fn context_sources(items: &[Value]) -> Vec<Source<'_>> {
    let mut counts = BTreeMap::<_, usize>::new();
    for item in items {
        let kind = item["type"].as_str().unwrap_or_default();
        let seed = item["seed"].as_str().unwrap_or_default();
        let id = match kind {
            "track_wave" => seed
                .strip_prefix("track:")
                .and_then(|id| id.split(':').next())
                .map(str::to_owned),
            "playlist_wave" => seed
                .strip_prefix("playlist:")
                .and_then(|id| id.split_once('_'))
                .filter(|(owner, kind)| !owner.is_empty() && !kind.is_empty())
                .map(|(owner, kind)| format!("{owner}:{kind}")),
            "playlist" => item["playlist_uid"]
                .as_str()
                .zip(item["playlist_kind"].as_str())
                .filter(|(owner, kind)| !owner.is_empty() && !kind.is_empty())
                .map(|(owner, kind)| format!("{owner}:{kind}")),
            "preset_wave" | "other_wave" => seed
                .split_once(':')
                .filter(|(kind, tag)| !kind.is_empty() && !tag.is_empty())
                .map(|_| seed.to_owned()),
            _ => None,
        };
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            *counts.entry((kind, id)).or_default() += value(item, "entries");
        }
    }
    let mut ranked: Vec<_> = counts
        .into_iter()
        .map(|((kind, id), entries)| Source { kind, id, entries })
        .collect();
    ranked.sort_by_key(|source| Reverse(source.entries));
    ranked.truncate(SOURCE_TURNS.len());
    ranked
}

fn sources(
    theme: &Theme,
    items: &[Source<'_>],
    covers: &CatalogArtwork,
    rng: &mut StdRng,
) -> Result<String> {
    if items.is_empty() {
        return Ok(String::new());
    }
    let mut list = String::new();
    for (item, turn) in items.iter().zip(SOURCE_TURNS) {
        let wave = covers.waves.get(&item.id).filter(|_| item.is_station());
        let found = if item.kind == "track_wave" {
            covers.tracks.get(&item.id)
        } else if !item.is_station() {
            covers.playlists.get(&item.id)
        } else {
            None
        };
        let (title, image) = match wave {
            Some(wave) => (wave.title.as_deref(), wave.image.as_deref()),
            None => found
                .map(|(name, image)| (name.as_deref(), image.as_deref()))
                .unwrap_or_default(),
        };
        let title = title.filter(|name| !name.is_empty());
        let label = item.label();
        let name = title.unwrap_or(label);
        let subtitle = match title {
            Some(title) if title != label => label,
            None if !item.is_station() => &item.id,
            _ => "",
        };
        let detail = if subtitle.is_empty() {
            String::new()
        } else {
            theme.render("subtitle.html", &vars([("text", escape(subtitle))]))?
        };
        let background = wave.and_then(|wave| wave.background_color.as_deref());
        let image = if let (true, Some(image)) = (item.is_station(), image) {
            theme.render(
                "wave-image.html",
                &vars([
                    ("image", escape(image)),
                    ("color", background.unwrap_or("#393350").into()),
                ]),
            )?
        } else if item.is_station() {
            let style = match item.id.as_str() {
                "activity:fall-asleep" => "sleep",
                "mood:sad" | "settingMoodEnergy:sad" => "rain",
                _ => "generic",
            };
            theme.render(
                "wave-placeholder.html",
                &vars([
                    ("style", style.into()),
                    (
                        "background",
                        background
                            .map_or_else(String::new, |color| format!("--wave-background:{color}")),
                    ),
                ]),
            )?
        } else {
            thumb(theme, image)?
        };
        list.push_str(&theme.render(
            "source-item.html",
            &vars([
                ("name", escape(name)),
                ("detail", detail),
                ("thumb", image),
                ("entries", number(item.entries)),
                ("turn", card_turn(turn, rng)),
                ("title_length", name.chars().count().to_string()),
                ("detail_length", subtitle.chars().count().to_string()),
            ]),
        )?);
    }
    theme.render("sources.html", &vars([("items", list)]))
}

fn bars(theme: &Theme, values: &[(String, usize)]) -> Result<String> {
    if values.is_empty() {
        return empty(theme, NO_DATA);
    }
    let max = values
        .iter()
        .map(|(_, value)| *value)
        .max()
        .unwrap_or(1)
        .max(1);
    let mut items = String::new();
    for (label, value) in values {
        items.push_str(&theme.render(
            "bar.html",
            &vars([
                ("label", escape(label)),
                ("entries", number(*value)),
                ("fill", percent(*value as f64 / max as f64)),
            ]),
        )?);
    }
    theme.render("bars.html", &vars([("items", items)]))
}

fn columns(
    theme: &Theme,
    labels: &[impl AsRef<str>],
    points: &[Option<usize>],
    two_rows: bool,
) -> Result<String> {
    if points.iter().all(Option::is_none) {
        return empty(theme, NO_DATA);
    }
    let max = points.iter().flatten().copied().max().unwrap_or(1).max(1);
    let row_size = if two_rows {
        labels.len().div_ceil(2)
    } else {
        labels.len()
    };
    let mut chart = String::new();
    for (labels, points) in labels.chunks(row_size).zip(points.chunks(row_size)) {
        let mut columns = String::new();
        for (label, value) in labels.iter().zip(points) {
            let label = label.as_ref();
            let entries = value.map(number).unwrap_or_else(|| "—".into());
            let tooltip = if value.is_some() {
                format!("{label}: {entries} просл.")
            } else {
                format!("{label}: нет данных")
            };
            columns.push_str(&theme.render(
                "column.html",
                &vars([
                    ("value_length", entries.chars().count().to_string()),
                    ("entries", entries),
                    ("tooltip", escape(&tooltip)),
                    (
                        "missing",
                        if value.is_none() { "missing" } else { "" }.into(),
                    ),
                    (
                        "fill",
                        percent(value.unwrap_or_default() as f64 / max as f64),
                    ),
                    ("label", escape(label)),
                ]),
            )?);
        }
        chart.push_str(&theme.render(
            "column-chart.html",
            &vars([("columns", columns), ("count", row_size.to_string())]),
        )?);
    }
    Ok(chart)
}

fn note(theme: &Theme, text: &str) -> Result<String> {
    theme.render("note.html", &vars([("text", escape(text))]))
}

fn day_of(row: &Value) -> Result<NaiveDate> {
    parse_date(row["date"].as_str().context("В отчёте нет даты записи")?)
}

fn activity(
    theme: &Theme,
    days: &[Value],
    period: Period,
    (first, last): (NaiveDate, NaiveDate),
) -> Result<String> {
    if days.is_empty() {
        return empty(theme, "За этот период в архиве нет дней.");
    }
    let mut days: Vec<_> = days
        .iter()
        .map(|row| Ok((day_of(row)?, value(row, "entries"))))
        .collect::<Result<_>>()?;
    let monthly = period == Period::Month;
    let chart = if monthly || (period == Period::Week && (last - first).num_days() < 7) {
        let day_values: BTreeMap<_, _> = days.iter().copied().collect();
        let weekdays = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];
        let (labels, points): (Vec<_>, Vec<_>) = first
            .iter_days()
            .take_while(|day| *day <= last)
            .map(|day| {
                let label = if monthly {
                    day.day().to_string()
                } else {
                    weekdays[day.weekday().num_days_from_monday() as usize].into()
                };
                (label, day_values.get(&day).copied())
            })
            .unzip();
        columns(theme, &labels, &points, monthly)?
    } else {
        days.sort_by_key(|(date, entries)| (std::cmp::Reverse(*entries), *date));
        let values: Vec<_> = days
            .iter()
            .take(5)
            .map(|(date, value)| (date.format("%d.%m").to_string(), *value))
            .collect();
        bars(theme, &values)?
    };
    let (peak, entries) = days
        .into_iter()
        .max_by_key(|(date, entries)| (*entries, std::cmp::Reverse(*date)))
        .unwrap();
    let caption = if entries == 0 {
        empty(theme, "В наблюдавшиеся дни записей не было.")?
    } else {
        let mut text = format!("Самый активный день · {}", peak.format("%d.%m"));
        if monthly {
            text.push_str(&format!(" · {} просл.", number(entries)));
        }
        note(theme, &text)?
    };
    Ok(caption + &chart)
}

struct Poster<'a> {
    theme: &'a Theme,
    period: Period,
    bounds: (NaiveDate, NaiveDate),
    report: &'a Value,
    source_info: &'a [Source<'a>],
    covers: &'a CatalogArtwork,
}

impl Poster<'_> {
    fn extra_cards(&self, slots: &[&str]) -> Result<Vec<(&'static str, String)>> {
        let highlights = &self.report["period_highlights"];
        let mut cards = Vec::new();
        let grouped = slots.contains(&"extras");
        let requested = |slot| grouped || slots.contains(&slot);
        let tracks = value(highlights, "new_tracks");
        let artists = value(highlights, "new_artists");
        if requested("extra_discoveries") && (tracks > 0 || artists > 0) {
            let top_tracks = rows(&highlights["top_new_tracks"]);
            let top_tracks = if top_tracks.is_empty() {
                String::new()
            } else {
                discovery_tracks(self.theme, top_tracks)?
            };
            cards.push((
                "extra_discoveries",
                self.theme.render(
                    "extra-discoveries.html",
                    &vars([
                        ("tracks", number(tracks)),
                        ("artists", number(artists)),
                        ("top_tracks", top_tracks),
                        (
                            "track_label",
                            plural(tracks, ["новый трек", "новых трека", "новых треков"]).into(),
                        ),
                        (
                            "artist_label",
                            plural(
                                artists,
                                [
                                    "новый исполнитель",
                                    "новых исполнителя",
                                    "новых исполнителей",
                                ],
                            )
                            .into(),
                        ),
                    ]),
                )?,
            ));
        }
        let returned = &highlights["returned"];
        let unexpected = &highlights["unexpected"];
        let combined = requested("extra_returned")
            && requested("extra_unexpected")
            && !returned.is_null()
            && returned["track_id"] == unexpected["track_id"];
        for (slot, kind, heading, item) in [
            ("extra_returned", "returned", "Вернувшийся трек", returned),
            (
                "extra_unexpected",
                "unexpected",
                "Неожиданный трек",
                unexpected,
            ),
        ] {
            let Some(id) = item["track_id"].as_str() else {
                continue;
            };
            if !requested(slot) || (combined && kind == "unexpected") {
                continue;
            }
            let title = item["title"]
                .as_str()
                .filter(|title| !title.is_empty())
                .unwrap_or("Трек без названия");
            let artists = track_artists(item);
            let mut facts = Vec::new();
            if let Some(gap) = item["gap_days"].as_u64() {
                facts.push(format!("Перерыв {gap}\u{a0}дн."));
            }
            if (kind == "unexpected" || combined)
                && let (Some(genre), Some(share)) = (
                    unexpected["genre"].as_str(),
                    unexpected["genre_share"].as_f64(),
                )
            {
                let percent = format!("{:.1}", 100. * share);
                let percent = percent.trim_end_matches(".0").replace('.', ",");
                facts.push(format!("Редкий жанр: {genre} ({percent}%)"));
            }
            facts.push(format!("{}\u{a0}просл.", number(value(item, "entries"))));
            cards.push((
                slot,
                self.theme.render(
                    "extra-track.html",
                    &vars([
                        ("kind", kind.into()),
                        ("heading", heading.into()),
                        ("title", escape(title)),
                        ("title_length", title.chars().count().to_string()),
                        ("artists", escape(&artists)),
                        ("artist_length", artists.chars().count().to_string()),
                        ("facts", escape(&facts.join(" · "))),
                        (
                            "thumb",
                            thumb(
                                self.theme,
                                self.covers
                                    .tracks
                                    .get(id)
                                    .and_then(|(_, image)| image.as_deref()),
                            )?,
                        ),
                    ]),
                )?,
            ));
        }
        Ok(cards)
    }

    fn sections(
        &self,
        seed: u64,
        names: &[&str],
    ) -> Result<BTreeMap<&'static str, (&'static str, String)>> {
        let (theme, report) = (self.theme, self.report);
        let mut card_rng = StdRng::seed_from_u64(seed);
        let (first, last) = self.bounds;
        let days = rows(&report["by_day"]);
        let total_duration: usize = days.iter().map(|day| value(day, "track_duration_ms")).sum();
        let duration = match total_duration {
            0 => "—".into(),
            1..=59_999 => "< 1 мин".into(),
            _ => format!("{} мин", number(total_duration / 60_000)),
        };
        let coverage = match (days.first(), days.last()) {
            (Some(from), Some(to)) => {
                let (from, to) = (day_of(from)?, day_of(to)?);
                if (from, to) == (first, last) {
                    String::new()
                } else {
                    let mut dates = from.format("%d.%m").to_string();
                    if from != to {
                        dates.push_str(&format!(" — {}", to.format("%d.%m")));
                    }
                    note(theme, &format!("Данные за {dates}"))?
                }
            }
            _ => String::new(),
        };
        let summary = &report["summary"];
        let cover = theme.render(
            "cover.html",
            &vars([
                ("entries", number(value(summary, "entries"))),
                ("tracks", number(value(summary, "unique_tracks"))),
                ("artists", number(value(summary, "unique_artists"))),
                ("duration", escape(&duration)),
                ("coverage", coverage),
            ]),
        )?;
        let contexts: Vec<_> = rows(&report["context_types"])
            .iter()
            .take(5)
            .map(|item| {
                (
                    context_label(item["type"].as_str().unwrap_or_default()).to_owned(),
                    value(item, "entries"),
                )
            })
            .collect();
        let contexts = theme.render(
            "contexts.html",
            &vars([
                ("chart", bars(theme, &contexts)?),
                (
                    "sources",
                    sources(theme, self.source_info, self.covers, &mut card_rng)?,
                ),
            ]),
        )?;
        let mut tiles = BTreeMap::from([
            ("cover", ("Музыкальный итог", cover)),
            (
                "tracks",
                (
                    "Треки на повторе",
                    ranked(
                        theme,
                        rows(&report["top_tracks"]),
                        "title",
                        "Трек без названия",
                        RankingValue::Entries,
                        Some((&self.covers.tracks, &mut card_rng)),
                    )?,
                ),
            ),
            (
                "artists",
                (
                    "Главные голоса",
                    ranked(
                        theme,
                        rows(&report["top_artists_by_duration"]),
                        "name",
                        "Имя неизвестно",
                        RankingValue::ArtistActivity,
                        None,
                    )?,
                ),
            ),
            ("contexts", ("Откуда звучала музыка", contexts)),
        ]);
        if self.period != Period::Day {
            tiles.insert(
                "activity",
                (
                    "Пульс периода",
                    activity(theme, days, self.period, self.bounds)?,
                ),
            );
            tiles.insert(
                "genres",
                (
                    "Жанры альбомов",
                    ranked(
                        theme,
                        rows(&report["genres"]["top_genres"]),
                        "genre",
                        "Жанр неизвестен",
                        RankingValue::Entries,
                        None,
                    )?,
                ),
            );
        }
        if matches!(self.period, Period::Month | Period::Year) {
            tiles.insert(
                "albums",
                (
                    "Альбомы периода",
                    ranked(
                        theme,
                        rows(&report["top_albums"]),
                        "title",
                        "Альбом без названия",
                        RankingValue::Entries,
                        None,
                    )?,
                ),
            );
        }
        let months = rows(&report["by_month"]);
        if self.period == Period::Year {
            let counts: Vec<_> = months
                .iter()
                .map(|month| (value(month, "days_observed") > 0).then(|| value(month, "entries")))
                .collect();
            let month_chart = columns(
                theme,
                &[
                    "янв", "фев", "мар", "апр", "май", "июн", "июл", "авг", "сен", "окт", "ноя",
                    "дек",
                ],
                &counts,
                false,
            )?;
            tiles.insert("months", ("Год по месяцам", month_chart));
        }
        if names.contains(&"discoveries") {
            let mut discoveries = theme.render(
                "discoveries.html",
                &vars([
                    (
                        "tracks",
                        number(months.iter().map(|month| value(month, "new_tracks")).sum()),
                    ),
                    (
                        "artists",
                        number(months.iter().map(|month| value(month, "new_artists")).sum()),
                    ),
                ]),
            )?;
            let repeated = rows(&report["repeated_discoveries"]);
            if self.period == Period::Month && !repeated.is_empty() {
                discoveries.push_str(&discovery_tracks(theme, repeated)?);
            }
            tiles.insert("discoveries", ("Музыкальные открытия", discoveries));
        }
        Ok(tiles)
    }

    fn render(&self, layout: &LayoutTemplate, style: &str, seed: u64) -> Result<Vars> {
        let theme = self.theme;
        let period = self.period;
        let (first, last) = self.bounds;
        let date_range = if first == last {
            first.format("%d.%m.%Y").to_string()
        } else {
            format!("{} — {}", first.format("%d.%m.%Y"), last.format("%d.%m.%Y"))
        };
        let label = format!("{} / {date_range}", period.label());
        let positioning = if layout.custom_positioning {
            "template"
        } else {
            "generated"
        };
        let mut rng = StdRng::seed_from_u64(seed);
        let mut settings = theme.settings.clone();
        settings.resolve(&mut rng);
        let cards = self.extra_cards(&layout.extra_slots)?;
        let grouped = layout.extra_slots.contains(&"extras") && !cards.is_empty();
        let mut extras: Vec<_> = if grouped {
            vec![(
                "extras",
                cards.len(),
                cards.into_iter().map(|(_, body)| body).collect::<String>(),
            )]
        } else {
            cards
                .into_iter()
                .map(|(name, body)| (name, 1, body))
                .collect()
        };
        let extra_names: Vec<_> = extras.iter().map(|&(name, _, _)| name).collect();
        let rows = if grouped {
            geometry::DAY_WITH_EXTRAS
        } else {
            layout.rows
        };
        let mut names = geometry::names(layout.rows);
        let contents = self.sections(seed, &names)?;
        let mut shapes = geometry::shapes(
            rows,
            period,
            if grouped { &[] } else { &extra_names },
            &settings,
            &mut rng,
        );
        let mut poster_style = theme.render("poster-style.txt", &settings.poster_vars())?;
        if !layout.custom_positioning
            && let Some(stack) = shapes.remove("week_genres_stack")
        {
            poster_style.push(';');
            poster_style.push_str(&theme.render("week-genres-stack-style.txt", &stack)?);
        }
        let mut appearances = geometry::appearances(&names, &settings, &mut rng);
        appearances.extend(geometry::appearances(&extra_names, &settings, &mut rng));
        names.extend(extra_names);
        let mut tiles: Vars = layout
            .extra_slots
            .iter()
            .map(|&name| (name.into(), String::new()))
            .collect();
        for (name, (pattern, variables)) in names.iter().zip(appearances) {
            let title = settings
                .sections
                .get(*name)
                .and_then(|sub| sub.title.as_deref());
            let mut merged = shapes.remove(name).unwrap();
            merged.extend(variables);
            let style = theme.render("tile-style.txt", &merged)?;
            if let Some((_, count, body)) = extras.iter_mut().find(|extra| extra.0 == *name) {
                let (template, default) = match *name {
                    "extra_discoveries" => ("extra-tile.html", "Музыкальные открытия"),
                    "extra_returned" => ("extra-tile.html", "Вернувшийся трек"),
                    "extra_unexpected" => ("extra-tile.html", "Неожиданный трек"),
                    _ => ("extras-tile.html", "Дополнительные карточки"),
                };
                let tile = theme.render(
                    template,
                    &vars([
                        ("name", (*name).into()),
                        ("style", escape(&style)),
                        ("pattern_class", pattern),
                        ("title", escape(title.unwrap_or(default))),
                        ("count", count.to_string()),
                        ("body", std::mem::take(body)),
                    ]),
                )?;
                tiles.insert((*name).to_owned(), tile);
                continue;
            }
            let (default, body) = &contents[name];
            let is_cover = *name == "cover";
            let label = if is_cover {
                theme.render("label.html", &vars([("text", escape(&label))]))?
            } else {
                String::new()
            };
            let tile = theme.render(
                "tile.html",
                &vars([
                    ("name", (*name).into()),
                    ("pattern_class", pattern),
                    ("style", escape(&style)),
                    ("label", label),
                    ("heading", if is_cover { "h1" } else { "h2" }.into()),
                    ("title", escape(title.unwrap_or(default))),
                    ("body", body.clone()),
                ]),
            )?;
            tiles.insert((*name).to_owned(), tile);
        }
        let html = substitute(layout.source.trim_start_matches('\u{feff}').trim(), &tiles)?;
        markup::fragment_text(&html).with_context(|| format!("Шаблон layout-{period}.html"))?;
        Ok(vars([
            ("css", theme.css.clone()),
            ("period", period.to_string()),
            ("theme", style.into()),
            ("label", escape(&label)),
            ("date_range", escape(&date_range)),
            ("layout", html),
            ("positioning", positioning.into()),
            ("body_class", String::new()),
            ("style", escape(&poster_style)),
        ]))
    }
}

/// Generate a self-contained HTML or a 3840 × 2160 PNG/JPEG poster. An API
/// client is only needed when downloading current catalog artwork.
pub async fn generate_wrapped(
    archive: impl AsRef<Path>,
    period: Period,
    anchor: NaiveDate,
    options: WrappedOptions<'_>,
) -> Result<PathBuf> {
    let archive = archive.as_ref();
    let poster = render_poster(
        archive,
        PosterRange::calendar(period, anchor)?,
        options.into(),
    )
    .await?;
    let path = options.output.map(Path::to_owned).unwrap_or_else(|| {
        poster.default_output(archive, options.format.unwrap_or(PosterFormat::Html))
    });
    poster.save(&path, options.format).await?;
    Ok(path)
}

/// Build a poster without writing a file. Reloads theme files for each request.
pub async fn render_poster(
    archive: impl AsRef<Path>,
    range: PosterRange,
    options: PosterOptions<'_>,
) -> Result<RenderedPoster> {
    let (period, bounds) = (range.period(), range.dates());
    let archive = archive.as_ref().to_owned();
    let resources = Resources::new(options.themes_dir, options.assets_dir)?;
    let report = tokio::task::spawn_blocking(move || {
        compute_metrics_with_details(
            archive,
            MetricsOptions {
                start_date: Some(bounds.0),
                end_date: Some(bounds.1),
                limit: 5,
                include_all_contexts: true,
            },
            match period {
                Period::Day | Period::Week => MetricsDetails::PeriodHighlights,
                Period::Month => MetricsDetails::MonthlyDiscoveries,
                _ => MetricsDetails::Standard,
            },
        )
    })
    .await??;
    let source_info = context_sources(rows(&report["top_contexts"]));
    let covers = if let Some(api) = options.artwork {
        let mut tracks: BTreeSet<_> = rows(&report["top_tracks"])
            .iter()
            .filter_map(|row| row["track_id"].as_str().map(str::to_owned))
            .collect();
        tracks.extend(
            source_info
                .iter()
                .filter(|source| source.kind == "track_wave")
                .map(|source| source.id.clone()),
        );
        tracks.extend(["returned", "unexpected"].into_iter().filter_map(|kind| {
            report["period_highlights"][kind]["track_id"]
                .as_str()
                .map(str::to_owned)
        }));
        let playlists = source_info
            .iter()
            .filter(|source| matches!(source.kind, "playlist" | "playlist_wave"))
            .map(|source| source.id.clone())
            .collect();
        let waves = source_info
            .iter()
            .filter(|source| source.is_station())
            .map(|source| {
                let albums = rows(&report["wave_album_covers"][&source.id])
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                (source.id.clone(), albums)
            })
            .collect();
        artwork::fetch(api, tracks, playlists, waves).await
    } else {
        CatalogArtwork::default()
    };
    let seed = options.seed.unwrap_or_else(rand::random);
    let layout_name = format!("layout-{period}.html");
    let render = |theme: &Theme, layout: &LayoutTemplate, style: &str| {
        Poster {
            theme,
            period,
            bounds,
            report: &report,
            source_info: &source_info,
            covers: &covers,
        }
        .render(layout, style, seed)
    };
    let requested = resources.load(options.style).and_then(|theme| {
        let (layout, warning) = match theme.layout(&layout_name, period) {
            Ok(layout) => (layout, None),
            Err(error) => (
                Theme::standard_layout(&layout_name, period)?,
                Some(format!(
                    "Тема {}. Применена штатная компоновка. {error:#}",
                    options.style
                )),
            ),
        };
        Ok((render(&theme, &layout, options.style)?, warning))
    });
    let (page, style, warning) = match requested {
        Ok((page, warning)) => (page, options.style.to_owned(), warning),
        Err(error) => {
            let fallback = Resources::built_in().load("prism")?;
            let layout = fallback.layout(&layout_name, period)?;
            (
                render(&fallback, &layout, "prism")?,
                "prism".to_owned(),
                Some(format!(
                    "Тема {}. Применена штатная тема «Призма». {error:#}",
                    options.style
                )),
            )
        }
    };
    Ok(RenderedPoster {
        range,
        style,
        seed,
        warning,
        has_data: value(&report["summary"], "entries") > 0,
        page,
    })
}

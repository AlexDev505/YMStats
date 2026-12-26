use std::fs;
use std::path::Path;

use anyhow::Result;
use rusqlite::Connection;

use super::*;

fn archive(path: &Path) -> Result<()> {
    let db = Connection::open(path)?;
    db.execute_batch(include_str!("../schema.sql"))?;
    db.pragma_update(None, "application_id", i32::from_be_bytes(*b"YMST"))?;
    db.pragma_update(None, "user_version", crate::SCHEMA_VERSION)?;
    db.execute_batch(
        "INSERT INTO tracks VALUES ('1', 'Outside the range', 30000),
             ('2', 'First track', 60000), ('3', 'Last track', 120000);
         INSERT INTO history_entries VALUES
             ('a', '2026-12-08', '1', '1', NULL, NULL, '2026-12-08T01:00:00+00:00'),
             ('b', '2026-12-09', '2', '2', NULL, NULL, '2026-12-09T01:00:00+00:00'),
             ('c', '2026-12-15', '3', '3', NULL, NULL, '2026-12-15T01:00:00+00:00');",
    )?;
    Ok(())
}

#[tokio::test]
async fn daily_highlights_fit_optional_theme_slot_and_use_archive_history() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    for (id, genre, plays, previous) in [
        ("return", "rock", 12, Some("2026-10-29")),
        ("pop", "pop", 12, Some("2026-12-14")),
        ("jazz", "jazz", 3, Some("2026-12-14")),
        ("too-few", "folk", 2, Some("2026-10-01")),
        ("new", "pop", 5, None),
        ("quiet", "pop", 2, None),
        ("loud", "pop", 3, None),
    ] {
        db.execute("INSERT INTO tracks VALUES (?1, ?1, 180000)", [id])?;
        db.execute(
            "INSERT INTO artists VALUES (?1, ?2)",
            (id, format!("Artist {id}")),
        )?;
        db.execute("INSERT INTO track_artists VALUES (?1, ?1)", [id])?;
        db.execute("INSERT INTO album_genres VALUES (?1, ?2)", (id, genre))?;
        if let Some(date) = previous {
            db.execute(
                "INSERT INTO history_entries VALUES (?1, ?2, ?1, ?1, ?1, NULL, ?2)",
                (id, date),
            )?;
        }
        for play in 0..plays {
            db.execute(
                "INSERT INTO history_entries VALUES
                    (?1, '2026-12-15', ?2, ?2, ?2, NULL, '2026-12-15T01:00:00+00:00')",
                (format!("{id}-{play}"), id),
            )?;
        }
    }
    let themes = dir.path().join("themes");
    let theme = themes.join("custom");
    let templates = theme.join("templates");
    fs::create_dir_all(&templates)?;
    fs::write(theme.join("theme.json"), r#"{"name":"Custom"}"#)?;
    let layout = templates.join("layout-day.html");
    let render = async |style, date| {
        render_poster(
            &path,
            PosterRange::calendar(Period::Day, parse_date(date)?)?,
            PosterOptions {
                style,
                themes_dir: Some(&themes),
                seed: Some(42),
                ..Default::default()
            },
        )
        .await
    };
    let day = render("prism", "2026-12-15").await?.html()?;
    assert_eq!(day.matches("<article class=\"extra-card").count(), 3);
    for slot in ["extra_discoveries", "extra_returned", "extra_unexpected"] {
        assert!(day.contains(&format!("class=\"tile extra-tile {slot} ")));
    }
    assert!(day.contains("Перерыв 47\u{a0}дн."));
    assert!(day.contains("Редкий жанр: jazz (7,7%)"));
    assert!(day.contains("<strong>4</strong> новых трека"));
    assert!(day.contains("<strong>3</strong> новых исполнителя"));
    let (_, discoveries) = day
        .split_once("class=\"extra-card extra-discoveries\"")
        .unwrap();
    let (discoveries, _) = discoveries.split_once("</article>").unwrap();
    assert_eq!(discoveries.matches("<li ").count(), 3);
    let first = discoveries.find(">new</b>").unwrap();
    let second = discoveries.find(">loud</b>").unwrap();
    let third = discoveries.find(">quiet</b>").unwrap();
    assert!(first < second && second < third);
    assert!(discoveries.contains(">Artist loud</small>"));
    assert!(!discoveries.contains("Last track"));

    fs::write(
        &layout,
        "<div class='custom-layout'>$cover $tracks $artists $contexts</div>",
    )?;
    let old_theme = render("custom", "2026-12-15").await?;
    assert_eq!(old_theme.warning(), None);
    assert!(!old_theme.html()?.contains("class=\"tile extras "));

    fs::write(
        &layout,
        "<div class='custom-layout'>$cover $tracks $extras $artists $contexts</div>",
    )?;
    let custom = render("custom", "2026-12-15").await?;
    assert_eq!(custom.warning(), None);
    let custom = custom.html()?;
    assert!(
        custom.find("class=\"tile extras ").unwrap()
            < custom.find("class=\"tile artists ").unwrap()
    );
    let empty = render("custom", "2026-12-16").await?;
    assert_eq!(empty.warning(), None);
    assert!(!empty.html()?.contains("class=\"tile extras "));

    fs::write(
        &layout,
        "$cover $tracks $artists $contexts <div title=\"$extras\"></div>",
    )?;
    assert!(render("custom", "2026-12-15").await?.warning().is_some());

    fs::write(
        &layout,
        "$cover $tracks $artists $extra_unexpected $contexts $extra_discoveries",
    )?;
    let custom = render("custom", "2026-12-15").await?;
    assert_eq!(custom.warning(), None);
    let custom = custom.html()?;
    let unexpected = custom
        .find("class=\"tile extra-tile extra_unexpected ")
        .unwrap();
    let contexts = custom.find("class=\"tile contexts ").unwrap();
    let discoveries = custom
        .find("class=\"tile extra-tile extra_discoveries ")
        .unwrap();
    assert!(unexpected < contexts && contexts < discoveries);
    assert!(!custom.contains("class=\"tile extra-tile extra_returned "));
    assert!(
        !render("custom", "2026-12-16")
            .await?
            .html()?
            .contains("class=\"tile extra-tile ")
    );

    db.execute(
        "UPDATE history_entries SET date='2026-10-01' WHERE id='jazz'",
        [],
    )?;
    let combined = render("prism", "2026-12-15").await?.html()?;
    assert_eq!(combined.matches("<article class=\"extra-card").count(), 2);
    assert!(combined.contains("Перерыв 75\u{a0}дн. · Редкий жанр: jazz (7,7%)"));
    let custom = render("custom", "2026-12-15").await?.html()?;
    assert!(custom.contains("class=\"tile extra-tile extra_unexpected "));

    fs::write(
        &layout,
        "$cover $tracks $artists $contexts $extras $extra_discoveries",
    )?;
    assert!(render("custom", "2026-12-15").await?.warning().is_some());
    Ok(())
}

#[tokio::test]
async fn weekly_highlights_use_the_full_range_and_the_first_play_after_a_break() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    for (id, genre, previous, plays) in [
        ("return", "rock", Some("2026-10-29"), vec![10, 12, 15]),
        ("short-break", "pop", Some("2026-11-11"), vec![10, 12, 15]),
        ("jazz", "jazz", Some("2026-12-08"), vec![10, 12, 15]),
        ("rock", "rock", Some("2026-12-08"), vec![11; 19]),
        ("pop", "pop", Some("2026-12-08"), vec![14; 18]),
        ("discovery", "pop", None, vec![9, 9, 15]),
    ] {
        db.execute("INSERT INTO tracks VALUES (?1, ?1, 180000)", [id])?;
        db.execute("INSERT INTO artists VALUES (?1, ?1)", [id])?;
        db.execute("INSERT INTO track_artists VALUES (?1, ?1)", [id])?;
        db.execute("INSERT INTO album_genres VALUES (?1, ?2)", (id, genre))?;
        if let Some(date) = previous {
            db.execute(
                "INSERT INTO history_entries VALUES (?1, ?2, ?1, ?1, ?1, NULL, ?2)",
                (id, date),
            )?;
        }
        for (play, day) in plays.into_iter().enumerate() {
            let date = format!("2026-12-{day:02}");
            db.execute(
                "INSERT INTO history_entries VALUES (?1, ?2, ?3, ?3, ?3, NULL, ?2)",
                (format!("{id}-{play}"), date, id),
            )?;
        }
    }
    let range = PosterRange::rolling_week(parse_date("2026-12-15")?)?;
    let render = async |options| render_poster(&path, range, options).await;
    let stock = render(PosterOptions::default()).await?;
    assert_eq!(stock.warning(), None);
    let html = stock.html()?;
    assert_eq!(html.matches("class=\"tile extra-tile ").count(), 3);
    assert!(html.contains("<strong>3</strong> новых трека"));
    assert!(html.contains("class=\"ranking discovery-tracks\""));
    assert!(html.contains("Перерыв 42\u{a0}дн. · 3\u{a0}просл."));
    assert!(html.contains("Редкий жанр: jazz (6,1%) · 3\u{a0}просл."));

    let themes = dir.path().join("themes");
    let theme = themes.join("custom");
    let templates = theme.join("templates");
    fs::create_dir_all(&templates)?;
    fs::write(theme.join("theme.json"), r#"{"name":"Custom"}"#)?;
    let layout = templates.join("layout-week.html");
    let options = PosterOptions {
        style: "custom",
        themes_dir: Some(&themes),
        ..Default::default()
    };
    fs::write(
        &layout,
        "$cover $tracks $artists $activity $genres $contexts",
    )?;
    let legacy = render(options).await?;
    assert_eq!(legacy.warning(), None);
    assert!(!legacy.html()?.contains("class=\"tile extra-tile "));

    fs::write(
        &layout,
        "$cover $extra_unexpected $tracks $artists $activity $genres $contexts",
    )?;
    let named = render(options).await?;
    assert_eq!(named.warning(), None);
    let named = named.html()?;
    assert_eq!(named.matches("class=\"tile extra-tile ").count(), 1);
    assert!(
        named
            .find("class=\"tile extra-tile extra_unexpected ")
            .unwrap()
            < named.find("class=\"tile tracks ").unwrap()
    );

    db.execute("DELETE FROM history_entries WHERE id='return-0'", [])?;
    let without_return = render(PosterOptions::default()).await?.html()?;
    assert!(!without_return.contains("class=\"tile extra-tile extra_returned "));
    Ok(())
}

#[tokio::test]
async fn rolling_week_includes_both_dates_and_preserves_day_order() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    assert_eq!(crate::history_years(&path)?, [2026]);
    let end = parse_date("2026-12-15")?;
    let range = PosterRange::rolling_week(end)?;
    assert_eq!(range.dates(), (parse_date("2026-12-09")?, end));
    assert!(PosterRange::week(end, range.dates().0).is_err());

    let poster = render_poster(&path, range, PosterOptions::default()).await?;
    assert!(poster.has_data());
    assert_eq!(poster.warning(), None);
    let html = poster.html()?;
    assert!(html.contains("09.12.2026 — 15.12.2026"));
    assert!(html.contains("First track"));
    assert!(html.contains("Last track"));
    assert!(!html.contains("Outside the range"));
    let wednesday = html.find(">Ср<").unwrap();
    let tuesday = html.find(">Вт<").unwrap();
    assert!(wednesday < tuesday);
    let preview = poster.preview_html()?;
    assert!(preview.contains("<iframe sandbox referrerpolicy="));
    assert!(preview.contains("script-src &#x27;none&#x27;"));
    assert!(preview.contains("img-src data:; font-src data:"));

    let empty_year = PosterRange::calendar(Period::Year, parse_date("2025-01-01")?)?;
    let empty = render_poster(&path, empty_year, PosterOptions::default()).await?;
    assert!(!empty.has_data());
    assert!(empty.html()?.contains(NO_DATA));
    Ok(())
}

#[tokio::test]
async fn posters_use_six_distinct_sources_and_repeat_card_angles_with_the_seed() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    for (index, kind, playlist_kind, playlist_uid, seed) in [
        (0, "playlist", Some("10"), Some("100"), None),
        (1, "playlist", Some("10"), Some("100"), None),
        (2, "playlist", Some("20"), Some("100"), None),
        (3, "wave", None, None, Some("track:30")),
        (4, "wave", None, None, Some("track:40")),
        (5, "wave", None, None, Some("playlist:100_50")),
        (6, "wave", None, None, Some("playlist:100_60")),
        (7, "wave", None, None, Some("playlist:100_70")),
    ] {
        db.execute(
            "INSERT INTO contexts VALUES (?1, ?2, NULL, ?3, ?4, ?5)",
            rusqlite::params![index, kind, playlist_kind, playlist_uid, seed],
        )?;
        for play in index..8 {
            db.execute(
                "INSERT INTO history_entries VALUES
                 (?1, '2026-12-15', '3', '3', NULL, ?2, '2026-12-15T01:00:00+00:00')",
                rusqlite::params![format!("context-{index}-{play}"), index],
            )?;
        }
    }
    drop(db);

    let render = async |period, seed| {
        let range = PosterRange::calendar(period, parse_date("2026-12-15")?)?;
        let poster = render_poster(
            &path,
            range,
            PosterOptions {
                seed: Some(seed),
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(poster.warning(), None);
        poster.html()
    };
    let week = render(Period::Week, 42).await?;
    let source_list = week.split_once("<ul class=\"sources\">").unwrap().1;
    let source_list = source_list.split_once("</ul>").unwrap().0;
    assert_eq!(source_list.matches("<li ").count(), 6);
    assert_eq!(source_list.matches(">100:10<").count(), 1);
    assert!(source_list.contains(">100:60<"));
    assert!(!source_list.contains(">100:70<"));
    assert_eq!(render(Period::Week, 42).await?, week);
    let turns = |html: &str| {
        html.match_indices("style=\"--card-turn:")
            .map(|(index, prefix)| {
                html[index + prefix.len()..]
                    .split([';', '"'])
                    .next()
                    .unwrap()
                    .to_owned()
            })
            .filter(|angle| angle != "0deg")
            .collect::<Vec<_>>()
    };
    assert_eq!(turns(&week).len(), 7);
    assert_ne!(turns(&render(Period::Week, 43).await?), turns(&week));

    for period in [Period::Day, Period::Month, Period::Year] {
        let poster = render(period, 42).await?;
        let source_list = poster.split_once("<ul class=\"sources\">").unwrap().1;
        assert_eq!(
            source_list
                .split_once("</ul>")
                .unwrap()
                .0
                .matches("<li ")
                .count(),
            6
        );
    }
    Ok(())
}

#[tokio::test]
async fn archived_wave_presets_share_the_top_sources_and_have_offline_placeholders() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    for (id, kind, seed, plays) in [
        ("popular", "playlist", None, 6),
        ("mood-one", "wave", Some("mood:sad"), 3),
        ("mood-two", "wave", Some("mood:sad"), 2),
        ("rest", "wave", Some("activity:fall-asleep"), 4),
        ("unknown", "wave", Some("mood:archived"), 2),
        ("other", "wave", Some("genre:allrock"), 1),
    ] {
        db.execute(
            "INSERT INTO contexts VALUES (?1, ?2, NULL, '11', '100', ?3)",
            rusqlite::params![id, kind, seed],
        )?;
        for play in 0..plays {
            db.execute(
                "INSERT INTO history_entries VALUES
                 (?1, '2026-12-15', '3', '3', NULL, ?2, '2026-12-15T01:00:00+00:00')",
                rusqlite::params![format!("{id}-{play}"), id],
            )?;
        }
    }
    drop(db);

    let range = PosterRange::calendar(Period::Week, parse_date("2026-12-15")?)?;
    let html = render_poster(&path, range, PosterOptions::default())
        .await?
        .html()?;
    assert!(html.contains("Настроения и занятия</span><strong>11</strong>"));
    let (_, list) = html.split_once("<ul class=\"sources\">").unwrap();
    let (list, _) = list.split_once("</ul>").unwrap();
    let cards: Vec<_> = list.split("<li ").skip(1).collect();
    assert_eq!(cards.len(), 5);
    assert!(cards[0].contains(">Плейлист</b>"));
    assert!(cards[1].contains("wave-rain") && cards[1].contains("<strong>5</strong>"));
    assert!(cards[2].contains("wave-sleep") && cards[2].contains(">Волна по занятию</b>"));
    assert!(cards[3].contains("wave-generic") && cards[3].contains(">Волна по настроению</b>"));
    assert!(cards[4].contains("wave-generic") && cards[4].contains(">Волна</b>"));
    assert!(!list.contains("mood:archived"));
    Ok(())
}

#[test]
fn wave_title_and_cover_are_optional_independently() -> Result<()> {
    let theme = Resources::built_in().load("prism")?;
    let mut covers = CatalogArtwork::default();
    covers.waves.insert(
        "activity:relax".into(),
        artwork::WaveArtwork {
            title: Some("Отдыхаю".into()),
            ..Default::default()
        },
    );
    covers.waves.insert(
        "mood:sad".into(),
        artwork::WaveArtwork {
            image: Some("data:image/png;base64,dGVzdA==".into()),
            background_color: Some("#6FC3E0".into()),
            ..Default::default()
        },
    );
    let items = [
        Source {
            kind: "preset_wave",
            id: "activity:relax".into(),
            entries: 4,
        },
        Source {
            kind: "preset_wave",
            id: "mood:sad".into(),
            entries: 2,
        },
    ];
    let html = sources(&theme, &items, &covers, &mut StdRng::seed_from_u64(42))?;
    assert!(html.contains("wave-generic") && html.contains(">Отдыхаю</b>"));
    assert!(html.contains("data:image/png;base64,dGVzdA=="));
    assert!(html.contains("--wave-background:#6FC3E0"));
    assert!(html.contains(">Волна по настроению</b>"));
    assert!(!html.contains("wave-rain"));
    Ok(())
}

#[test]
fn wave_cover_candidates_come_from_albums_played_in_that_wave_and_period() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO albums VALUES
           ('a', 'First album', 2026, NULL, 'avatars.yandex.net/first/%%'),
           ('b', 'Second album', 2026, NULL, 'avatars.yandex.net/second/%%'),
           ('c', 'Unrelated', 2026, NULL, 'avatars.yandex.net/unrelated/%%');
         INSERT INTO contexts VALUES ('wave', 'wave', NULL, NULL, NULL, 'query-2-vibe:123'),
           ('other', 'q2v_wave', NULL, NULL, NULL, 'q2v:older-wave');
         INSERT INTO history_entries VALUES
           ('wave-1', '2026-12-15', '3', '3', 'a', 'wave', '2026-12-15T02:00:00+00:00'),
           ('wave-2', '2026-12-15', '3', '3', 'b', 'wave', '2026-12-15T02:10:00+00:00'),
           ('wave-3', '2026-12-15', '3', '3', 'b', 'wave', '2026-12-15T02:20:00+00:00'),
           ('wave-4', '2026-12-14', '3', '3', 'c', 'wave', '2026-12-14T02:00:00+00:00'),
           ('wave-5', '2026-12-15', '3', '3', 'c', 'other', '2026-12-15T02:00:00+00:00');",
    )?;
    drop(db);
    let date = parse_date("2026-12-15")?;
    let report = compute_metrics_with_details(
        &path,
        MetricsOptions {
            start_date: Some(date),
            end_date: Some(date),
            include_all_contexts: true,
            ..Default::default()
        },
        MetricsDetails::Standard,
    )?;
    assert_eq!(
        report["wave_album_covers"]["query-2-vibe:123"],
        serde_json::json!([
            "avatars.yandex.net/second/%%",
            "avatars.yandex.net/first/%%"
        ]),
    );
    assert_eq!(
        report["wave_album_covers"]["q2v:older-wave"],
        serde_json::json!(["avatars.yandex.net/unrelated/%%"])
    );
    Ok(())
}

#[tokio::test]
async fn monthly_discoveries_show_the_three_most_replayed_new_tracks_without_covers() -> Result<()>
{
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO tracks VALUES ('old', 'Already known', 60000), ('once', 'No repeat', 60000),
           ('first', 'Most replayed', 60000), ('second', 'Second most replayed', 60000),
           ('third', 'Third most replayed', 60000), ('fourth', 'Outside top three', 60000);
         INSERT INTO artists VALUES ('performer', 'Discovery performer');
         INSERT INTO track_artists SELECT id, 'performer' FROM tracks;
         INSERT INTO history_entries VALUES
           ('previous', '2026-01-10', 'old', 'old', NULL, NULL, '2026-01-10T01:00:00+00:00');",
    )?;
    for (track, plays) in [
        ("old", 12),
        ("first", 7),
        ("second", 5),
        ("third", 4),
        ("fourth", 3),
        ("once", 1),
    ] {
        for play in 0..plays {
            db.execute(
                "INSERT INTO history_entries VALUES
                 (?1, '2026-02-01', ?2, ?2, NULL, NULL, '2026-02-01T01:00:00+00:00')",
                rusqlite::params![format!("{track}-{play}"), track],
            )?;
        }
    }
    drop(db);

    let month = PosterRange::calendar(Period::Month, parse_date("2026-02-01")?)?;
    let html = render_poster(&path, month, PosterOptions::default())
        .await?
        .html()?;
    assert!(!html.contains("Новые треки на повторе"));
    let (_, list) = html
        .split_once("<ol class=\"ranking discovery-tracks\">")
        .unwrap();
    let (list, _) = list.split_once("</ol>").unwrap();
    assert_eq!(list.matches("<li ").count(), 3);
    assert_eq!(list.matches(">Discovery performer</small>").count(), 3);
    let titles = [
        "Most replayed",
        "Second most replayed",
        "Third most replayed",
    ];
    let [first, second, third] = titles.map(|title| list.find(&format!(">{title}</b>")).unwrap());
    assert!(first < second && second < third);
    for absent in [
        "Already known",
        "No repeat",
        "Outside top three",
        "<img",
        "<strong",
    ] {
        assert!(!list.contains(absent));
    }
    Ok(())
}

#[tokio::test]
async fn monthly_pulse_includes_each_day_and_distinguishes_missing_from_zero() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO day_snapshots VALUES
           ('2026-02-01', '2026-02-01T01:00:00+00:00'),
           ('2024-02-29', '2024-02-29T01:00:00+00:00'),
           ('2026-04-30', '2026-04-30T01:00:00+00:00'),
           ('2026-12-31', '2026-12-31T01:00:00+00:00');",
    )?;
    drop(db);

    for (anchor, days) in [
        ("2026-02-01", 28),
        ("2024-02-01", 29),
        ("2026-04-01", 30),
        ("2026-12-01", 31),
    ] {
        let range = PosterRange::calendar(Period::Month, parse_date(anchor)?)?;
        let html = render_poster(&path, range, PosterOptions::default())
            .await?
            .html()?;
        let (_, pulse) = html.split_once(">Пульс периода</h2>").unwrap();
        let (pulse, _) = pulse.split_once("</section>").unwrap();
        assert_eq!(pulse.matches("<li title=").count(), days);
        assert_eq!(pulse.matches("<ul class=\"column-chart\"").count(), 2);
        assert_eq!(pulse.matches("class=\"chart-value\"").count(), days);
        assert!(pulse.contains("0 просл."));
        assert!(pulse.contains("нет данных"));
        assert!(!pulse.contains("Штриховка"));
        assert!(pulse.contains(&format!(">{days}</span></li>")));
    }
    Ok(())
}

#[tokio::test]
async fn main_voices_rank_by_track_duration_and_show_missing_data() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO artists VALUES ('long', 'Long set'), ('short', 'Short track'), ('unknown', 'No duration');
         INSERT INTO track_artists VALUES ('1', 'short'), ('2', 'long'), ('3', 'unknown');
         UPDATE tracks SET duration_ms=8100000 WHERE id='2';
         UPDATE tracks SET duration_ms=NULL WHERE id='3';
         INSERT INTO history_entries VALUES
           ('short-again', '2026-12-09', '1', '1', NULL, NULL, '2026-12-09T02:00:00+00:00');",
    )?;
    drop(db);

    let month = PosterRange::calendar(Period::Month, parse_date("2026-12-09")?)?;
    let poster = render_poster(&path, month, PosterOptions::default()).await?;
    let html = poster.html()?;
    let (_, voices) = html.split_once(">Главные голоса</h2>").unwrap();
    let (voices, _) = voices.split_once("</section>").unwrap();
    assert!(voices.find("Long set").unwrap() < voices.find("Short track").unwrap());
    assert!(voices.contains("1\u{a0}трек\u{a0}2\u{a0}ч\u{a0}15\u{a0}мин</strong>"));
    assert!(voices.contains("1\u{a0}трек\u{a0}1\u{a0}мин</strong>"));
    assert!(voices.contains("1\u{a0}трек\u{a0}—</strong>"));
    assert!(!voices.contains("По длительности треков"));
    Ok(())
}

#[tokio::test]
async fn monthly_discoveries_count_first_plays_and_preserve_older_layouts() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let db = Connection::open(&path)?;
    db.execute_batch(
        "INSERT INTO artists VALUES ('old', 'Known artist'), ('new', 'New artist');
         INSERT INTO track_artists VALUES ('1', 'old'), ('2', 'new'), ('3', 'new'), ('3', 'old');
         INSERT INTO history_entries VALUES
           ('jan', '2026-01-10', '1', '1', NULL, NULL, '2026-01-10T01:00:00+00:00'),
           ('feb1', '2026-02-01', '1', '1', NULL, NULL, '2026-02-01T01:00:00+00:00'),
           ('feb2', '2026-02-01', '2', '2', NULL, NULL, '2026-02-01T02:00:00+00:00'),
           ('feb3', '2026-02-28', '3', '3', NULL, NULL, '2026-02-28T01:00:00+00:00'),
           ('mar', '2026-03-01', '2', '2', NULL, NULL, '2026-03-01T01:00:00+00:00');",
    )?;
    drop(db);

    let february = PosterRange::calendar(Period::Month, parse_date("2026-02-15")?)?;
    for style in ["prism", "midnight", "risograph", "signal", "tide"] {
        let poster = render_poster(
            &path,
            february,
            PosterOptions {
                style,
                ..Default::default()
            },
        )
        .await?;
        assert_eq!(poster.warning(), None, "{style}");
        let html = poster.html()?;
        assert!(html.contains("<p class=\"total\">2</p><p class=\"total-label\">Новые треки"));
        assert!(html.contains("Новых исполнителей · 1</p>"));
        assert!(html.contains("Альбомы периода"));
    }
    let march = PosterRange::calendar(Period::Month, parse_date("2026-03-01")?)?;
    let html = render_poster(&path, march, PosterOptions::default())
        .await?
        .html()?;
    assert!(html.contains("<p class=\"total\">0</p><p class=\"total-label\">Новые треки"));
    assert!(html.contains("Новых исполнителей · 0</p>"));

    let themes = dir.path().join("themes");
    let theme = themes.join("custom");
    let templates = theme.join("templates");
    fs::create_dir_all(&templates)?;
    fs::write(theme.join("theme.json"), r#"{"name":"Test"}"#)?;
    fs::write(
        templates.join("layout-month.html"),
        "$cover $tracks $artists $activity $genres $albums $contexts",
    )?;
    let old = render_poster(
        &path,
        february,
        PosterOptions {
            style: "custom",
            themes_dir: Some(&themes),
            ..Default::default()
        },
    )
    .await?;
    assert_eq!(old.warning(), None);
    assert!(!old.html()?.contains("Новые треки в архиве"));
    Ok(())
}

#[tokio::test]
async fn bad_layout_is_reported_for_its_period_and_theme_edits_are_reloaded() -> Result<()> {
    let dir = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR"))?;
    let path = dir.path().join("history.sqlite3");
    archive(&path)?;
    let themes = dir.path().join("themes");
    let theme = themes.join("custom");
    let templates = theme.join("templates");
    fs::create_dir_all(&templates)?;
    fs::write(theme.join("theme.json"), r#"{"name":"Test"}"#)?;
    fs::write(theme.join("theme.css"), ".custom-css { color: red }")?;
    fs::write(
        templates.join("layout-week.html"),
        "<div class='custom-layout'>$cover $tracks $artists $activity $genres $contexts</div>",
    )?;
    let year_layout = templates.join("layout-year.html");
    fs::write(
        &year_layout,
        "$cover $tracks $artists $activity $genres $contexts $albums $months <!-- $discoveries -->",
    )?;
    let options = PosterOptions {
        themes_dir: Some(&themes),
        style: "custom",
        seed: Some(42),
        ..Default::default()
    };
    let anchor = parse_date("2026-12-15")?;
    let year = PosterRange::calendar(Period::Year, anchor)?;
    let week = PosterRange::rolling_week(anchor)?;

    let weekly = render_poster(&path, week, options).await?;
    assert_eq!(weekly.warning(), None);
    assert!(weekly.html()?.contains("class='custom-layout'"));
    let yearly = render_poster(&path, year, options).await?;
    assert_eq!(yearly.style(), "custom");
    assert!(yearly.warning().unwrap().contains("layout-year.html"));
    assert!(
        yearly
            .html()?
            .contains("theme-custom positioning-generated")
    );
    assert!(yearly.html()?.contains(".custom-css"));
    assert!(yearly.preview_html()?.contains("role=\"status\""));

    fs::write(
        &year_layout,
        "$cover $tracks $artists $activity $genres $contexts $albums $months $discoveries",
    )?;
    let reloaded = render_poster(&path, year, options).await?;
    assert_eq!(reloaded.warning(), None);
    assert!(
        reloaded
            .html()?
            .contains("theme-custom positioning-template")
    );
    assert!(yearly.warning().is_some());

    fs::write(
        templates.join("cover.html"),
        "<img src=https://example.invalid/a>",
    )?;
    let unsafe_cover = render_poster(&path, week, options).await?;
    assert_eq!(unsafe_cover.style(), "prism");
    assert!(unsafe_cover.warning().unwrap().contains("cover.html"));

    fs::write(theme.join("theme.json"), "{")?;
    let broken_theme = render_poster(&path, week, options).await?;
    assert_eq!(broken_theme.style(), "prism");
    assert!(broken_theme.warning().is_some());
    assert!(list_themes(Some(&themes), None)?.contains_key("custom"));
    Ok(())
}

INSERT INTO main.contexts (id, type, item_id, playlist_kind, playlist_uid, seed)
SELECT id, type, item_id, playlist_kind, playlist_uid, seed FROM imported.contexts WHERE true
ON CONFLICT(id) DO UPDATE SET
    type = coalesce(contexts.type, excluded.type),
    item_id = coalesce(contexts.item_id, excluded.item_id),
    playlist_kind = coalesce(contexts.playlist_kind, excluded.playlist_kind),
    playlist_uid = coalesce(contexts.playlist_uid, excluded.playlist_uid),
    seed = coalesce(contexts.seed, excluded.seed)
WHERE (contexts.type IS NULL AND excluded.type IS NOT NULL)
   OR (contexts.item_id IS NULL AND excluded.item_id IS NOT NULL)
   OR (contexts.playlist_kind IS NULL AND excluded.playlist_kind IS NOT NULL)
   OR (contexts.playlist_uid IS NULL AND excluded.playlist_uid IS NOT NULL)
   OR (contexts.seed IS NULL AND excluded.seed IS NOT NULL);

INSERT INTO main.tracks (id, title, duration_ms)
SELECT id, title, duration_ms FROM imported.tracks WHERE true
ON CONFLICT(id) DO UPDATE SET
    title = coalesce(tracks.title, excluded.title),
    duration_ms = coalesce(tracks.duration_ms, excluded.duration_ms)
WHERE (tracks.title IS NULL AND excluded.title IS NOT NULL)
   OR (tracks.duration_ms IS NULL AND excluded.duration_ms IS NOT NULL);

INSERT INTO main.artists (id, name)
SELECT id, name FROM imported.artists WHERE true
ON CONFLICT(id) DO UPDATE SET name = excluded.name
WHERE artists.name IS NULL AND excluded.name IS NOT NULL;

INSERT INTO main.albums (id, title, year, release_date, cover_uri)
SELECT id, title, year, release_date, cover_uri FROM imported.albums WHERE true
ON CONFLICT(id) DO UPDATE SET
    title = coalesce(albums.title, excluded.title),
    year = coalesce(albums.year, excluded.year),
    release_date = coalesce(albums.release_date, excluded.release_date),
    cover_uri = coalesce(albums.cover_uri, excluded.cover_uri)
WHERE (albums.title IS NULL AND excluded.title IS NOT NULL)
   OR (albums.year IS NULL AND excluded.year IS NOT NULL)
   OR (albums.release_date IS NULL AND excluded.release_date IS NOT NULL)
   OR (albums.cover_uri IS NULL AND excluded.cover_uri IS NOT NULL);

INSERT INTO main.album_artists (album_id, artist_id)
SELECT album_id, artist_id FROM imported.album_artists WHERE true ON CONFLICT DO NOTHING;
INSERT INTO main.track_artists (track_key, artist_id)
SELECT track_key, artist_id FROM imported.track_artists WHERE true ON CONFLICT DO NOTHING;
INSERT INTO main.track_albums (track_key, album_id)
SELECT track_key, album_id FROM imported.track_albums WHERE true ON CONFLICT DO NOTHING;
INSERT INTO main.artist_genres (artist_id, genre)
SELECT artist_id, genre FROM imported.artist_genres WHERE true ON CONFLICT DO NOTHING;
INSERT INTO main.album_genres (album_id, genre)
SELECT album_id, genre FROM imported.album_genres WHERE true ON CONFLICT DO NOTHING;

-- A day's snapshot is a single observation. Its groups and tracks must come from the same observation.
CREATE TEMP TABLE newer_import_days (date TEXT PRIMARY KEY NOT NULL);
INSERT INTO temp.newer_import_days (date)
SELECT proposed.date
FROM imported.day_snapshots proposed
LEFT JOIN main.day_snapshots current ON current.date = proposed.date
WHERE current.date IS NULL OR proposed.fetched_at > current.fetched_at;

DELETE FROM main.snapshot_tracks WHERE date IN (SELECT date FROM temp.newer_import_days);
DELETE FROM main.snapshot_groups WHERE date IN (SELECT date FROM temp.newer_import_days);

INSERT INTO main.day_snapshots (date, fetched_at)
SELECT snapshot.date, snapshot.fetched_at
FROM imported.day_snapshots snapshot JOIN temp.newer_import_days USING (date)
WHERE true ON CONFLICT(date) DO UPDATE SET fetched_at = excluded.fetched_at;

INSERT INTO main.snapshot_groups (date, position, context_id)
SELECT snapshot.date, snapshot.position, snapshot.context_id
FROM imported.snapshot_groups snapshot JOIN temp.newer_import_days USING (date);

INSERT INTO main.snapshot_tracks (date, group_position, position, track_id, album_id)
SELECT snapshot.date, snapshot.group_position, snapshot.position, snapshot.track_id, snapshot.album_id
FROM imported.snapshot_tracks snapshot JOIN temp.newer_import_days USING (date);

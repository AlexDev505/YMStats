CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
CREATE TABLE history_entries (
        id TEXT PRIMARY KEY, date TEXT NOT NULL, track_key TEXT NOT NULL,
        track_id TEXT NOT NULL, album_id TEXT, context_id TEXT,
        first_seen_at TEXT NOT NULL);
CREATE TABLE day_snapshots (
        date TEXT PRIMARY KEY, fetched_at TEXT NOT NULL);
CREATE TABLE contexts (
        id TEXT PRIMARY KEY, type TEXT, item_id TEXT, playlist_kind TEXT, playlist_uid TEXT,
        seed TEXT);
CREATE TABLE snapshot_groups (
        date TEXT NOT NULL, position INTEGER NOT NULL, context_id TEXT,
        PRIMARY KEY (date, position));
CREATE TABLE snapshot_tracks (
        date TEXT NOT NULL, group_position INTEGER NOT NULL, position INTEGER NOT NULL,
        track_id TEXT NOT NULL, album_id TEXT,
        PRIMARY KEY (date, group_position, position));
CREATE TABLE tracks (
        id TEXT PRIMARY KEY, title TEXT, duration_ms INTEGER);
CREATE TABLE artists (id TEXT PRIMARY KEY, name TEXT);
CREATE TABLE albums (
        id TEXT PRIMARY KEY, title TEXT, year INTEGER, release_date TEXT, cover_uri TEXT);
CREATE TABLE album_artists (
        album_id TEXT NOT NULL, artist_id TEXT NOT NULL,
        PRIMARY KEY (album_id, artist_id));
CREATE TABLE track_artists (
        track_key TEXT NOT NULL, artist_id TEXT NOT NULL,
        PRIMARY KEY (track_key, artist_id));
CREATE TABLE track_albums (
        track_key TEXT NOT NULL, album_id TEXT NOT NULL,
        PRIMARY KEY (track_key, album_id));
CREATE TABLE artist_genres (
        artist_id TEXT NOT NULL, genre TEXT NOT NULL,
        PRIMARY KEY (artist_id, genre));
CREATE TABLE album_genres (
        album_id TEXT NOT NULL, genre TEXT NOT NULL,
        PRIMARY KEY (album_id, genre));
CREATE INDEX history_entries_by_date ON history_entries (date);
CREATE INDEX history_entries_by_track_date ON history_entries (track_id, date);

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use base64::Engine;
use futures_util::{StreamExt, stream};
use reqwest::{Client, Url};

use crate::api::{Catalog, Playlist, Track, YandexClient};

pub(super) type Artwork = BTreeMap<String, (Option<String>, Option<String>)>;

#[derive(Default)]
pub(super) struct WaveArtwork {
    pub title: Option<String>,
    pub image: Option<String>,
    pub background_color: Option<String>,
}

#[derive(Default)]
pub(super) struct CatalogArtwork {
    pub tracks: Artwork,
    pub playlists: Artwork,
    pub waves: BTreeMap<String, WaveArtwork>,
}

const IMAGE_LIMIT: usize = 1_000_000;

fn is_cover_url(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url
            .host_str()
            .is_some_and(|host| host.ends_with(".yandex.net") || host.ends_with(".yandex.ru"))
}

async fn download(client: &Client, uri: &str) -> Option<String> {
    let path = uri.replace("%%", "200x200");
    let url = if path.contains("://") {
        Url::parse(&path).ok()?
    } else {
        Url::parse(&format!("https://{path}")).ok()?
    };
    if !is_cover_url(&url) {
        return None;
    }
    let mut response = client.get(url).send().await.ok()?.error_for_status().ok()?;
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)?
        .to_str()
        .ok()?
        .split(';')
        .next()?
        .trim()
        .to_owned();
    if ![
        "image/jpeg",
        "image/png",
        "image/webp",
        "image/gif",
        "image/avif",
    ]
    .contains(&mime.as_str())
        || response
            .content_length()
            .is_some_and(|len| len > IMAGE_LIMIT as u64)
    {
        return None;
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > IMAGE_LIMIT {
            return None;
        }
        bytes.extend(chunk);
    }
    if bytes.is_empty() {
        return None;
    }
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

async fn first_cover(client: &Client, urls: &[String]) -> Option<String> {
    tokio::time::timeout(Duration::from_secs(5), async {
        for url in urls {
            if let Some(image) = download(client, url).await {
                return Some(image);
            }
        }
        None
    })
    .await
    .ok()
    .flatten()
}

pub(super) async fn fetch(
    api: &YandexClient,
    tracks: BTreeSet<String>,
    playlists: BTreeSet<String>,
    wave_albums: BTreeMap<String, Vec<String>>,
) -> CatalogArtwork {
    let (tracks, playlists, mut waves) = tokio::join!(
        api.catalog::<Track>(Catalog::Tracks, tracks, 50, 4),
        api.catalog::<Playlist>(Catalog::Playlists, playlists, 50, 4),
        api.wave_metadata(wave_albums.keys().cloned().collect()),
    );
    let tracks: Vec<_> = tracks
        .unwrap_or_default()
        .into_iter()
        .map(|track| (track.id.0, track.title, track.cover_uri))
        .collect();
    let playlists: Vec<_> = playlists
        .unwrap_or_default()
        .into_iter()
        .filter_map(|playlist| {
            let owner = playlist
                .uid
                .or_else(|| playlist.owner.and_then(|owner| owner.uid))?;
            let kind = playlist.kind?;
            let uri = playlist
                .cover
                .or(playlist.cover_without_text)
                .and_then(|cover| {
                    cover
                        .uri
                        .filter(|uri| !uri.is_empty())
                        .or_else(|| cover.items_uri.and_then(|uris| uris.into_iter().next()))
                });
            Some((format!("{}:{}", owner.0, kind.0), playlist.title, uri))
        })
        .collect();
    let urls: BTreeSet<_> = tracks
        .iter()
        .chain(&playlists)
        .filter_map(|(_, _, uri)| uri.as_deref().filter(|uri| !uri.is_empty()))
        .collect();
    let client = Client::builder()
        .timeout(Duration::from_secs(8))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && is_cover_url(attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build();
    let media_future = async {
        if let Ok(client) = &client {
            let requests: Vec<_> = urls
                .into_iter()
                .map(|uri| async move { (uri, download(client, uri).await) })
                .collect();
            stream::iter(requests).buffer_unordered(6).collect().await
        } else {
            BTreeMap::new()
        }
    };
    let wave_future = stream::iter(wave_albums)
        .map(|(id, albums)| {
            let metadata = waves.remove(&id).unwrap_or_default();
            let client = client.as_ref().ok();
            async move {
                let image = if let Some(client) = client {
                    match first_cover(client, &metadata.cover_uris).await {
                        Some(cover) => Some(cover),
                        None => first_cover(client, &albums).await,
                    }
                } else {
                    None
                };
                (
                    id,
                    WaveArtwork {
                        title: metadata.title,
                        image,
                        background_color: metadata.background_color,
                    },
                )
            }
        })
        .buffer_unordered(6)
        .collect();
    let (media, waves) = tokio::join!(media_future, wave_future);
    let images = |items: &[(String, Option<String>, Option<String>)]| -> Artwork {
        items
            .iter()
            .map(|(key, title, uri)| {
                let image = uri
                    .as_deref()
                    .and_then(|uri| media.get(uri))
                    .and_then(Clone::clone);
                (key.clone(), (title.clone(), image))
            })
            .collect()
    };
    CatalogArtwork {
        tracks: images(&tracks),
        playlists: images(&playlists),
        waves,
    }
}

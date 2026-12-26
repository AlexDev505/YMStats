use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::header::{ACCEPT_LANGUAGE, AUTHORIZATION, HeaderValue};
use reqwest::{Client, RequestBuilder, StatusCode};
use serde::{Deserialize, Deserializer, de::DeserializeOwned};
use serde_json::Value;

const API: &str = "https://api.music.yandex.net";
const YANDEX_ID_INFO: &str = "https://login.yandex.ru/info";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Id(pub String);

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Text(String),
            Signed(i64),
            Unsigned(u64),
        }
        Ok(Id(match Raw::deserialize(deserializer)? {
            Raw::Text(id) => id,
            Raw::Signed(id) => id.to_string(),
            Raw::Unsigned(id) => id.to_string(),
        }))
    }
}

#[derive(Deserialize)]
struct Envelope<T> {
    result: Option<T>,
}

#[derive(Deserialize)]
struct AccountStatus {
    account: Account,
}

#[derive(Deserialize)]
struct Account {
    uid: Id,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct History {
    pub history_tabs: Vec<HistoryTab>,
}

#[derive(Deserialize)]
pub(crate) struct HistoryTab {
    pub date: String,
    pub items: Vec<HistoryGroup>,
}

#[derive(Deserialize)]
pub(crate) struct HistoryGroup {
    pub context: Option<Value>,
    pub tracks: Vec<HistoryItem>,
}

#[derive(Deserialize)]
pub(crate) struct HistoryItem {
    #[serde(rename = "type")]
    pub kind: String,
    pub data: HistoryData,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryData {
    pub item_id: HistoryId,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HistoryId {
    pub track_id: Id,
    pub album_id: Option<Id>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Track {
    pub id: Id,
    pub title: Option<String>,
    pub duration_ms: Option<i64>,
    pub cover_uri: Option<String>,
    pub albums: Option<Vec<Album>>,
    pub artists: Option<Vec<ArtistRef>>,
}

#[derive(Deserialize)]
pub(crate) struct ArtistRef {
    pub id: Option<Id>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Album {
    pub id: Id,
    pub title: Option<String>,
    pub year: Option<i64>,
    pub release_date: Option<String>,
    pub cover_uri: Option<String>,
    pub genre: Option<String>,
    pub artists: Option<Vec<ArtistRef>>,
}

#[derive(Deserialize)]
pub(crate) struct Artist {
    pub id: Id,
    pub name: Option<String>,
    pub genres: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Playlist {
    pub uid: Option<Id>,
    pub kind: Option<Id>,
    pub title: Option<String>,
    pub owner: Option<PlaylistOwner>,
    pub cover: Option<Cover>,
    pub cover_without_text: Option<Cover>,
}

#[derive(Deserialize)]
pub(crate) struct PlaylistOwner {
    pub uid: Option<Id>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Cover {
    pub uri: Option<String>,
    pub items_uri: Option<Vec<String>>,
}

#[derive(Clone, Copy)]
pub(crate) enum WavePreset {
    Mood,
    Activity,
}

impl WavePreset {
    pub(crate) fn from_seed(seed: &str) -> Option<Self> {
        match seed.split_once(':')? {
            (_, "") | ("settingMoodEnergy", "all") => None,
            ("mood" | "settingMoodEnergy", _) => Some(Self::Mood),
            ("activity", _) => Some(Self::Activity),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct WaveMetadata {
    pub title: Option<String>,
    pub cover_uris: Vec<String>,
    pub background_color: Option<String>,
}

impl WaveMetadata {
    fn fill_missing(&mut self, other: Self) {
        self.title = self.title.take().or(other.title);
        self.background_color = self.background_color.take().or(other.background_color);
        for uri in other.cover_uris {
            if !self.cover_uris.contains(&uri) {
                self.cover_uris.push(uri);
            }
        }
    }
}

#[derive(Deserialize)]
struct StationId {
    #[serde(rename = "type")]
    kind: String,
    tag: Id,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StationIcon {
    image_url: Option<String>,
    background_color: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Station {
    id: Option<StationId>,
    name: Option<String>,
    icon: Option<StationIcon>,
    geocell_icon: Option<StationIcon>,
    mts_icon: Option<StationIcon>,
    full_image_url: Option<String>,
    mts_full_image_url: Option<String>,
}

fn non_blank(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.trim().is_empty())
}

fn wave_color(value: Option<&str>) -> Option<String> {
    let color = value?.trim();
    let hex = color.strip_prefix('#').unwrap_or(color);
    (matches!(hex.len(), 3 | 6) && hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then(|| format!("#{hex}"))
}

impl Station {
    fn metadata(
        self,
        custom_name: Option<String>,
        image_uri: Option<String>,
    ) -> Option<(String, WaveMetadata)> {
        let id = self.id?;
        let icons = [self.icon, self.geocell_icon, self.mts_icon];
        let background_color = icons
            .iter()
            .flatten()
            .find_map(|icon| wave_color(icon.background_color.as_deref()));
        let cover_uris = icons
            .into_iter()
            .flatten()
            .map(|icon| icon.image_url)
            .chain([self.full_image_url, image_uri, self.mts_full_image_url])
            .filter_map(non_blank)
            .collect();
        Some((
            format!("{}:{}", id.kind, id.tag.0),
            WaveMetadata {
                title: non_blank(custom_name).or_else(|| non_blank(self.name)),
                cover_uris,
                background_color,
            },
        ))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StationResult {
    station: Option<Station>,
    custom_name: Option<String>,
    data: Option<StationData>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StationData {
    image_uri: Option<String>,
}

impl StationResult {
    fn metadata(self) -> Option<(String, WaveMetadata)> {
        self.station?
            .metadata(self.custom_name, self.data.and_then(|data| data.image_uri))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaveSettings {
    blocks: Option<Vec<WaveSettingsBlock>>,
    setting_restrictions: Option<WaveRestrictions>,
}

#[derive(Deserialize)]
struct WaveSettingsBlock {
    items: Option<Vec<Station>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaveRestrictions {
    mood_energy: Option<WaveOptions>,
    diversity: Option<WaveOptions>,
    language: Option<WaveOptions>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaveOptions {
    possible_values: Option<Vec<WaveOption>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WaveOption {
    serialized_seed: Option<String>,
    name: Option<String>,
    image_url: Option<String>,
    background_color: Option<String>,
}

impl WaveSettings {
    fn metadata(self) -> impl Iterator<Item = (String, WaveMetadata)> {
        let stations = self
            .blocks
            .into_iter()
            .flatten()
            .flat_map(|block| block.items.into_iter().flatten())
            .filter_map(|station| station.metadata(None, None));
        let presets = self
            .setting_restrictions
            .into_iter()
            .flat_map(|settings| [settings.mood_energy, settings.diversity, settings.language])
            .flatten()
            .flat_map(|choices| choices.possible_values.into_iter().flatten())
            .filter_map(|choice| {
                Some((
                    choice.serialized_seed?,
                    WaveMetadata {
                        title: non_blank(choice.name),
                        cover_uris: non_blank(choice.image_url).into_iter().collect(),
                        background_color: wave_color(choice.background_color.as_deref()),
                    },
                ))
            });
        stations.chain(presets)
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Catalog {
    Tracks,
    Artists,
    Playlists,
}

impl Catalog {
    fn paths(self) -> (&'static str, &'static str) {
        match self {
            Self::Tracks => ("/tracks", "track-ids"),
            Self::Artists => ("/artists", "artist-ids"),
            Self::Playlists => ("/playlists/list", "playlist-ids"),
        }
    }
}

/// Minimal async client for history and catalog metadata. The caller supplies
/// an existing Yandex Music OAuth token.
#[derive(Clone)]
pub struct YandexClient {
    http: Client,
    authorization: HeaderValue,
    base: String,
    retries: usize,
}

#[derive(Debug)]
struct ApiStatus {
    code: StatusCode,
    name: Option<String>,
}

impl std::fmt::Display for ApiStatus {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "Яндекс Музыка вернула HTTP {}", self.code.as_u16())?;
        if let Some(name) = &self.name {
            write!(out, " ({name})")?;
        }
        Ok(())
    }
}

impl std::error::Error for ApiStatus {}

async fn forbidden_name(mut response: reqwest::Response) -> Option<String> {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: ErrorDetail,
    }

    #[derive(Deserialize)]
    struct ErrorDetail {
        name: String,
    }

    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if chunk.len() > 4096 - body.len() {
            return None;
        }
        body.extend_from_slice(&chunk);
    }
    let detail = serde_json::from_slice::<ErrorBody>(&body).ok()?.error;
    (!detail.name.is_empty()
        && detail.name.len() <= 48
        && detail
            .name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c == b'-' || c == b'_'))
    .then_some(detail.name)
}

impl YandexClient {
    pub fn new(token: &str) -> Result<Self> {
        let token = token.trim();
        if token.is_empty() {
            bail!("Передайте токен Яндекс Музыки");
        }
        let mut authorization = HeaderValue::from_str(&format!("OAuth {token}"))
            .context("Токен содержит недопустимые символы")?;
        authorization.set_sensitive(true);
        Ok(Self {
            http: Client::builder()
                .timeout(Duration::from_secs(30))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            authorization,
            base: API.to_owned(),
            retries: 3,
        })
    }

    pub fn with_retries(mut self, retries: usize) -> Self {
        self.retries = retries;
        self
    }

    /// Whether a Music API call rejected the authorization credentials.
    pub fn is_unauthorized(error: &anyhow::Error) -> bool {
        error
            .downcast_ref::<ApiStatus>()
            .is_some_and(|status| status.code == StatusCode::UNAUTHORIZED)
    }

    fn request(&self, http_method: reqwest::Method, path: &str) -> RequestBuilder {
        self.http
            .request(http_method, format!("{}{path}", self.base))
            .header(AUTHORIZATION, self.authorization.clone())
            .header(ACCEPT_LANGUAGE, "ru")
    }

    async fn result<T: DeserializeOwned>(&self, request: impl Fn() -> RequestBuilder) -> Result<T> {
        for attempt in 0..=self.retries {
            let retry = match request().send().await {
                Ok(response) if response.status().is_success() => {
                    let parsed = response.json::<Envelope<T>>().await;
                    match parsed {
                        Ok(envelope) => {
                            return envelope.result.context("В ответе Яндекс Музыки нет result");
                        }
                        Err(error) if error.is_timeout() && attempt < self.retries => true,
                        Err(error) => {
                            return Err(error.without_url())
                                .context("Не удалось прочитать ответ Яндекс Музыки");
                        }
                    }
                }
                Ok(response) => {
                    let status = response.status();
                    if attempt == self.retries
                        || !(status.is_server_error() || status == StatusCode::TOO_MANY_REQUESTS)
                    {
                        let name = if status == StatusCode::FORBIDDEN {
                            forbidden_name(response).await
                        } else {
                            None
                        };
                        return Err(ApiStatus { code: status, name }.into());
                    }
                    true
                }
                Err(error)
                    if attempt < self.retries
                        && (error.is_timeout() || error.is_connect() || error.is_request()) =>
                {
                    true
                }
                Err(error) => {
                    return Err(error.without_url()).context("Запрос к Яндекс Музыке не выполнен");
                }
            };
            if retry {
                tokio::time::sleep(Duration::from_secs(1 << attempt.min(3))).await;
            }
        }
        unreachable!("the final request always returns")
    }

    pub async fn account_uid(&self) -> Result<String> {
        let result = self
            .result::<AccountStatus>(|| self.request(reqwest::Method::GET, "/account/status"))
            .await;
        match result {
            Ok(status) => Ok(status.account.uid.0),
            Err(error)
                if error
                    .downcast_ref::<ApiStatus>()
                    .is_some_and(|status| status.code == StatusCode::FORBIDDEN) => self.yandex_id_uid().await.with_context(|| {
                    format!("Не удалось проверить аккаунт через Яндекс ID после отказа /account/status ({error})")
                }),
            Err(error) => Err(error).context("Не удалось проверить аккаунт Яндекс Музыки (/account/status)"),
        }
    }

    async fn yandex_id_uid(&self) -> Result<String> {
        #[derive(Deserialize)]
        struct Identity {
            id: Id,
        }

        let response = self
            .http
            .get(YANDEX_ID_INFO)
            .query(&[("format", "json")])
            .header(AUTHORIZATION, self.authorization.clone())
            .send()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            response.status().is_success(),
            "Яндекс ID вернул HTTP {}",
            response.status().as_u16()
        );
        let identity = response
            .json::<Identity>()
            .await
            .map_err(reqwest::Error::without_url)?;
        ensure!(
            !identity.id.0.is_empty() && identity.id.0.bytes().all(|byte| byte.is_ascii_digit()),
            "Яндекс ID вернул недопустимый UID аккаунта"
        );
        Ok(identity.id.0)
    }

    /// Validate access to the history endpoint without writing to the archive.
    pub async fn verify_history_access(&self) -> Result<()> {
        self.history().await.map(|_| ())
    }

    pub(crate) async fn history(&self) -> Result<History> {
        self.result(|| {
            self.request(reqwest::Method::GET, "/music-history")
                .query(&[("fullModelsCount", "0")])
        })
        .await
        .context("Не удалось получить историю прослушиваний (/music-history)")
    }

    pub(crate) async fn wave_metadata(
        &self,
        ids: BTreeSet<String>,
    ) -> BTreeMap<String, WaveMetadata> {
        if ids.is_empty() {
            return BTreeMap::new();
        }
        let client = &self.clone().with_retries(0);
        let get = |path: &str| {
            client
                .request(reqwest::Method::GET, path)
                .timeout(Duration::from_secs(5))
        };
        let (catalog, settings) = tokio::join!(
            client.result::<Vec<StationResult>>(
                || get("/rotor/stations/list").query(&[("language", "ru")])
            ),
            client.result::<WaveSettings>(|| get("/rotor/wave/settings")),
        );
        let mut entries: BTreeMap<String, WaveMetadata> = BTreeMap::new();
        for (id, entry) in settings.into_iter().flat_map(WaveSettings::metadata).chain(
            catalog
                .into_iter()
                .flatten()
                .filter_map(StationResult::metadata),
        ) {
            if ids.contains(&id) {
                entries.entry(id).or_default().fill_missing(entry);
            }
        }
        let remaining: Vec<_> = ids
            .into_iter()
            .filter(|id| {
                !entries.contains_key(id)
                    && id.len() <= 128
                    && id.bytes().all(|byte| {
                        byte.is_ascii_alphanumeric() || matches!(byte, b':' | b'_' | b'-')
                    })
            })
            .collect();
        let matches = stream::iter(remaining)
            .map(|id| async move {
                let path = format!("/rotor/station/{id}/info");
                let result = client.result::<Vec<StationResult>>(|| get(&path)).await;
                result
                    .into_iter()
                    .flatten()
                    .filter_map(StationResult::metadata)
                    .find(|(key, _)| key == &id)
            })
            .buffer_unordered(6);
        entries.extend(
            matches
                .filter_map(|item| async { item })
                .collect::<Vec<_>>()
                .await,
        );
        entries
    }

    async fn catalog_part<T: DeserializeOwned>(
        &self,
        kind: Catalog,
        ids: &[String],
    ) -> Result<Vec<T>> {
        let (endpoint, field) = kind.paths();
        let mut pending = vec![ids];
        let mut items = Vec::new();
        while let Some(ids) = pending.pop() {
            let mut form: Vec<_> = ids.iter().map(|id| (field, id.as_str())).collect();
            if matches!(kind, Catalog::Tracks) {
                form.push(("with-positions", "True"));
            }
            match self
                .result::<Vec<Option<T>>>(|| {
                    self.request(reqwest::Method::POST, endpoint).form(&form)
                })
                .await
            {
                Ok(values) => items.extend(values.into_iter().flatten()),
                Err(error)
                    if error
                        .downcast_ref::<ApiStatus>()
                        .is_some_and(|status| status.code == StatusCode::NOT_FOUND) =>
                {
                    if ids.len() > 1 {
                        let (left, right) = ids.split_at(ids.len() / 2);
                        pending.extend([right, left]);
                    }
                }
                Err(error) => return Err(error),
            }
        }
        Ok(items)
    }

    pub(crate) async fn catalog<T: DeserializeOwned>(
        &self,
        kind: Catalog,
        ids: BTreeSet<String>,
        batch: usize,
        concurrency: usize,
    ) -> Result<Vec<T>> {
        let ids: Vec<_> = ids.into_iter().collect();
        let requests: Vec<_> = ids
            .chunks(batch)
            .map(|part| self.catalog_part(kind, part))
            .collect();
        let items: Vec<Vec<T>> = stream::iter(requests)
            .buffered(concurrency)
            .try_collect()
            .await?;
        Ok(items.into_iter().flatten().collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wave_metadata_accepts_hex_color_and_alternate_artwork() -> Result<()> {
        let response: StationResult = serde_json::from_value(serde_json::json!({
            "station": {
                "id": {"type": "activity", "tag": "fall-asleep"},
                "icon": {"backgroundColor": "3779BC", "imageUrl": "avatars.yandex.net/icon/%%"},
                "fullImageUrl": "avatars.yandex.net/full/%%"
            },
            "data": {"imageUri": "avatars.yandex.net/data/%%"}
        }))?;
        let (seed, metadata) = response
            .metadata()
            .context("В тесте не разобрана станция")?;
        assert_eq!(seed, "activity:fall-asleep");
        assert_eq!(metadata.background_color.as_deref(), Some("#3779BC"));
        assert_eq!(
            metadata.cover_uris,
            [
                "avatars.yandex.net/icon/%%",
                "avatars.yandex.net/full/%%",
                "avatars.yandex.net/data/%%"
            ]
        );
        assert!(wave_color(Some("#fff; color:red")).is_none());
        Ok(())
    }
}

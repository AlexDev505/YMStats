use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail, ensure};
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State, async_runtime::spawn_blocking, ipc::Channel};
use tokio::{sync::watch, time};

use crate::{ArchiveInfo, CommandResult, Desktop, complete_connection, error_text};

// Yandex-approved public OAuth client credentials for Device Flow.
const CLIENT_ID: &str = "23cabbbdc6cd418abb4b39c32c41195d";
const CLIENT_SECRET: &str = "53bc75238f0c4d08a118e51fe9203300";
const DEVICE_CODE_URL: &str = "https://oauth.yandex.ru/device/code";
const TOKEN_URL: &str = "https://oauth.yandex.ru/token";
const SLOW_DOWN: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(crate) struct Login(Mutex<Option<watch::Sender<()>>>);

impl Login {
    fn lock(&self) -> MutexGuard<'_, Option<watch::Sender<()>>> {
        self.0.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn begin(&self) -> Result<(Attempt<'_>, watch::Receiver<()>)> {
        let mut active = self.lock();
        ensure!(active.is_none(), "Вход через Яндекс уже выполняется");
        let (cancel, receiver) = watch::channel(());
        *active = Some(cancel);
        Ok((Attempt(self), receiver))
    }
}

struct Attempt<'a>(&'a Login);

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        self.0.lock().take();
    }
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum Step {
    Waiting { code: String },
    Verifying,
}

#[tauri::command]
pub(crate) async fn connect_yandex(
    app: AppHandle,
    state: State<'_, Desktop>,
    on_step: Channel<Step>,
) -> CommandResult<Option<ArchiveInfo>> {
    connect(&app, &state, &on_step).await.map_err(error_text)
}

#[tauri::command]
pub(crate) fn cancel_yandex_login(state: State<'_, Desktop>) {
    if let Some(cancel) = state.login.lock().as_ref() {
        let _ = cancel.send(());
    }
}

async fn connect(
    app: &AppHandle,
    state: &Desktop,
    on_step: &Channel<Step>,
) -> Result<Option<ArchiveInfo>> {
    let (_attempt, mut cancelled) = state.login.begin()?;
    let token = tokio::select! {
        biased;
        _ = cancelled.changed() => return Ok(None),
        token = authorize(on_step) => token?,
    };
    on_step.send(Step::Verifying)?;
    complete_connection(app, state, token).await
}

#[derive(Deserialize)]
struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_url: String,
    interval: u64,
    expires_in: u64,
}

#[derive(Deserialize)]
struct OAuthRejection {
    error: String,
}

async fn authorize(on_step: &Channel<Step>) -> Result<String> {
    let http = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()?;
    let code = request_device_code(&http).await?;
    ensure!(
        is_verification_page(&code.verification_url),
        "Яндекс OAuth вернул неизвестный адрес страницы входа"
    );
    ensure!(
        !code.device_code.is_empty() && !code.user_code.trim().is_empty() && code.expires_in > 0,
        "Яндекс OAuth вернул неполные данные для входа"
    );
    let deadline = time::Instant::now()
        .checked_add(Duration::from_secs(code.expires_in))
        .context("Яндекс OAuth вернул неверный срок действия кода")?;
    on_step.send(Step::Waiting {
        code: code.user_code,
    })?;
    spawn_blocking(move || open::that_detached(code.verification_url))
        .await?
        .context("Не удалось открыть страницу Яндекса в браузере")?;

    time::timeout_at(
        deadline,
        poll_token(
            &http,
            &code.device_code,
            Duration::from_secs(code.interval.max(1)),
        ),
    )
    .await
    .context("Срок действия кода истёк. Начните вход заново")?
}

fn is_verification_page(url: &str) -> bool {
    matches!(
        url,
        "https://ya.ru/device"
            | "https://oauth.yandex.ru/device"
            | "https://oauth.yandex.com/device"
    )
}

async fn request_device_code(http: &Client) -> Result<DeviceCode> {
    let response = http
        .post(DEVICE_CODE_URL)
        .form(&[("client_id", CLIENT_ID)])
        .send()
        .await
        .context("Не удалось связаться с Яндекс OAuth")?;
    let status = response.status();
    if !status.is_success() {
        return match response.json::<OAuthRejection>().await {
            Ok(failure) => Err(oauth_error(&failure.error)),
            Err(_) => bail!("Яндекс OAuth не выдал код устройства (HTTP {status})"),
        };
    }
    response
        .json()
        .await
        .context("Яндекс OAuth вернул неполные данные для входа")
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TokenReply {
    Token { access_token: String },
    Error(OAuthRejection),
}

#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Poll {
    Token(String),
    Pending,
    SlowDown,
}

fn poll_result(status: StatusCode, reply: Option<TokenReply>) -> Result<Poll> {
    if status == StatusCode::TOO_MANY_REQUESTS {
        return Ok(Poll::SlowDown);
    }
    match reply {
        Some(TokenReply::Token { access_token }) if status.is_success() => {
            ensure!(
                !access_token.trim().is_empty(),
                "Яндекс OAuth вернул пустой токен"
            );
            Ok(Poll::Token(access_token))
        }
        Some(TokenReply::Error(failure)) => match failure.error.as_str() {
            "authorization_pending" => Ok(Poll::Pending),
            "slow_down" => Ok(Poll::SlowDown),
            error => Err(oauth_error(error)),
        },
        _ => bail!("Не удалось получить токен Яндекс OAuth (HTTP {status})"),
    }
}

async fn poll_token(http: &Client, device_code: &str, mut interval: Duration) -> Result<String> {
    loop {
        time::sleep(interval).await;
        let response = http
            .post(TOKEN_URL)
            .form(&[
                ("grant_type", "device_code"),
                ("client_id", CLIENT_ID),
                ("client_secret", CLIENT_SECRET),
                ("code", device_code),
            ])
            .send()
            .await
            .context("Не удалось проверить подтверждение входа в Яндекс")?;
        let status = response.status();
        let reply = response.json::<TokenReply>().await.ok();
        match poll_result(status, reply)? {
            Poll::Token(token) => return Ok(token),
            Poll::Pending => {}
            Poll::SlowDown => interval = interval.saturating_add(SLOW_DOWN),
        }
    }
}

fn oauth_error(error: &str) -> anyhow::Error {
    let message = match error {
        "access_denied" => "Доступ к Яндекс Музыке не был разрешён",
        "expired_token" | "invalid_grant" => {
            "Код устройства недействителен или просрочен. Начните вход заново"
        }
        "invalid_client" | "unauthorized_client" | "invalid_scope" | "unsupported_grant_type" => {
            "Яндекс OAuth отклонил настройки или разрешения клиента YM Stats"
        }
        _ => "Яндекс OAuth отклонил запрос на вход",
    };
    anyhow!(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_yandex_device_pages_are_opened() {
        assert!(is_verification_page("https://ya.ru/device"));
        assert!(is_verification_page("https://oauth.yandex.ru/device"));
        assert!(!is_verification_page("http://ya.ru/device"));
        assert!(!is_verification_page("https://ya.ru.example.org/device"));
        assert!(!is_verification_page(
            "https://ya.ru/device?next=https://example.org"
        ));
    }

    #[test]
    fn polling_handles_pending_backoff_and_terminal_results() -> Result<()> {
        let failure = |error: &str| {
            Some(TokenReply::Error(OAuthRejection {
                error: error.to_owned(),
            }))
        };
        assert_eq!(
            poll_result(StatusCode::BAD_REQUEST, failure("authorization_pending"))?,
            Poll::Pending
        );
        assert_eq!(
            poll_result(StatusCode::BAD_REQUEST, failure("slow_down"))?,
            Poll::SlowDown
        );
        assert_eq!(
            poll_result(StatusCode::TOO_MANY_REQUESTS, None)?,
            Poll::SlowDown
        );
        assert!(poll_result(StatusCode::BAD_REQUEST, failure("expired_token")).is_err());
        let reply = || {
            Some(TokenReply::Token {
                access_token: "test-token".into(),
            })
        };
        assert!(poll_result(StatusCode::BAD_REQUEST, reply()).is_err());
        assert_eq!(
            poll_result(StatusCode::OK, reply())?,
            Poll::Token("test-token".into())
        );
        Ok(())
    }
}

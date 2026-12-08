use super::{State, VERSION};
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

impl State {
    pub(super) fn record_notice(&self, owner: &str, event: Value) {
        if self
            .access
            .telegram(|store, stamp| store.record_notification(stamp, owner, event))
            .is_err()
        {
            super::logging::warn_limited(
                "inpx::notifications",
                "write-failed",
                format_args!("Не удалось сохранить уведомление"),
            );
        }
    }

    pub(super) fn admin_notices(&self) -> Vec<Value> {
        let mut rows = Vec::new();
        let storage = &self.launch["dataStorageWarning"];
        if storage.is_object() {
            rows.push(json!({"id":format!("storage:{}",storage["filesystem"]),"kind":"storage","title":"Проверьте хранилище профилей","body":storage["reason"]}));
        }
        let index = self.index.snapshot();
        if index["error"].as_str().is_some_and(|s| !s.is_empty())
            || index["state"] == "database_unavailable"
        {
            rows.push(json!({"id":format!("index:{}",index["failedAt"]),"kind":"index","title":"Не удалось обновить индекс каталога","body":"Подробности в настройках библиотеки, в разделе фоновых задач."}));
        }
        if let Some(key) = self.backups.failed_schedule() {
            rows.push(json!({"id":format!("backup:{key}"),"kind":"backup","title":"Не удалось создать резервную копию по расписанию","body":"Проверьте хранилище и настройки резервного копирования."}));
        }
        let bot = self.delivery.telegram().status();
        if bot["enabled"] == true && bot["error"].as_str().is_some_and(|s| !s.is_empty()) {
            rows.push(json!({"id":"integration:telegram","kind":"integration","title":"Telegram-бот сообщает об ошибке","body":"Проверьте подключение в настройках интеграций."}));
        }
        let release = self.latest_release.read().expect("latest release");
        if !release.is_empty() {
            rows.push(json!({"id":format!("update:{release}"),"kind":"update","title":format!("Доступна версия {release}")}));
        }
        rows
    }
}

pub(super) fn check_releases(state: &Arc<State>, config: &Value) {
    let base = config["checkReleaseLink"]
        .as_str()
        .unwrap_or("https://api.github.com/repos/AceAsket/inpx-web/releases/latest")
        .trim();
    if base.is_empty() {
        return;
    }
    let Ok(installed) = semver::Version::parse(VERSION.trim_start_matches('v')) else {
        return;
    };
    let channel = std::env::var("INPX_UPDATE_CHANNEL")
        .ok()
        .or_else(|| config["updateChannel"].as_str().map(str::to_owned));
    let rc = match channel.as_deref() {
        Some("rc") => true,
        Some("stable") => false,
        _ => !installed.pre.is_empty(),
    };
    let Ok(mut url) = reqwest::Url::parse(base) else {
        return;
    };
    if rc {
        let path = url
            .path()
            .trim_end_matches('/')
            .trim_end_matches("/latest")
            .to_owned();
        url.set_path(&path);
        url.query_pairs_mut().append_pair("per_page", "20");
    }
    let state = Arc::downgrade(state);
    tokio::spawn(async move {
        let Ok(client) = reqwest::Client::builder()
            .user_agent("inpx-web")
            .timeout(Duration::from_secs(8))
            .build()
        else {
            return;
        };
        loop {
            let Some(server) = state.upgrade() else {
                break;
            };
            if let Ok(response) = client
                .get(url.clone())
                .send()
                .await
                .and_then(|r| r.error_for_status())
                && let Ok(payload) = response.json::<Value>().await
            {
                let releases = payload
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_else(|| std::slice::from_ref(&payload));
                let newest = releases
                    .iter()
                    .filter(|r| r["draft"] != true && (rc || r["prerelease"] != true))
                    .filter_map(|r| {
                        semver::Version::parse(r["tag_name"].as_str()?.trim_start_matches('v')).ok()
                    })
                    .filter(|version| {
                        let matches_channel = if rc {
                            !version.pre.is_empty()
                        } else {
                            version.pre.is_empty()
                        };
                        version > &installed && matches_channel
                    })
                    .max();
                *server.latest_release.write().expect("latest release") =
                    newest.map(|v| v.to_string()).unwrap_or_default();
            }
            drop(server);
            tokio::time::sleep(Duration::from_secs(7 * 3600)).await;
        }
    });
}

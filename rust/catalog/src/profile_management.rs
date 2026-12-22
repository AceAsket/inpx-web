use std::collections::HashSet;

use serde_json::{Value, json};

use super::bookmarks::words;
use super::shelves::truthy;
use super::{ReaderState, now, preferences, string, transfer};
use crate::genre_filter::{GenreFilter, GenreFilterPreset, MAX_PRESETS};
use crate::profile_store::Account;
use crate::{Result, crypto_support, profile_decode, profile_password};

pub(super) const ADMIN_ONLY: &str = "Только администратор может управлять профилями";
pub(super) const MISSING: &str = "Пользователь не найден";

pub enum ProfileSessionsChange {
    None,
    Revoke(String),
    KeepCurrent,
    KeepCurrentOnly,
    RefreshScope(Option<String>),
    Login(String),
}

pub struct ProfileChange {
    pub reply: Value,
    pub sessions: ProfileSessionsChange,
}

impl ProfileChange {
    pub(super) fn reply(reply: Value) -> Self {
        Self {
            reply,
            sessions: ProfileSessionsChange::None,
        }
    }
}

impl ReaderState {
    pub fn profile_settings(&self, owner: &str, stamp: &str) -> Result<Value> {
        let snapshot = self.snapshot(stamp)?;
        let user = transfer::user(&snapshot.data, owner)?;
        let mut profile = public_profile(user);
        profile["overviewShelfLayout"] = transfer::overview_layout(&user["overviewShelfLayout"]);
        profile["uiPreferences"] = super::ui_preferences::normalize(&user["uiPreferences"]);
        profile["readerPreferences"] = preferences::normalize(&user["readerPreferences"]);
        Ok(profile)
    }

    pub fn manage_profile(
        &self,
        owner: &str,
        stamp: &str,
        action: &str,
        request: &Value,
        root: &str,
    ) -> Result<ProfileChange> {
        let mut snapshot = self.snapshot(stamp)?;
        let data = &mut snapshot.data;
        let admin = is_admin(transfer::user(data, owner)?);
        let policy = profile_decode::auth_policy(&data["profileAuthPolicy"]);
        let target = string(&request["targetUserId"]).trim();
        if (action != "update-user-profile" || target != owner) && !admin {
            return Err(ADMIN_ONLY.into());
        }
        if matches!(
            action,
            "save-genre-filter-preset" | "delete-genre-filter-preset"
        ) {
            let reply = manage_genre_filter_presets(data, action, request)?;
            self.publish(snapshot, stamp)?;
            return Ok(ProfileChange::reply(reply));
        }
        let users = data["users"]
            .as_array_mut()
            .ok_or("Некорректный файл профилей")?;
        let updated = now();
        let result = match action {
            "create-user-profile" | "update-user-profile" => {
                let create = action == "create-user-profile";
                let excluded = if create { "" } else { target };
                let index = if create {
                    None
                } else {
                    Some(target_index(users, target)?)
                };
                let old = index.map_or(&Value::Null, |index| &users[index]);
                let patch = &request["profile"];
                let field = |key: &str| patch.get(key).unwrap_or(&old[key]);
                let name = words(field("name"));
                if name.is_empty() {
                    return Err("Имя пользователя не должно быть пустым".into());
                }
                if name.encode_utf16().count() > 80 {
                    return Err("Имя пользователя слишком длинное".into());
                }
                let login = login(field("login"));
                if !Account::valid_login(&login) {
                    return Err("Логин должен содержать 3-64 символа: буквы, цифры, точку, дефис или подчёркивание".into());
                }
                let lower = name.to_lowercase();
                if users.iter().any(|user| {
                    user["id"] != excluded && string(&user["name"]).to_lowercase() == lower
                }) {
                    return Err("Пользователь с таким именем уже существует".into());
                }
                if !login.is_empty()
                    && users
                        .iter()
                        .any(|user| user["id"] != excluded && user["login"] == login)
                {
                    return Err("Пользователь с таким логином уже существует".into());
                }
                let password = crypto_support::Secret::new(preferences::text(&patch["password"]));
                let old_hash = string(&old["passwordHash"]);
                let renamed = login != old["login"];
                let changed = renamed || !password.text().is_empty();
                let hash = if password.text().is_empty() {
                    if renamed && old_hash.len() == 64 {
                        return Err("Для смены логина укажите пароль заново".into());
                    }
                    old_hash.to_owned()
                } else {
                    if login.is_empty() {
                        return Err("Для пароля нужно указать логин".into());
                    }
                    profile_password::hash(password.text().as_bytes())?
                };
                if is_admin(old) && login.is_empty() {
                    return Err("Для администратора нужен логин".into());
                }
                let mut user = if create {
                    let id = loop {
                        let id = crypto_support::hex(&crypto_support::random::<8>()?);
                        if users.iter().all(|row| row["id"] != id) {
                            break id;
                        }
                    };
                    json!({"id":id,"isAdmin":false,"createdAt":updated,"readerProgress":{},
                        "readerProgressGeneration":0,"readerProgressResetAt":"","readerBookmarks":{},"audioProgress":{}})
                } else {
                    old.clone()
                };
                user["name"] = name.into();
                user["login"] = login.into();
                user["passwordHash"] = hash.into();
                apply_settings(&mut user, patch);
                if let Some(raw_filter) = patch.get("genreFilter") {
                    if !admin {
                        return Err("Только администратор может изменять ограничение жанров".into());
                    }
                    let filter = GenreFilter::from_input(raw_filter, is_admin(&user))?;
                    user["genreFilter"] = filter.to_value();
                } else if create || is_admin(&user) {
                    user["genreFilter"] = GenreFilter::none().to_value();
                }
                if !has_password(&user) {
                    if policy.otp_required || user["otpRequired"] == true {
                        return Err(if create {
                            "При обязательном OTP у профиля должны быть логин и пароль"
                        } else {
                            "Сначала снимите требование OTP для профиля"
                        }
                        .into());
                    }
                    if !user["profileTotp"].is_null() {
                        return Err("Сначала отключите двухфакторную защиту профиля".into());
                    }
                    if user["opdsAuthEnabled"] == true {
                        return Err(
                            "Для OPDS-авторизации у профиля должен быть логин и пароль".into()
                        );
                    }
                }
                if changed {
                    remove(&mut user, "opdsAppPasswordHash");
                    remove(&mut user, "profileTrustedDevices");
                }
                if let Some(prefs) = patch.get("readerPreferences").filter(|_| !create) {
                    let mut prefs = preferences::normalize(prefs);
                    self.externalize_preferences(target, root, &mut prefs)?;
                    user["readerPreferences"] = prefs;
                }
                user["updatedAt"] = updated.into();
                let reply = json!({"user": public_profile(&user)});
                if let Some(index) = index {
                    users[index] = user;
                } else {
                    users.push(user);
                }
                ProfileChange {
                    reply,
                    sessions: if !create && changed {
                        ProfileSessionsChange::Revoke(target.into())
                    } else {
                        ProfileSessionsChange::None
                    },
                }
            }
            "set-user-genre-filter" => {
                let index = target_index(users, target)?;
                let user = &mut users[index];
                let filter = GenreFilter::from_input(&request["genreFilter"], is_admin(user))?;
                user["genreFilter"] = filter.to_value();
                user["updatedAt"] = updated.into();
                ProfileChange::reply(json!({"user": public_profile(user)}))
            }
            "set-user-profile-blocked" => {
                let blocked = request["blocked"]
                    .as_bool()
                    .ok_or("Укажите состояние профиля")?;
                let index = target_index(users, target)?;
                let user = &mut users[index];
                if target == owner {
                    return Err("Нельзя заблокировать собственный профиль".into());
                }
                if is_admin(user) || anonymous(user) {
                    return Err("Этот профиль нельзя заблокировать".into());
                }
                let reply = json!({"userId":target,"blocked":blocked});
                if (user["blocked"] == true) == blocked {
                    return Ok(ProfileChange::reply(reply));
                }
                if blocked {
                    user["blocked"] = true.into();
                    remove(user, "profileTrustedDevices");
                } else {
                    remove(user, "blocked");
                }
                user["updatedAt"] = updated.into();
                ProfileChange {
                    reply,
                    sessions: ProfileSessionsChange::Revoke(target.into()),
                }
            }
            "delete-user-profile" => {
                let index = target_index(users, target)?;
                if is_admin(&users[index]) {
                    return Err("Нельзя удалить профиль администратора".into());
                }
                users.remove(index);
                let next = users
                    .first()
                    .map_or("", |user| string(&user["id"]))
                    .to_owned();
                if let Some(lists) = data["lists"].as_array_mut() {
                    lists.retain(|list| list["userId"] != target);
                }
                ProfileChange {
                    reply: json!({"success":true,"nextUserId":next}),
                    sessions: ProfileSessionsChange::Revoke(target.into()),
                }
            }
            _ => return Err("Неизвестная команда профиля".into()),
        };
        self.publish(snapshot, stamp)?;
        // A cleanup error must not suppress session revocation after a committed deletion.
        if action == "delete-user-profile"
            && let Err(error) = self.deliveries.clear(target)
        {
            eprintln!("Не удалось очистить историю удалённого профиля: {error}");
        }
        Ok(result)
    }
}

fn apply_settings(user: &mut Value, patch: &Value) {
    for field in ["emailTo", "telegramChatId"] {
        if let Some(value) = patch.get(field) {
            let value = preferences::text(value);
            let value = value.trim();
            if field == "telegramChatId" && value != string(&user[field]) {
                for field in [
                    "telegramBotId",
                    "telegramBotChatId",
                    "telegramBotLinkedAt",
                    "telegramDigestAt",
                ] {
                    user[field] = "".into();
                }
                for field in [
                    "telegramBotAutoLinked",
                    "telegramBotBlocked",
                    "telegramDigest",
                ] {
                    user[field] = false.into();
                }
                user["telegramDigestSeen"] = json!([]);
            }
            user[field] = value.into();
        }
    }
    for field in [
        "defaultDownloadFormat",
        "defaultEmailFormat",
        "defaultTelegramFormat",
        "defaultOpdsFormat",
    ] {
        if let Some(value) = patch.get(field) {
            user[field] = transfer::format(value).into();
        }
    }
    for field in ["emailAsZip", "telegramAsZip", "opdsAuthEnabled"] {
        if let Some(value) = patch.get(field) {
            user[field] = (value == true).into();
        }
    }
    if let Some(layout) = patch.get("overviewShelfLayout") {
        user["overviewShelfLayout"] = transfer::overview_layout(layout);
    }
    for field in ["opdsEnabled", "personalRecommendationsEnabled"] {
        if let Some(value) = patch.get(field) {
            user[field] = (value != false).into();
        }
    }
    if is_admin(user) {
        user["opdsEnabled"] = false.into();
        user["opdsAuthEnabled"] = false.into();
    }
    if user["opdsEnabled"] == false
        || patch.get("opdsAuthEnabled").is_some() && user["opdsAuthEnabled"] == false
    {
        remove(user, "opdsAppPasswordHash");
    }
}

pub(super) fn public_profile(user: &Value) -> Value {
    let download = transfer::format(&user["defaultDownloadFormat"]);
    json!({
        "id":user["id"],"name":user["name"],"login":user["login"],"isAdmin":is_admin(user),
        "hasPassword":has_password(user),"blocked":user["blocked"]==true,
        "otpEnabled":!user["profileTotp"].is_null(),"otpRequired":user["otpRequired"]==true,
        "emailTo":string(&user["emailTo"]),"telegramChatId":string(&user["telegramChatId"]),
        "opdsEnabled":user["opdsEnabled"]!=false,"opdsAuthEnabled":user["opdsAuthEnabled"]==true,
        "emailAsZip":user["emailAsZip"]==true,"telegramAsZip":user["telegramAsZip"]==true,
        "personalRecommendationsEnabled":user["personalRecommendationsEnabled"]!=false,
        "defaultDownloadFormat":download,"defaultOpdsFormat":transfer::format(&user["defaultOpdsFormat"]),
        "defaultEmailFormat":user.get("defaultEmailFormat").map_or(download,transfer::format),
        "defaultTelegramFormat":user.get("defaultTelegramFormat").map_or(download,transfer::format),
        "genreFilter":GenreFilter::from_stored(&user["genreFilter"], is_admin(user)).to_value(),
        "createdAt":user["createdAt"],"updatedAt":user["updatedAt"],
    })
}

fn manage_genre_filter_presets(data: &mut Value, action: &str, request: &Value) -> Result<Value> {
    let mut presets = GenreFilterPreset::from_stored_list(&data["genreFilterPresets"]);
    match action {
        "save-genre-filter-preset" => {
            let existing_ids: HashSet<String> = presets.iter().map(|p| p.id.clone()).collect();
            let preset = GenreFilterPreset::from_input(&request["preset"], &existing_ids)?;
            let lower_name = preset.name.to_lowercase();
            if presets
                .iter()
                .any(|item| item.id != preset.id && item.name.to_lowercase() == lower_name)
            {
                return Err("Пресет с таким названием уже существует".into());
            }
            if let Some(pos) = presets.iter().position(|item| item.id == preset.id) {
                presets[pos] = preset.clone();
            } else {
                if presets.len() >= MAX_PRESETS {
                    return Err("Достигнуто максимальное количество пресетов".into());
                }
                presets.push(preset.clone());
            }
            let stored = Value::Array(presets.iter().map(GenreFilterPreset::to_value).collect());
            data["genreFilterPresets"] = stored.clone();
            Ok(json!({"preset": preset.to_value(), "genreFilterPresets": stored}))
        }
        "delete-genre-filter-preset" => {
            let preset_id = string(&request["presetId"]).trim();
            if preset_id.is_empty() {
                return Err("presetId is empty".into());
            }
            let before = presets.len();
            presets.retain(|item| item.id != preset_id);
            if presets.len() == before {
                return Err("Пресет не найден".into());
            }
            let stored = Value::Array(presets.iter().map(GenreFilterPreset::to_value).collect());
            data["genreFilterPresets"] = stored.clone();
            Ok(json!({"success": true, "genreFilterPresets": stored}))
        }
        _ => Err("Неизвестная команда пресетов".into()),
    }
}

pub(super) fn target_index(users: &[Value], target: &str) -> Result<usize> {
    if target.is_empty() {
        return Err("targetUserId is empty".into());
    }
    users
        .iter()
        .position(|user| user["id"] == target)
        .ok_or_else(|| MISSING.into())
}

pub(super) fn remove(user: &mut Value, field: &str) {
    user.as_object_mut().expect("stored profile").remove(field);
}

pub(super) fn is_admin(user: &Value) -> bool {
    truthy(&user["isAdmin"]) && user["blocked"] != true
}

pub(super) fn anonymous(user: &Value) -> bool {
    user["id"] == "default"
        && !is_admin(user)
        && string(&user["login"]).is_empty()
        && string(&user["passwordHash"]).is_empty()
}

pub(super) fn has_password(user: &Value) -> bool {
    !string(&user["login"]).is_empty() && !string(&user["passwordHash"]).is_empty()
}

pub(super) fn login(value: &Value) -> String {
    preferences::text(value)
        .trim_matches(crate::fb2_prepare::js_space)
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn test_state() -> Result<(tempfile::TempDir, ReaderState)> {
        let dir = tempfile::tempdir()?;
        let data = json!({
            "version": 5,
            "users": [
                {
                    "id": "admin",
                    "name": "Администратор",
                    "login": "admin",
                    "isAdmin": true,
                    "passwordHash": "fixture-hash",
                    "opdsEnabled": false,
                    "opdsAuthEnabled": false
                },
                {
                    "id": "default",
                    "name": "Общий профиль",
                    "login": "",
                    "isAdmin": false,
                    "opdsEnabled": true,
                    "opdsAuthEnabled": false
                }
            ],
            "lists": []
        });
        std::fs::write(dir.path().join("reading-lists.json"), data.to_string())?;
        let state = ReaderState::new(dir.path());
        Ok((dir, state))
    }

    #[test]
    fn admin_only_genre_filter_and_custom_presets() -> Result<()> {
        let (dir, state) = test_state()?;
        let path = dir.path().join("reading-lists.json");
        let stamp = || -> Result<String> {
            Ok(crate::atomic_file::current_stamp(&path)?.expect("profile file stamp"))
        };

        let created = state.manage_profile(
            "admin",
            &stamp()?,
            "create-user-profile",
            &json!({
                "profile": {
                    "name": "Детский профиль",
                    "login": "kid",
                    "password": "kid-password",
                    "genreFilter": {
                        "mode": "allow",
                        "genres": ["child_tale", "child_sf"],
                        "child": true
                    }
                }
            }),
            "",
        )?;
        let kid_id = created.reply["user"]["id"]
            .as_str()
            .expect("created user id")
            .to_string();
        assert_eq!(created.reply["user"]["genreFilter"]["mode"], "allow");
        assert_eq!(created.reply["user"]["genreFilter"]["child"], true);
        assert_eq!(
            created.reply["user"]["genreFilter"]["genres"],
            json!(["child_sf", "child_tale"])
        );

        let admin_restrict = state.manage_profile(
            "admin",
            &stamp()?,
            "set-user-genre-filter",
            &json!({
                "targetUserId": "admin",
                "genreFilter": {"mode": "exclude", "genres": ["love_erotica"], "child": false}
            }),
            "",
        );
        assert!(admin_restrict.is_err());

        let kid_self_strip = state.manage_profile(
            &kid_id,
            &stamp()?,
            "update-user-profile",
            &json!({
                "targetUserId": kid_id,
                "profile": {
                    "name": "Детский профиль",
                    "genreFilter": {"mode": "none", "genres": [], "child": false}
                }
            }),
            "",
        );
        assert!(kid_self_strip.is_err());

        let kid_direct_set = state.manage_profile(
            &kid_id,
            &stamp()?,
            "set-user-genre-filter",
            &json!({
                "targetUserId": kid_id,
                "genreFilter": {"mode": "none", "genres": [], "child": false}
            }),
            "",
        );
        assert!(kid_direct_set.is_err());

        let kid_rename = state.manage_profile(
            &kid_id,
            &stamp()?,
            "update-user-profile",
            &json!({
                "targetUserId": kid_id,
                "profile": {"name": "Маша"}
            }),
            "",
        )?;
        assert_eq!(kid_rename.reply["user"]["genreFilter"]["mode"], "allow");
        assert_eq!(kid_rename.reply["user"]["genreFilter"]["child"], true);

        let updated = state.manage_profile(
            "admin",
            &stamp()?,
            "set-user-genre-filter",
            &json!({
                "targetUserId": kid_id,
                "genreFilter": {
                    "mode": "exclude",
                    "genres": ["love_erotica"],
                    "child": false
                }
            }),
            "",
        )?;
        assert_eq!(updated.reply["user"]["genreFilter"]["mode"], "exclude");
        assert_eq!(updated.reply["user"]["genreFilter"]["child"], false);

        let kid_preset = state.manage_profile(
            &kid_id,
            &stamp()?,
            "save-genre-filter-preset",
            &json!({
                "preset": {
                    "name": "Нельзя",
                    "mode": "exclude",
                    "genres": ["sf"],
                    "child": false
                }
            }),
            "",
        );
        assert!(kid_preset.is_err());

        let saved = state.manage_profile(
            "admin",
            &stamp()?,
            "save-genre-filter-preset",
            &json!({
                "preset": {
                    "name": "Без эротики",
                    "mode": "exclude",
                    "genres": ["love_erotica", "home_sex"],
                    "child": false
                }
            }),
            "",
        )?;
        let preset_id = saved.reply["preset"]["id"]
            .as_str()
            .expect("preset id")
            .to_string();
        assert_eq!(
            saved.reply["genreFilterPresets"].as_array().map(Vec::len),
            Some(1)
        );

        let duplicate = state.manage_profile(
            "admin",
            &stamp()?,
            "save-genre-filter-preset",
            &json!({
                "preset": {
                    "name": "без эротики",
                    "mode": "exclude",
                    "genres": ["love_erotica"],
                    "child": false
                }
            }),
            "",
        );
        assert!(duplicate.is_err());

        let deleted = state.manage_profile(
            "admin",
            &stamp()?,
            "delete-genre-filter-preset",
            &json!({"presetId": preset_id}),
            "",
        )?;
        assert_eq!(
            deleted.reply["genreFilterPresets"].as_array().map(Vec::len),
            Some(0)
        );
        Ok(())
    }
}

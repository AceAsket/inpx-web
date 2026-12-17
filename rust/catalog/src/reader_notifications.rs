use super::{ReaderState, now, profiles, string};
use crate::{Result, crypto_support};
use rquickjs::{CatchResultExt, Context, Function, Runtime};
use serde_json::{Value, json};
use std::sync::LazyLock;

static BADGES: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str::<Value>(include_str!("../../../shared/reading-goals.json"))
        .expect("reading goals")["badges"]
        .take()
});

fn view(input: Value) -> Result<Value> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(16 * 1024 * 1024);
    let ctx = Context::full(&runtime)?;
    ctx.with(|ctx| -> Result<_> {
        ctx.eval::<(), _>(include_str!("../../../shared/NotificationInbox.js"))
            .catch(&ctx)
            .map_err(|e| e.to_string())?;
        let f: Function = ctx.eval("input => JSON.stringify(notificationInbox(input))")?;
        let input = ctx.json_parse(serde_json::to_vec(&input)?)?;
        let reply: String = f.call((input,)).catch(&ctx).map_err(|e| e.to_string())?;
        Ok(serde_json::from_str(&reply)?)
    })
}

fn eligible(user: &Value) -> bool {
    user["blocked"] != true && !profiles::anonymous(user)
}

fn append(user: &mut Value, event: &Value) {
    let mut rows = user["notificationInbox"]["events"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    rows.retain(|row| row["id"] != event["id"]);
    rows.insert(0, event.clone());
    rows.truncate(100);
    user["notificationInbox"]["events"] = rows.into();
}

impl ReaderState {
    pub fn record_admin_notification(&self, stamp: &str, title: &str) -> Result<Value> {
        let mut snapshot = self.snapshot(stamp)?;
        let event = json!({"id":format!("security:{}",crypto_support::hex(&crypto_support::random::<16>()?)),
            "kind":"security","title":title,"at":now()});
        let users = snapshot.data["users"]
            .as_array_mut()
            .ok_or("Нет профилей")?;
        for user in users.iter_mut().filter(|u| profiles::is_admin(u)) {
            append(user, &event);
        }
        self.publish(snapshot, stamp)?;
        Ok(Value::Null)
    }

    pub fn record_notification(&self, stamp: &str, owner: &str, mut event: Value) -> Result<Value> {
        let mut snapshot = self.snapshot(stamp)?;
        if let Some(user) = snapshot.data["users"]
            .as_array_mut()
            .into_iter()
            .flatten()
            .find(|user| user["id"] == owner && eligible(user))
        {
            event["at"] = now().into();
            append(user, &event);
            self.publish(snapshot, stamp)?;
        }
        Ok(Value::Null)
    }

    /// Copy only data needed by the inbox. The caller runs QuickJS after
    /// dropping the profile store lock, without any client-provided payload.
    pub fn notification_list(
        &self,
        owner: &str,
        stamp: &str,
        admin_access: bool,
        summary: bool,
        signals: Vec<Value>,
    ) -> Result<impl FnOnce() -> Result<Value> + use<>> {
        let snapshot = self.snapshot(stamp)?;
        let users = snapshot.data["users"].as_array().ok_or("Нет профилей")?;
        let user = users
            .iter()
            .find(|u| u["id"] == owner && eligible(u))
            .ok_or("need_profile_login")?;
        let admin = admin_access && profiles::is_admin(user);
        let input = json!({"stored":user["notificationInbox"], "earned":user["readingGoals"]["earned"],
            "badges":*BADGES, "signals":signals, "admin":admin, "summary":summary,
            "operation":"list", "payload":{}});
        let recipients = (admin && !summary).then(|| {
            users
                .iter()
                .filter(|u| eligible(u))
                .map(|u| json!({"id":u["id"], "name":u["name"]}))
                .collect::<Vec<_>>()
        });
        Ok(move || {
            let mut reply = view(input)?["view"].take();
            if let Some(rows) = recipients {
                reply["recipients"] = rows.into();
            }
            Ok(reply)
        })
    }

    pub fn notifications(
        &self,
        owner: &str,
        stamp: &str,
        admin_access: bool,
        request: &Value,
        signals: Vec<Value>,
    ) -> Result<Value> {
        if request["action"] == "get-notifications" || request["operation"] == "list" {
            return self.notification_list(
                owner,
                stamp,
                admin_access,
                request["summary"] == true,
                signals,
            )?();
        }
        let mut snapshot = self.snapshot(stamp)?;
        let users = snapshot.data["users"]
            .as_array_mut()
            .ok_or("Нет профилей")?;
        let position = users
            .iter()
            .position(|u| u["id"] == owner && eligible(u))
            .ok_or("need_profile_login")?;
        let admin = admin_access && profiles::is_admin(&users[position]);
        let operation = string(&request["operation"]);
        let payload = &request["payload"];
        let summary = request["summary"] == true;
        let mut changed = false;
        if operation == "announce" {
            if !admin {
                return Err("Требуются права администратора".into());
            }
            let body = string(&payload["body"]).trim();
            if body.is_empty() || body.encode_utf16().count() > 1000 {
                return Err("Введите сообщение до 1000 символов".into());
            }
            let target = string(&payload["recipient"]);
            let event = json!({"id":format!("announcement:{}",crypto_support::hex(&crypto_support::random::<16>()?)),
                "kind":"announcement","title":"Сообщение администратора","body":body,"at":now()});
            for user in users
                .iter_mut()
                .filter(|u| eligible(u) && (target == "*" || u["id"] == target))
            {
                append(user, &event);
                changed = true;
            }
            if !changed {
                return Err("Получатель не найден".into());
            }
        } else if !matches!(operation, "list" | "seen" | "settings") {
            return Err("Неизвестное действие с уведомлениями".into());
        }
        let user = &mut users[position];
        let out = view(
            json!({"stored":user["notificationInbox"], "earned":user["readingGoals"]["earned"],
            "badges":*BADGES, "signals":signals, "admin":admin, "summary":summary,
            "operation":if operation=="announce" {"list"} else {operation}, "payload":if operation=="announce" { &Value::Null } else { payload }}),
        )?;
        if matches!(operation, "seen" | "settings") && user["notificationInbox"] != out["state"] {
            user["notificationInbox"] = out["state"].clone();
            changed = true;
        }
        let mut reply = out["view"].clone();
        if admin && !summary {
            reply["recipients"] = users
                .iter()
                .filter(|u| eligible(u))
                .map(|u| json!({"id":u["id"],"name":u["name"]}))
                .collect();
        }
        if changed {
            self.publish(snapshot, stamp)?;
        }
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn inbox_is_profile_scoped_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("reading-lists.json");
        fs::write(&file,json!({"users":[{"id":"admin","isAdmin":true},{"id":"alice"},{"id":"bob"},{"id":"default"}]}).to_string()).unwrap();
        let call = |owner: &str, action: &str, payload: Value| {
            let state = ReaderState::new(dir.path());
            let stamp = crate::atomic_file::current_stamp(&file).unwrap().unwrap();
            state.notifications(
                owner,
                &stamp,
                owner == "admin",
                &json!({"action":"change-notifications","operation":action,"payload":payload}),
                vec![json!({"kind":"backup","title":"Сбой бэкапа","id":"backup:1"})],
            )
        };
        assert!(call("default", "list", Value::Null).is_err());
        assert!(call("alice", "announce", json!({"recipient":"*","body":"test"})).is_err());
        assert!(call("alice", "append", json!({"kind":"security"})).is_err());
        assert!(
            call(
                "admin",
                "announce",
                json!({"recipient":"missing","body":"test"})
            )
            .is_err()
        );
        assert!(
            call(
                "admin",
                "announce",
                json!({"recipient":"alice","body":"Только для Алисы"})
            )
            .is_ok()
        );
        let alice = call("alice", "list", Value::Null).unwrap();
        assert_eq!(alice["notificationCount"], 1);
        assert!(alice.get("recipients").is_none());
        assert_eq!(alice["notifications"][0]["body"], "Только для Алисы");
        assert_eq!(
            call("bob", "list", Value::Null).unwrap()["notificationCount"],
            0
        );
        let id = &alice["notifications"][0]["id"];
        assert_eq!(
            call("alice", "seen", json!({"ids":[id]})).unwrap()["notificationCount"],
            0
        );
        assert_eq!(
            call("alice", "list", Value::Null).unwrap()["notificationCount"],
            0
        );
        assert!(call("alice", "settings", json!({"kind":"backup","enabled":true})).is_err());
        assert_eq!(
            call(
                "admin",
                "settings",
                json!({"kind":"backup","enabled":false})
            )
            .unwrap()["notificationCount"],
            0
        );
        let admin = call("admin", "announce", json!({"recipient":"*","body":"Всем"})).unwrap();
        assert_eq!(admin["notificationCount"], 1);
        assert_eq!(admin["recipients"].as_array().unwrap().len(), 3);
        assert_eq!(
            call("bob", "list", Value::Null).unwrap()["notificationCount"],
            1
        );
    }
}

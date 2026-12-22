use super::{ReaderState, Snapshot, now, profiles, string};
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

pub(super) fn append(user: &mut Value, event: &Value) {
    let mut rows = user["notificationInbox"]["events"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    rows.retain(|row| row["id"] != event["id"]);
    rows.insert(0, event.clone());
    rows.truncate(100);
    user["notificationInbox"]["events"] = rows.into();
}

// Keep arbitrary request fields out of QuickJS. The shared inbox still decides
// which categories and notification IDs are visible to this profile.
fn mutation_payload(operation: &str, payload: &Value) -> Result<Value> {
    match operation {
        "seen" => {
            let ids = payload["ids"]
                .as_array()
                .filter(|ids| ids.len() <= 256)
                .filter(|ids| {
                    ids.iter()
                        .all(|id| id.as_str().is_some_and(|s| s.len() <= 1024))
                })
                .ok_or("Некорректный список уведомлений")?;
            Ok(json!({"ids":ids}))
        }
        "settings" => {
            let invalid = "Некорректная категория уведомлений";
            let kind = payload["kind"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 64)
                .ok_or(invalid)?;
            let enabled = payload["enabled"].as_bool().ok_or(invalid)?;
            Ok(json!({"kind":kind,"enabled":enabled}))
        }
        "list" | "announce" => Ok(Value::Null),
        _ => Err("Неизвестное действие с уведомлениями".into()),
    }
}

pub struct NotificationRender {
    input: Value,
    recipients: Option<Vec<Value>>,
    update: Option<NotificationUpdate>,
}

pub struct NotificationUpdate {
    snapshot: Snapshot,
    stamp: String,
    position: usize,
}

impl NotificationRender {
    /// Run the shared inbox only after releasing the profile store lock.
    pub fn render(self) -> Result<(Value, Option<NotificationUpdate>)> {
        // An announcement is already in the pending snapshot, possibly only
        // for other profiles. Its list response must not cancel that write.
        let edits_inbox = self.input["operation"] != "list";
        let mut out = view(self.input)?;
        let mut reply = out["view"].take();
        if let Some(rows) = self.recipients {
            reply["recipients"] = rows.into();
        }
        let mut update = self.update;
        if edits_inbox && let Some(change) = &mut update {
            let inbox = &mut change.snapshot.data["users"][change.position]["notificationInbox"];
            if *inbox == out["state"] {
                update = None;
            } else {
                *inbox = out["state"].take();
            }
        }
        Ok((reply, update))
    }
}

impl NotificationUpdate {
    pub fn commit(self, store: &ReaderState, owner: &str, stamp: &str) -> Result<()> {
        if self.stamp != stamp || self.snapshot.data["users"][self.position]["id"] != owner {
            return Err("Состояние читалки изменилось, повторите запрос".into());
        }
        store.publish(self.snapshot, stamp)
    }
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

    pub fn prepare_notifications(
        &self,
        owner: &str,
        stamp: &str,
        admin_access: bool,
        request: &Value,
        signals: Vec<Value>,
    ) -> Result<NotificationRender> {
        let operation = if request["action"] == "get-notifications" {
            "list"
        } else {
            string(&request["operation"])
        };
        let payload = &request["payload"];
        let data = mutation_payload(operation, payload)?;
        let mut snapshot = self.snapshot(stamp)?;
        let users = snapshot.data["users"]
            .as_array_mut()
            .ok_or("Нет профилей")?;
        let position = users
            .iter()
            .position(|u| u["id"] == owner && eligible(u))
            .ok_or("need_profile_login")?;
        let admin = admin_access && profiles::is_admin(&users[position]);
        let summary = request["summary"] == true;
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
            let mut changed = false;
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
        }
        let user = &users[position];
        let input = json!({"stored":user["notificationInbox"], "earned":user["readingGoals"]["earned"],
            "badges":*BADGES, "signals":signals, "admin":admin, "summary":summary,
            "operation":if operation=="announce" {"list"} else {operation}, "payload":data});
        let recipients = (admin && !summary).then(|| {
            users
                .iter()
                .filter(|u| eligible(u))
                .map(|u| json!({"id":u["id"],"name":u["name"]}))
                .collect()
        });
        let update = (operation != "list").then(|| NotificationUpdate {
            snapshot,
            stamp: stamp.to_owned(),
            position,
        });
        Ok(NotificationRender {
            input,
            recipients,
            update,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_bounded_inbox_fields_reach_the_renderer() -> Result<()> {
        let payload = json!({
            "ids":["a"], "kind":"audio", "enabled":true, "ignored":{"text":"x".repeat(65536)}
        });
        assert_eq!(mutation_payload("seen", &payload)?, json!({"ids":["a"]}));
        assert_eq!(
            mutation_payload("settings", &payload)?,
            json!({"kind":"audio","enabled":true})
        );
        for operation in ["list", "announce"] {
            assert_eq!(mutation_payload(operation, &payload)?, Value::Null);
        }
        for ids in [
            json!([{}]),
            json!(vec!["a"; 257]),
            json!(["x".repeat(1025)]),
        ] {
            assert!(mutation_payload("seen", &json!({"ids":ids})).is_err());
        }
        for invalid in [
            json!({"kind":{},"enabled":false}),
            json!({"kind":"x".repeat(65),"enabled":true}),
            json!({"kind":"audio","enabled":"true"}),
        ] {
            assert!(mutation_payload("settings", &invalid).is_err());
        }
        Ok(())
    }

    #[test]
    fn deferred_inbox_update_cannot_overwrite_a_concurrent_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("reading-lists.json");
        fs::write(&file, json!({"users":[{"id":"alice"}]}).to_string())?;
        let state = ReaderState::new(dir.path());
        let stamp = crate::atomic_file::current_stamp(&file)?.unwrap();
        let request = json!({"action":"change-notifications","operation":"settings",
            "payload":{"kind":"audio","enabled":false}});
        let task = state.prepare_notifications("alice", &stamp, false, &request, vec![])?;
        let event = json!({"id":"audio:1","kind":"audio","title":"Ready"});
        state.record_notification(&stamp, "alice", event)?;
        let current = crate::atomic_file::current_stamp(&file)?.unwrap();
        let (_, update) = task.render()?;
        assert!(update.unwrap().commit(&state, "alice", &current).is_err());
        let get = json!({"action":"get-notifications","operation":"settings","payload":request["payload"]});
        let (reply, update) = state
            .prepare_notifications("alice", &current, false, &get, vec![])?
            .render()?;
        assert!(update.is_none());
        assert_eq!(reply["notifications"][0]["id"], "audio:1");
        Ok(())
    }

    #[test]
    fn inbox_is_profile_scoped_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("reading-lists.json");
        fs::write(&file,json!({"users":[{"id":"admin","isAdmin":true},{"id":"alice"},{"id":"bob"},{"id":"default"}]}).to_string()).unwrap();
        let call = |owner: &str, action: &str, payload: Value| -> Result<Value> {
            let state = ReaderState::new(dir.path());
            let stamp = crate::atomic_file::current_stamp(&file).unwrap().unwrap();
            let render = state.prepare_notifications(
                owner,
                &stamp,
                owner == "admin",
                &json!({"action":"change-notifications","operation":action,"payload":payload}),
                vec![json!({"kind":"backup","title":"Сбой бэкапа","id":"backup:1"})],
            )?;
            let (reply, update) = render.render()?;
            if let Some(change) = update {
                change.commit(&state, owner, &stamp)?;
            }
            Ok(reply)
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

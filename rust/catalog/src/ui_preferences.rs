use std::sync::LazyLock;

use serde_json::{Map, Value, json};

use super::{ReaderState, now, transfer};
use crate::Result;

static SCHEMA: LazyLock<Map<String, Value>> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../shared/ui-preferences.json"))
        .expect("valid UI preferences schema")
});

pub(super) fn normalize(input: &Value) -> Value {
    let mut result = Map::new();
    for (key, rule) in SCHEMA.iter() {
        let Some(value) = input.get(key) else {
            continue;
        };
        let valid = match rule.as_str() {
            Some("boolean") => value.is_boolean(),
            Some("pageSize") => value.as_u64().is_some_and(|n| (1..=1000).contains(&n)),
            Some("color") => value.as_str().is_some_and(|s| {
                s.is_empty()
                    || s.len() == 7
                        && s.starts_with('#')
                        && s[1..].bytes().all(|b| b.is_ascii_hexdigit())
            }),
            Some("languages") => value.as_str().is_some_and(|s| {
                s.len() <= 256
                    && s.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_,-".contains(&b))
            }),
            Some("externalLimit") => value.as_u64().is_some_and(|n| (1..=120).contains(&n)),
            _ => rule
                .as_array()
                .is_some_and(|allowed| allowed.contains(value)),
        };
        if valid {
            result.insert(key.clone(), value.clone());
        }
    }
    Value::Object(result)
}

impl ReaderState {
    pub fn update_ui_preferences(
        &self,
        owner: &str,
        stamp: &str,
        patch: &Value,
        initialize: bool,
    ) -> Result<Value> {
        let mut snapshot = self.snapshot(stamp)?;
        let user = transfer::user_mut(&mut snapshot.data, owner)?;
        let mut current = normalize(&user["uiPreferences"]);
        let fields = current.as_object_mut().expect("UI preferences");
        // Two browsers can both see an empty profile before the first write.
        if (!initialize || fields.is_empty())
            && let Value::Object(diff) = normalize(patch)
        {
            fields.extend(diff);
        }
        if !fields.is_empty() && current != user["uiPreferences"] {
            user["uiPreferences"] = current.clone();
            user["updatedAt"] = now().into();
            self.publish(snapshot, stamp)?;
        }
        Ok(json!({"uiPreferences":current}))
    }
}

#[test]
fn only_known_typed_settings_survive() {
    let clean = json!({"showDates":false, "uiTheme":"sepia", "uiAccent":"#AFaf44",
        "limit":50,"langDefault":"ru,en,zh-Hans","discoveryExternalLimit":12});
    assert_eq!(normalize(&clean), clean);
    assert_eq!(
        normalize(&json!({"uiAccent":"#abcdef00","langDefault":"bad\n",
        "limit":999999,"uiDensity":[],"showDates":0,"profileAccessToken":"no",
        "currentUserId":"other","discoveryExternalUrl":"private","darkTheme":true})),
        json!({})
    );
}

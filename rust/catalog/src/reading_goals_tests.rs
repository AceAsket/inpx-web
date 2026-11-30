use super::{engine, transition};
use serde_json::{Value, json};
use std::collections::BTreeSet;

const NOW: i64 = 1744632000; // 2025-04-14 12:00 UTC
const DAY: i64 = 86400;

fn run(input: Value) -> Value {
    engine(input).expect("reading goals evaluation")
}

#[test]
fn reading_goals_events_are_idempotent_across_devices_and_calendar_midnight() {
    let midnight = NOW - NOW % DAY;
    let event = json!({"uid":"one","mode":"text","start":midnight-30,"end":midnight+30});
    let other = json!({"uid":"two","mode":"text","start":midnight,"end":midnight+50});
    let old = json!({"uid":"one","mode":"text","start":midnight-160*DAY,"end":midnight-160*DAY+12});
    let mut state = Value::Null;
    for _ in 0..2 {
        state = run(
            json!({"op":"activity","now":NOW,"request":{"events":[event,other,old]},"state":state}),
        )["state"]
            .clone();
    }
    let out = run(json!({"op":"get","now":NOW,"state":state}));
    let calendar = &out["view"]["calendar"];
    assert_eq!(calendar[(midnight / DAY - 1).to_string()], 30);
    assert_eq!(calendar[(midnight / DAY).to_string()], 50);
    assert_eq!(calendar[(midnight / DAY - 160).to_string()], 12);
    assert_eq!(out["view"]["calendarComplete"], true);
    assert_eq!(out["view"]["calendarThroughDay"], NOW / DAY);
    assert_eq!(
        state["activity"]["one"]["text"].as_array().unwrap().len(),
        2
    );
    let merged = run(json!({"op":"import","now":NOW,"state":state,"incoming":state}));
    assert_eq!(merged, state);
    let other_profile = run(json!({"op":"get","now":NOW}));
    assert_eq!(other_profile["view"]["calendar"], json!({}));
    assert!(
        engine(json!({"op":"activity","now":NOW,"request":{"events":[
        {"uid":"x","mode":"text","start":NOW,"end":NOW+3600}]}}))
        .is_err()
    );
}

#[test]
fn reading_goals_reread_requires_reset_then_a_second_finish() {
    let mut user = json!({});
    let row = |percent: f64, date: &str| json!({"percent":percent,"updatedAt":date});
    assert!(transition(
        &mut user,
        "book",
        &row(1.0, "2025-04-02T00:00:00Z")
    ));
    user["readingGoals"]["history"]["book"]["reread"] = 1743638400.into();
    assert!(!transition(
        &mut user,
        "book",
        &row(1.0, "2025-04-05T00:00:00Z")
    ));
    assert!(transition(
        &mut user,
        "book",
        &row(0.0, "2025-04-06T00:00:00Z")
    ));
    assert!(transition(
        &mut user,
        "book",
        &row(1.0, "2025-04-07T00:00:00Z")
    ));
    assert!(!transition(
        &mut user,
        "book",
        &row(1.0, "2025-04-08T00:00:00Z")
    ));
    let out = run(json!({"op":"get","state":user["readingGoals"],"now":NOW}));
    assert!(out["view"]["earned"]["encore"].is_object());
}

#[test]
fn reading_goals_all_templates_and_badges_use_real_evidence() {
    let catalog: Value =
        serde_json::from_str(include_str!("../../../shared/reading-goals.json")).unwrap();
    let mut state = json!({"history":{"old":{"first":NOW-200*DAY}}});
    let meta = json!([
        {"uid":"a","author":"Writer","genre":"Fiction","year":1975},
        {"uid":"b","author":"Writer","genre":"Fiction","year":1985},
        {"uid":"c","author":"Writer","genre":"Fiction","year":1995},
        {"uid":"old","author":"Other","genre":"Other","year":2004}
    ]);
    let shelves = json!([{"id":"s","name":"На потом","books":["a"]}]);
    // Keep short-deadline and author goals in the month when the books actually finish.
    let start = NOW - 12 * DAY;
    for def in catalog["goals"].as_array().unwrap() {
        let kind = def[0].as_str().unwrap();
        let mut goal = json!({"kind":kind,"target":1,"minutes":1,"weekday":0});
        match kind {
            "reread" => goal["books"] = json!(["old"]),
            "random" | "later" => {
                goal["shelf"] = "s".into();
                goal["books"] = json!(["a"]);
            }
            "buddy" | "slow" => goal["books"] = json!(["a"]),
            "series" => {
                goal["value"] = "Series".into();
                goal["books"] = json!(["a", "b"]);
            }
            "tasting" => goal["books"] = json!(["a", "b", "c"]),
            "author" => goal["value"] = "Writer".into(),
            "genre" => goal["value"] = "Fiction".into(),
            "decades" => goal["decades"] = json!([1970, 1980, 1990]),
            _ => {}
        }
        if ["later", "buddy", "bingo"].contains(&kind) {
            goal["deadline"] = "2025-04-30".into();
        }
        state=run(json!({"op":"save","now":start,"goal":goal,"request":{"id":kind},"state":state,"meta":meta,"shelves":shelves}))["state"].clone();
    }
    let finish = NOW - 5;
    for uid in ["a", "b", "c"] {
        state["history"][uid] = json!({"first":finish,"chapter":finish});
    }
    state["history"]["old"]["again"] = finish.into();
    state["waiting"]["a"] = "2024-06-01T00:00:00Z".into();
    let mut spans: Vec<Value> = (0..10)
        .map(|i| json!([NOW - i * DAY - 1000, NOW - i * DAY - 100]))
        .collect();
    spans.push(json!([NOW - 75 * DAY, NOW - 75 * DAY + 1000]));
    spans.reverse();
    state["activity"]["a"] = json!({"text":spans,"audio":[[NOW-1000,NOW-100]]});
    let marks = json!({"a":[
        {"id":"old","note":"old note","excerpt":"old quote","createdAt":"2024-11-01T00:00:00Z"},
        {"id":"new","note":"new note","excerpt":"another quote","createdAt":"2025-04-13T00:00:00Z"},
        {"id":"third","note":"third","excerpt":"third quote","createdAt":"2025-04-13T00:00:00Z"}
    ]});
    state=run(json!({"op":"visit","now":NOW,"state":state,"request":{"bookUid":"a","markId":"old"},"marks":marks}))["state"].clone();
    let out = run(
        json!({"op":"pick","now":NOW,"state":state,"meta":meta,"shelves":shelves,"marks":marks,"request":{"id":"tasting","bookUid":"a"}}),
    );
    let goals = out["view"]["goals"].as_array().unwrap();
    assert_eq!(goals.len(), 15);
    for g in goals {
        assert_eq!(g["complete"], true, "{}", g);
    }
    let expected: BTreeSet<_> = catalog["badges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b[0].as_str().unwrap())
        .collect();
    let actual: BTreeSet<_> = out["view"]["earned"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(out["view"]["monthNotes"].as_array().unwrap().len(), 2);
    let merged = run(json!({"op":"import","now":NOW,"state":out["state"],"incoming":out["state"]}));
    assert_eq!(merged, out["state"]);
}

#[test]
fn reading_goals_missing_history_and_duplicates_do_not_award_badges() {
    let marks =
        json!({"a":[{"id":"1","excerpt":"one","note":"x"},{"id":"2","excerpt":"one","note":"y"}]});
    let out = run(json!({"op":"get","now":NOW,"marks":marks,
        "progress":{"a":{"percent":1,"updatedAt":"2025-04-01T00:00:00Z"},"alias":{"relinkedTo":"a","percent":1,"updatedAt":"2025-04-01T00:00:00Z"}}}));
    assert_eq!(out["view"]["earned"].as_object().unwrap().len(), 1);
    assert!(out["state"]["history"]["alias"].is_null());
    let visit =
        run(json!({"op":"visit","now":NOW,"marks":marks,"request":{"bookUid":"a","markId":"1"}}));
    assert!(visit["state"]["earned"]["letter"].is_null());
}

use super::*;
use serde_json::{Value, json};

fn envelope(payload: Value) -> Value {
    json!({
        "id": "0193b7c2-0000-7000-8000-000000000001",
        "ts": 1767900000123i64,
        "slot": "s",
        "participants": [{"player": "p01", "role": "actor", "team": "a"}],
        "payload": payload,
    })
}

#[test]
fn design_example_deserializes() {
    let v = json!({
        "id": "0193b7c2-0000-7000-8000-000000000001",
        "ts": 1767900000123i64,
        "slot": "cs2",
        "match": 1,
        "round": 7,
        "participants": [
            {"player": "p03", "role": "actor", "team": "a"},
            {"player": "p08", "role": "victim", "team": "b"}
        ],
        "team": "a",
        "tags": ["headshot"],
        "secret": "match_end",
        "source": "cs2",
        "seq": 1234,
        "payload": {"game": "cs2", "type": "kill", "weapon": "awp", "headshot": true,
            "wallbang": false, "noscope": true, "through_smoke": false,
            "attacker_blind": false, "distance_m": null}
    });
    let e: Event = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(e.match_no, Some(1));
    assert_eq!(e.secret, Some(Secret::MatchEnd));
    assert_eq!(e.game(), "cs2");
    assert_eq!(e.kind(), "kill");
    assert_eq!(e.participants_with_role("victim").count(), 1);
    let back = serde_json::to_value(&e).unwrap();
    assert_eq!(back["payload"]["game"], "cs2");
    assert_eq!(back["payload"]["type"], "kill");
    assert_eq!(back["payload"]["weapon"], "awp");
    assert_eq!(back["match"], 1);
    assert_eq!(back, v);
}

#[test]
fn unknown_fields_accepted() {
    let mut v = envelope(json!({"game": "core", "type": "note", "text": "hi", "extra": 1}));
    v["future"] = json!({"a": 1});
    let e: Event = serde_json::from_value(v).unwrap();
    assert_eq!((e.game(), e.kind()), ("core", "note"));
    assert!(e.tags.is_empty() && e.match_no.is_none());
}

#[test]
fn minimal_envelope_omits_optionals() {
    let v = envelope(json!({"game": "core", "type": "hotkey"}));
    let e: Event = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(serde_json::to_value(&e).unwrap(), v);
}

/// One fixture per game plus extra core/derived types: (game, type, payload).
fn fixtures() -> Vec<Value> {
    vec![
        json!({"game":"core","type":"lifecycle","state":"live"}),
        json!({"game":"core","type":"result_proposed","scope":"match","match_no":2,
            "winner_team":"a","detail":{"score":[13,9]}}),
        json!({"game":"core","type":"void_round","match_no":1,"round_no":3,"reason":"x"}),
        json!({"game":"cs2","type":"round_end","winner_side":"ct","reason":"bomb_defused",
            "score_t":3,"score_ct":4}),
        json!({"game":"cs2","type":"multikill","count":5,"first_kill_at":1,"last_kill_at":9}),
        json!({"game":"trackmania","type":"finish","map":"A01","race_time_ms":41234,
            "position":1,"run_started_at":1767900000000i64}),
        json!({"game":"trackmania","type":"photo_finish","map":"A01","gap_ms":30,
            "race_time_ms":40000}),
        json!({"game":"manhunt","type":"round_end","result":"runner_survived",
            "survival_time_ms":900000}),
        json!({"game":"manhunt","type":"runner_position","pos":
            {"x":1.0,"y":64.0,"z":-3.5,"dimension":"overworld"}}),
        json!({"game":"among_us","type":"game_start","settings":{"discussion_time_ms":15000,
            "voting_time_ms":120000,"confirm_ejects":false,"anonymous_votes":true,
            "task_bar_updates":"always","impostor_count":2,"map":null}}),
        json!({"game":"among_us","type":"meeting_start","reason":"body",
            "discussion_time_ms":15000,"voting_time_ms":120000}),
        json!({"game":"tabg","type":"long_shot","weapon":"awm","distance_m":312.5}),
        json!({"game":"tabg","type":"squad_wipe","squad_size":5}),
        json!({"game":"peak","type":"run_end","reason":"summit","max_height_m":812.3,
            "duration_ms":1800000}),
        json!({"game":"chained","type":"catastrophe","height_lost_m":120.0,
            "fall_duration_ms":9000}),
        json!({"game":"lol","type":"game_snapshot","game_time_ms":600000,
            "blue":{"kills":3,"towers":1,"dragons":1,"barons":0,"gold":20000},
            "red":{"kills":2,"towers":0,"dragons":0,"barons":0,"gold":null}}),
        json!({"game":"lol","type":"comeback","kills_behind":4,"fight_kills":3}),
        json!({"game":"con","type":"raw","data":{"a":[1,2]}}),
    ]
}

/// A fixture is a JSON object without `null` fields round-trips exactly only if it lists all
/// Option fields; we normalise by comparing parsed -> serialized -> parsed instead.
#[test]
fn roundtrip_every_game() {
    let mut games = std::collections::BTreeSet::new();
    for p in fixtures() {
        let v = envelope(p.clone());
        let e: Event = serde_json::from_value(v).unwrap();
        assert_eq!(e.game(), p["game"], "{p}");
        assert_eq!(e.kind(), p["type"], "{p}");
        let s = serde_json::to_string(&e).unwrap();
        let e2: Event = serde_json::from_str(&s).unwrap();
        assert_eq!(e, e2);
        assert_eq!(
            serde_json::to_value(&e).unwrap()["payload"]["type"],
            p["type"]
        );
        games.insert(e.game());
    }
    assert_eq!(games.len(), 10, "{games:?}");
}

#[test]
fn game_and_kind_for_each_game() {
    let cases = [
        (Payload::from(Cs2Event::KnifeKill {}), "cs2", "knife_kill"),
        (
            Payload::from(ManhuntEvent::HeadstartEnd {}),
            "manhunt",
            "headstart_end",
        ),
        (Payload::from(CoreEvent::Hotkey {}), "core", "hotkey"),
        (
            Payload::from(ConEvent::Raw { data: Value::Null }),
            "con",
            "raw",
        ),
        (Payload::from(PeakEvent::Revive {}), "peak", "revive"),
        (Payload::from(TabgEvent::Revive {}), "tabg", "revive"),
        (
            Payload::from(AmongUsEvent::WrongEject {}),
            "among_us",
            "wrong_eject",
        ),
        (
            Payload::from(ChainedEvent::LeadChange { margin_m: 1.0 }),
            "chained",
            "lead_change",
        ),
        (
            Payload::from(TrackmaniaEvent::RoundStart { map: "m".into() }),
            "trackmania",
            "round_start",
        ),
        (
            Payload::from(LolEvent::Ace {
                riot_event_id: None,
            }),
            "lol",
            "ace",
        ),
    ];
    for (p, g, k) in cases {
        assert_eq!((p.game(), p.kind()), (g, k));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!((v["game"].as_str(), v["type"].as_str()), (Some(g), Some(k)));
    }
}

fn collect_property_names(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(Value::Object(props)) = m.get("properties") {
                out.extend(props.keys().cloned());
            }
            m.values().for_each(|x| collect_property_names(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| collect_property_names(x, out)),
        _ => {}
    }
}

#[test]
fn no_reserved_payload_field_names() {
    let schema = serde_json::to_value(schemars::schema_for!(Payload)).unwrap();
    let mut names = Vec::new();
    collect_property_names(&schema, &mut names);
    assert!(names.iter().any(|n| n == "weapon"), "walker found nothing");
    for n in names {
        if n == "game" || n == "type" {
            continue;
        }
        assert!(
            !RESERVED_NAMES.contains(&n.as_str()),
            "reserved payload field `{n}`"
        );
    }
}

#[test]
fn schema_is_up_to_date() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../schema/event.schema.json");
    let mut text = serde_json::to_string_pretty(&event_schema()).unwrap();
    text.push('\n');
    if std::env::var_os("UPDATE_SCHEMA").is_some_and(|v| v == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        return;
    }
    let committed = std::fs::read_to_string(&path)
        .unwrap_or_else(|_| panic!("{} missing; run with UPDATE_SCHEMA=1", path.display()));
    let committed: Value = serde_json::from_str(&committed).unwrap();
    assert_eq!(
        committed,
        event_schema(),
        "schema/event.schema.json is stale; run `UPDATE_SCHEMA=1 cargo test -p lp-proto`"
    );
}

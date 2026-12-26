//! runtime tests with tiny wat plugins turned into components against the wit

use super::runtime::{LogSink, Runtime};
use super::storage::Storage;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const WIT: &str = include_str!("../../../cinder-plugin-api/wit/plugin.wit");

/// test plugin: start logs, sets repeating timer 7, stores k=v
/// "loop..." events spin forever, "trap..." traps, the rest log their data
const PLUGIN: &str = r#"
(module
  (import "cinder:plugin/host@0.1.0" "log" (func $log (param i32 i32 i32)))
  (import "cinder:plugin/host@0.1.0" "set-timer" (func $set_timer (param i32 i32 i32 i32)))
  (import "cinder:plugin/host@0.1.0" "storage-set" (func $storage_set (param i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 4096))
  (data (i32.const 256) "started")
  (data (i32.const 272) "tick")
  (data (i32.const 288) "stopped")
  (data (i32.const 304) "kv")
  (data (i32.const 400) "\01\00\00\00\a4\01\00\00\02\00\00\00")
  (data (i32.const 420) "no")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (i32.and (i32.add (global.get $heap) (i32.sub (local.get 2) (i32.const 1)))
                           (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  (func (export "start") (result i32)
    (call $log (i32.const 1) (i32.const 256) (i32.const 7))
    (call $set_timer (i32.const 7) (i32.const 50) (i32.const 1) (i32.const 64))
    (call $storage_set (i32.const 304) (i32.const 1) (i32.const 305) (i32.const 1) (i32.const 80))
    (i32.const START_RESULT))
  (func (export "on-event") (param i32 i32 i32 i32)
    (if (i32.eq (i32.load8_u (local.get 0)) (i32.const 108)) (then (loop $l (br $l))))
    (if (i32.eq (i32.load8_u (local.get 0)) (i32.const 116)) (then unreachable))
    (call $log (i32.const 2) (local.get 2) (local.get 3)))
  (func (export "on-timer") (param i32)
    (call $log (i32.const 0) (i32.const 272) (i32.const 4)))
  (func (export "stop")
    (call $log (i32.const 1) (i32.const 288) (i32.const 7)))
)
"#;

/// `start_ok` = start returns ok, otherwise the error "no"
fn component(start_ok: bool) -> Vec<u8> {
    encode(&PLUGIN.replace("START_RESULT", if start_ok { "32" } else { "400" }))
}

fn encode(wat: &str) -> Vec<u8> {
    let mut module = wat::parse_str(wat).unwrap();
    let mut resolve = wit_parser::Resolve::default();
    let pkg = resolve.push_str("plugin.wit", WIT).unwrap();
    let world = resolve.select_world(&[pkg], Some("plugin")).unwrap();
    wit_component::embed_component_metadata(
        &mut module,
        &resolve,
        world,
        wit_component::StringEncoding::UTF8,
    )
    .unwrap();
    wit_component::ComponentEncoder::default()
        .module(&module)
        .unwrap()
        .validate(true)
        .encode()
        .unwrap()
}

fn collector() -> (LogSink, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let l = lines.clone();
    let sink: LogSink =
        Arc::new(move |id, level, msg| l.lock().unwrap().push(format!("{id} {level:?} {msg}")));
    (sink, lines)
}

#[test]
fn a_plugin_starts_stores_ticks_gets_events_and_stops() {
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "demo",
            &component(true),
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    p.start().unwrap();
    assert_eq!(
        lines.lock().unwrap().as_slice(),
        ["demo Level::Info started"]
    );
    assert_eq!(
        p.storage_get("k").as_deref(),
        Some("v"),
        "stored through the host"
    );

    let due = p.next_timer().expect("a timer");
    assert!(due > Instant::now());
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(p.take_due(Instant::now()), [7]);
    p.timer(7).unwrap();
    assert!(
        p.next_timer().is_some_and(|t| t > Instant::now()),
        "repeats"
    );
    assert!(p.take_due(Instant::now()).is_empty());

    p.event("hello", r#"{"x":1}"#).unwrap();
    p.stop().unwrap();
    assert_eq!(
        lines.lock().unwrap().as_slice(),
        [
            "demo Level::Info started",
            "demo Level::Debug tick",
            r#"demo Level::Warn {"x":1}"#,
            "demo Level::Info stopped"
        ]
    );
}

/// logs setting "size" on start ("none" if unset), events log their data
const SETTINGS_PLUGIN: &str = r#"
(module
  (import "cinder:plugin/host@0.1.0" "log" (func $log (param i32 i32 i32)))
  (import "cinder:plugin/host@0.1.0" "setting-get" (func $get (param i32 i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 4096))
  (data (i32.const 256) "size")
  (data (i32.const 264) "none")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (i32.and (i32.add (global.get $heap) (i32.sub (local.get 2) (i32.const 1)))
                           (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  (func (export "start") (result i32)
    (call $get (i32.const 256) (i32.const 4) (i32.const 64))
    (if (i32.load8_u (i32.const 64))
      (then (call $log (i32.const 1) (i32.load (i32.const 68)) (i32.load (i32.const 72))))
      (else (call $log (i32.const 1) (i32.const 264) (i32.const 4))))
    (i32.const 32))
  (func (export "on-event") (param i32 i32 i32 i32)
    (call $log (i32.const 1) (local.get 2) (local.get 3)))
  (func (export "on-timer") (param i32))
  (func (export "stop"))
)
"#;

#[test]
fn a_plugin_reads_its_settings_and_hears_changes() {
    use crate::plugin_settings::{changed_event, CHANGED_EVENT};
    use serde_json::json;
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let load = |sink| {
        rt.load_bytes(
            "opts",
            &encode(SETTINGS_PLUGIN),
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap()
    };
    let mut bare = load(sink.clone());
    bare.start().unwrap();

    let mut p = load(sink);
    let values = |n: i64| [("size".to_string(), json!(n))].into_iter().collect();
    assert_eq!(p.set_settings(values(4)), ["size"]);
    p.start().unwrap();
    assert!(
        p.set_settings(values(4)).is_empty(),
        "same value, no change"
    );
    assert_eq!(p.set_settings(values(6)), ["size"]);
    p.event(CHANGED_EVENT, &changed_event("size", &json!(6)))
        .unwrap();
    assert_eq!(
        lines.lock().unwrap().as_slice(),
        [
            "opts Level::Info none",
            "opts Level::Info 4",
            r#"opts Level::Info {"id":"size","value":6}"#
        ]
    );
}

#[test]
fn a_plugin_that_loops_is_stopped_in_time() {
    let rt = Runtime::new().unwrap();
    let (sink, _) = collector();
    let mut p = rt
        .load_bytes(
            "spin",
            &component(true),
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    p.start().unwrap();
    let t0 = Instant::now();
    let e = p.event("loop", "{}").unwrap_err();
    assert!(e.contains("took longer than 250 ms"), "{e}");
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
}

#[test]
fn traps_and_refusals_are_errors_not_crashes() {
    let rt = Runtime::new().unwrap();
    let (sink, _) = collector();
    let mut p = rt
        .load_bytes(
            "trap",
            &component(true),
            BTreeSet::new(),
            Storage::open(None),
            sink.clone(),
        )
        .unwrap();
    p.start().unwrap();
    let e = p.event("trap", "{}").unwrap_err();
    assert!(e.contains("unreachable"), "{e}");

    let mut p = rt
        .load_bytes(
            "no",
            &component(false),
            BTreeSet::new(),
            Storage::open(None),
            sink.clone(),
        )
        .unwrap();
    assert_eq!(p.start().unwrap_err(), "it didn't start: no");

    let e = rt
        .load_bytes(
            "junk",
            b"not wasm",
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .err()
        .unwrap();
    assert!(e.contains("not a WebAssembly component"), "{e}");
}

/// real invisible typing plugin (build it with wasm32-wasip2 first)
/// no discord in the test process so it has to fail cleanly with a reason
#[test]
#[ignore = "needs plugins/invisible-typing built for wasm32-wasip2"]
fn the_invisible_typing_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/invisible-typing/target/wasm32-wasip2/release/invisible_typing.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/invisible-typing first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "invisible-typing",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't hide typing in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

/// real show hidden channels plugin, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/show-hidden-channels built for wasm32-wasip2"]
fn the_show_hidden_channels_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/show-hidden-channels/target/wasm32-wasip2/release/show_hidden_channels.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/show-hidden-channels first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "show-hidden-channels",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't show hidden channels in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

/// real message logger, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/message-logger built for wasm32-wasip2"]
fn the_message_logger_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/message-logger/target/wasm32-wasip2/release/message_logger.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/message-logger first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "message-logger",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't log messages in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

/// real read all notifications, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/read-all-notifications built for wasm32-wasip2"]
fn the_read_all_notifications_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/read-all-notifications/target/wasm32-wasip2/release/read_all_notifications.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/read-all-notifications first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "read-all-notifications",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't mark servers read in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

/// real anonymise file names, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/anonymise-file-names built for wasm32-wasip2"]
fn the_anonymise_file_names_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/anonymise-file-names/target/wasm32-wasip2/release/anonymise_file_names.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/anonymise-file-names first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "anonymise-file-names",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't anonymise file names in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

/// real spotify controls, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/spotify-controls built for wasm32-wasip2"]
fn the_spotify_controls_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/spotify-controls/target/wasm32-wasip2/release/spotify_controls.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/spotify-controls first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "spotify-controls",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't show Spotify in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

fn call_timer(id: &str, sink: LogSink) -> super::runtime::Loaded {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/call-timer/target/wasm32-wasip2/release/call_timer.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/call-timer first");
    Runtime::new()
        .unwrap()
        .load_bytes(id, &bytes, BTreeSet::new(), Storage::open(None), sink)
        .unwrap()
}

/// real call timer, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/call-timer built for wasm32-wasip2"]
fn the_call_timer_plugin_needs_the_top_bar() {
    let (sink, lines) = collector();
    let e = call_timer("call-timer", sink).start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't use the top bar in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
}

/// a whole call, as if the top bar was found
#[test]
#[ignore = "needs plugins/call-timer built for wasm32-wasip2"]
fn the_call_timer_plugin_counts_a_call() {
    use crate::top_bar::tests::{of, pretend};
    pretend();
    let id = "call-timer-counts";
    let (sink, lines) = collector();
    let mut p = call_timer(id, sink);
    p.start().unwrap();
    assert!(of(id).is_empty(), "nothing outside a call");

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    // 1:02:33 and a bit ago
    let since = now - 3_753_200;
    p.event("cinder.voice-joined", &format!("{{\"since\":{since}}}"))
        .unwrap();
    let items = of(id);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].1.text, "1:02:33");
    assert_eq!(items[0].1.color, Some([0x23, 0xa5, 0x5a]));
    assert!(!items[0].1.button);

    let due = p.next_timer().unwrap();
    assert!(due <= Instant::now() + Duration::from_millis(1005));
    std::thread::sleep(due.saturating_duration_since(Instant::now()));
    assert_eq!(p.take_due(Instant::now()), [1]);
    p.timer(1).unwrap();
    assert_eq!(of(id)[0].1.text, "1:02:34");
    assert!(p.next_timer().is_some(), "keeps going");

    p.event("cinder.voice-left", r#"{"seconds":3754}"#).unwrap();
    assert!(of(id).is_empty());
    assert!(p.next_timer().is_none());
    assert_eq!(lines.lock().unwrap().len(), 1, "only the \"on\" line");
}

/// start: a notification (its result code goes to the log as "ok" / "no"), events do it again
const NOTIFY_PLUGIN: &str = r#"
(module
  (import "cinder:plugin/host@0.1.0" "log" (func $log (param i32 i32 i32)))
  (import "cinder:plugin/host@0.1.0" "notify" (func $notify (param i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 4096))
  (data (i32.const 256) "Drink water")
  (data (i32.const 272) "ok")
  (data (i32.const 276) "no")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (i32.and (i32.add (global.get $heap) (i32.sub (local.get 2) (i32.const 1)))
                           (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  (func $go
    (call $notify (i32.const 256) (i32.const 5) (i32.const 262) (i32.const 5) (i32.const 64))
    (if (i32.load8_u (i32.const 64))
      (then (call $log (i32.const 1) (i32.const 276) (i32.const 2)))
      (else (call $log (i32.const 1) (i32.const 272) (i32.const 2)))))
  (func (export "start") (result i32) (call $go) (i32.const 32))
  (func (export "on-event") (param i32 i32 i32 i32) (call $go))
  (func (export "on-timer") (param i32))
  (func (export "stop"))
)
"#;

#[test]
fn a_plugin_shows_a_few_notifications_a_minute() {
    let (sink, lines) = collector();
    let mut p = Runtime::new()
        .unwrap()
        .load_bytes(
            "water",
            &encode(NOTIFY_PLUGIN),
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    p.start().unwrap();
    for _ in 0..5 {
        p.event("again", "{}").unwrap();
    }
    let kept = crate::notify::tests::kept();
    assert_eq!(kept.len(), 5, "the 6th is refused");
    assert_eq!((kept[0].title.as_str(), kept[0].body.as_str()), ("Drink", "water"));
    assert_eq!(lines.lock().unwrap().last().unwrap(), "water Level::Info no");
}

/// start: an in-app notification, a warning, events do it again
const NOTICE_PLUGIN: &str = r#"
(module
  (import "cinder:plugin/host@0.1.0" "log" (func $log (param i32 i32 i32)))
  (import "cinder:plugin/host@0.1.0" "show-notice" (func $notice (param i32 i32 i32 i32 i32 i32)))
  (memory (export "memory") 1)
  (global $heap (mut i32) (i32.const 4096))
  (data (i32.const 256) "Stretch now")
  (data (i32.const 272) "ok")
  (data (i32.const 276) "no")
  (func (export "cabi_realloc") (param i32 i32 i32 i32) (result i32)
    (local $p i32)
    (local.set $p (i32.and (i32.add (global.get $heap) (i32.sub (local.get 2) (i32.const 1)))
                           (i32.sub (i32.const 0) (local.get 2))))
    (global.set $heap (i32.add (local.get $p) (local.get 3)))
    (local.get $p))
  (func $go
    (call $notice (i32.const 256) (i32.const 7) (i32.const 264) (i32.const 3) (i32.const 2) (i32.const 64))
    (if (i32.load8_u (i32.const 64))
      (then (call $log (i32.const 1) (i32.const 276) (i32.const 2)))
      (else (call $log (i32.const 1) (i32.const 272) (i32.const 2)))))
  (func (export "start") (result i32) (call $go) (i32.const 32))
  (func (export "on-event") (param i32 i32 i32 i32) (call $go))
  (func (export "on-timer") (param i32))
  (func (export "stop"))
)
"#;

#[test]
fn a_plugin_pops_up_a_few_notices_a_minute() {
    let _one = crate::notifications::tests::ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    crate::notifications::clear();
    let (sink, lines) = collector();
    let mut p = Runtime::new()
        .unwrap()
        .load_bytes(
            "stretch",
            &encode(NOTICE_PLUGIN),
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    p.start().unwrap();
    for _ in 0..6 {
        p.event("again", "{}").unwrap();
    }
    let up = crate::notifications::showing();
    crate::notifications::clear();
    assert_eq!(up.len(), 1, "the same one again just stays up");
    assert_eq!((up[0].title.as_str(), up[0].text.as_str()), ("Stretch", "now"));
    assert_eq!(up[0].kind, crate::notifications::Kind::Warning);
    assert_eq!(up[0].source.as_deref(), Some("stretch"));
    let lines = lines.lock().unwrap();
    assert_eq!(lines.iter().filter(|l| l.ends_with(" ok")).count(), 6);
    assert_eq!(lines.last().unwrap(), "stretch Level::Info no", "the 7th is refused");
}

#[test]
fn a_plugin_hears_about_each_call_once() {
    use super::voice_event;
    use crate::voice::News;
    let joined = News::Joined {
        since_ms: 5,
        muted: false,
        deafened: false,
    };
    let changed = News::Changed {
        since_ms: 5,
        muted: true,
        deafened: false,
    };
    let left = News::Left {
        since_ms: 5,
        seconds: 60,
    };
    let mut told = None;
    assert_eq!(voice_event(&mut told, &left), None, "never heard of it");
    assert_eq!(
        voice_event(&mut told, &joined),
        Some(("cinder.voice-joined", r#"{"deafened":false,"muted":false,"since":5}"#.into()))
    );
    assert_eq!(voice_event(&mut told, &joined), None, "told already");
    assert_eq!(
        voice_event(&mut told, &changed),
        Some((
            "cinder.voice-changed",
            r#"{"deafened":false,"muted":true}"#.into()
        ))
    );
    assert_eq!(
        voice_event(&mut told, &left),
        Some(("cinder.voice-left", r#"{"seconds":60}"#.into()))
    );
    assert_eq!(voice_event(&mut told, &left), None);
}

static ANSWERS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// web answers, there's no plugin thread in tests
pub(super) fn answered(id: &str, data: &str) {
    ANSWERS.lock().unwrap().push((id.into(), data.into()));
}

fn discord_status(id: &str, granted: bool, sink: LogSink) -> super::runtime::Loaded {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/examples/discord-status/target/wasm32-wasip2/release/discord_status.wasm"
    );
    let bytes = std::fs::read(path).expect("build docs/examples/discord-status first");
    let permissions = granted.then(|| "web:discordstatus.com".to_string());
    Runtime::new()
        .unwrap()
        .load_bytes(
            id,
            &bytes,
            permissions.into_iter().collect(),
            Storage::open(None),
            sink,
        )
        .unwrap()
}

/// the docs' second example with made up answers
#[test]
#[ignore = "needs docs/examples/discord-status built for wasm32-wasip2"]
fn the_discord_status_example_shows_answers() {
    use crate::top_bar::tests::{of, pretend};
    pretend();
    let (sink, _) = collector();
    let e = discord_status("status-no", false, sink.clone())
        .start()
        .unwrap_err();
    assert!(e.contains("Connect to discordstatus.com"), "{e}");

    let id = "status-made-up";
    let mut p = discord_status(id, true, sink);
    p.set_settings(
        [("notify".to_string(), serde_json::json!(true))]
            .into_iter()
            .collect(),
    );
    // start isn't called here, it would go online
    let answer = |indicator: &str, text: &str| {
        let body = format!(r#"{{"status":{{"indicator":"{indicator}","description":"{text}"}}}}"#);
        serde_json::json!({ "id": 1, "status": 200, "body": body }).to_string()
    };
    let mut hear = |data: &str| p.event(crate::web::RESPONSE, data).unwrap();
    hear(&answer("none", "All Systems Operational"));
    let items = of(id);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].1.text, "Discord OK");
    assert_eq!(
        items[0].1.tooltip.as_deref(),
        Some("All Systems Operational")
    );
    assert!(items[0].1.button);
    let before = crate::notify::tests::kept().len();
    hear(&answer("major", "Partial outage"));
    hear(&answer("major", "Partial outage"));
    assert_eq!(of(id)[0].1.text, "Discord issues");
    let kept = crate::notify::tests::kept();
    assert_eq!(kept.len(), before + 1, "once per change");
    assert_eq!(kept.last().unwrap().body, "Partial outage");
    hear(r#"{"id":1,"error":"couldn't connect to the site"}"#);
    assert_eq!(of(id)[0].1.text, "Discord ?");
}

/// every plugin has its own copy, they change along with the real one
#[test]
fn every_copy_of_the_wit_is_current() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut plugins = vec![root.join("plugin-template")];
    for d in ["plugins", "docs/examples"] {
        let all = std::fs::read_dir(root.join(d)).unwrap().flatten();
        plugins.extend(
            all.map(|e| e.path())
                .filter(|p| p.join("Cargo.toml").exists()),
        );
    }
    assert!(plugins.len() >= 12, "{}", plugins.len());
    let same = |s: &str| s.replace("\r\n", "\n");
    let old: Vec<_> = plugins
        .iter()
        .filter(|p| {
            !std::fs::read_to_string(p.join("wit/plugin.wit")).is_ok_and(|w| same(&w) == same(WIT))
        })
        .collect();
    assert!(
        old.is_empty(),
        "copy crates/cinder-plugin-api/wit/plugin.wit into the wit folder of {old:?}"
    );
}

#[test]
#[ignore = "needs plugin-template built for wasm32-wasip2"]
fn the_template_counts_clicks() {
    use crate::top_bar::tests::{of, pretend};
    pretend();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-template");
    let bytes = std::fs::read(root.join("target/wasm32-wasip2/release/my_plugin.wasm"))
        .expect("build plugin-template first");
    let id = "template";
    let (sink, lines) = collector();
    let mut p = Runtime::new()
        .unwrap()
        .load_bytes(id, &bytes, BTreeSet::new(), Storage::open(None), sink)
        .unwrap();
    p.start().unwrap();
    assert_eq!(of(id)[0].1.text, "Clicked 0");
    p.event(crate::top_bar::CLICKED, r#"{"id":1}"#).unwrap();
    p.event(crate::top_bar::CLICKED, r#"{"id":1}"#).unwrap();
    assert_eq!(of(id)[0].1.text, "Clicked 2");
    assert_eq!(p.storage_get("clicks").as_deref(), Some("2"));
    p.stop().unwrap();
    assert_eq!(*lines.lock().unwrap(), ["template Level::Info hello"]);
    // the json is fine apart from the wasm, that's built
    let problems = crate::catalog::read_plugin(id, &root).problems;
    assert_eq!(problems, ["missing plugin.wasm"]);
}

#[test]
fn the_examples_plugin_json_are_fine() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/examples");
    for id in ["ghost-hour", "discord-status", "server-info"] {
        let p = crate::catalog::read_plugin(id, &std::path::Path::new(dir).join(id));
        // only the wasm is missing, that's built
        let problems: Vec<_> = p
            .problems
            .iter()
            .filter(|p| *p != "missing plugin.wasm")
            .collect();
        assert!(problems.is_empty(), "{id}: {problems:?}");
    }
}

#[test]
#[ignore = "needs docs/examples/discord-status built for wasm32-wasip2"]
fn a_plugin_opens_a_few_links_a_minute() {
    let (sink, lines) = collector();
    let mut p = discord_status("status-links", true, sink);
    for _ in 0..4 {
        p.event(crate::top_bar::CLICKED, r#"{"id":1}"#).unwrap();
    }
    assert_eq!(
        *lines.lock().unwrap(),
        ["status-links Level::Warn a plugin can open up to 3 links a minute"]
    );
}

/// the same, asking the real site
#[test]
#[ignore = "uses the internet, needs docs/examples/discord-status built"]
fn live_discord_status_example() {
    use crate::top_bar::tests::{of, pretend};
    pretend();
    let id = "status-live";
    let (sink, _) = collector();
    let mut p = discord_status(id, true, sink);
    p.start().unwrap();
    let by = Instant::now() + Duration::from_secs(40);
    let data = loop {
        let found = ANSWERS
            .lock()
            .unwrap()
            .iter()
            .find(|(i, _)| i == id)
            .map(|(_, d)| d.clone());
        match found {
            Some(d) => break d,
            None => assert!(Instant::now() < by, "no answer"),
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(data.contains("\"status\":200"), "{data}");
    p.event(crate::web::RESPONSE, &data).unwrap();
    assert!(of(id)[0].1.text.starts_with("Discord "));
    assert_ne!(of(id)[0].1.text, "Discord ?");
}

/// the docs' example plugin, no discord here so starting it fails after it set up its hour
#[test]
#[ignore = "needs docs/examples/ghost-hour built for wasm32-wasip2"]
fn the_ghost_hour_example_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/examples/ghost-hour/target/wasm32-wasip2/release/ghost_hour.wasm"
    );
    let bytes = std::fs::read(path).expect("build docs/examples/ghost-hour first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "ghost-hour",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't hide typing in this version of Discord"),
        "{e}"
    );
    let until: u64 = p.storage_get("until").unwrap().parse().unwrap();
    assert!(until > 1_700_000_000_000, "an hour from now in ms");
    assert_eq!(
        *lines.lock().unwrap(),
        ["ghost-hour Level::Info ghost hour started"]
    );
}

fn built(id: &str, wasm: &str, permissions: &[&str], sink: LogSink) -> super::runtime::Loaded {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bytes = std::fs::read(root.join(wasm)).expect("build it first");
    Runtime::new()
        .unwrap()
        .load_bytes(
            id,
            &bytes,
            permissions.iter().map(|p| p.to_string()).collect(),
            Storage::open(None),
            sink,
        )
        .unwrap()
}

#[test]
#[ignore = "needs plugins/friend-alerts built for wasm32-wasip2"]
fn the_friend_alerts_plugin_says_who_it_is() {
    let wasm = "plugins/friend-alerts/target/wasm32-wasip2/release/friend_alerts.wasm";
    let (sink, _) = collector();
    let e = built("friends-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("See your friends"), "{e}");

    let mut p = built("friends", wasm, &["friends", "voice-members"], sink);
    p.set_settings(
        [("online", true), ("offline", false), ("voice", true)]
            .into_iter()
            .map(|(k, v)| (k.to_string(), serde_json::json!(v)))
            .collect(),
    );
    p.start().unwrap();
    let mut said = |event: &str, data: serde_json::Value| {
        let before = crate::notify::tests::kept().len();
        p.event(event, &data.to_string()).unwrap();
        let new = crate::notify::tests::kept().split_off(before);
        new.into_iter().map(|t| (t.title, t.body)).collect::<Vec<_>>()
    };
    let ann = serde_json::json!({"id": "101", "name": "Ann"});
    let status = |before: &str, now: &str| serde_json::json!({"user": ann, "before": before, "status": now});
    let is = |t: &str| vec![("Ann".to_string(), t.to_string())];
    assert_eq!(said("cinder.friend-status", status("offline", "idle")), is("is online"));
    assert!(said("cinder.friend-status", status("idle", "online")).is_empty());
    assert!(said("cinder.friend-status", status("online", "offline")).is_empty(), "off");
    assert!(said("cinder.friend-status", status("offline", "online")).is_empty(), "just said");
    let joined = |friend: bool| {
        serde_json::json!({
            "user": ann, "friend": friend, "server": {"id": "1", "name": "One"},
            "channel": {"id": "12", "name": "Lounge"}
        })
    };
    assert!(said("cinder.voice-member-joined", joined(false)).is_empty());
    assert_eq!(said("cinder.voice-member-joined", joined(true)), is("joined Lounge in One"));
}

#[test]
#[ignore = "needs plugins/custom-notifications built for wasm32-wasip2"]
fn the_custom_notifications_plugin_lets_the_important_ones_through() {
    use serde_json::json;
    let wasm = "plugins/custom-notifications/target/wasm32-wasip2/release/custom_notifications.wasm";
    let (sink, lines) = collector();
    let e = built("notes-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("Read new messages"), "{e}");

    let mut p = built("notes", wasm, &["messages"], sink);
    let mut s = std::collections::BTreeMap::new();
    s.insert("dnd-only".into(), json!(true));
    s.insert("people".into(), json!("ann"));
    s.insert("keywords".into(), json!("outage"));
    s.insert("show-text".into(), json!(true));
    p.set_settings(s);
    p.start().unwrap();
    let mut said = |data: serde_json::Value| {
        let before = crate::notify::tests::kept().len();
        p.event("cinder.message", &data.to_string()).unwrap();
        let new = crate::notify::tests::kept().split_off(before);
        new.into_iter().map(|t| (t.title, t.body, t.launch)).collect::<Vec<_>>()
    };
    let msg = |who: &str, text: &str, status: &str| {
        json!({"id": "123456789012345679", "server": {"id": "123456789012345671", "name": "One"},
            "channel": {"id": "123456789012345672", "name": "general", "kind": "text"},
            "author": {"id": "101", "name": who, "username": who.to_lowercase(), "me": false},
            "text": text, "attachments": 0, "mentions-me": false, "reply-to-me": false,
            "silent": false, "seen": false, "my-status": status})
    };
    assert_eq!(
        said(msg("Ann", "hi", "dnd")),
        vec![(
            "Ann (#general, One)".to_string(),
            "hi".to_string(),
            "discord://-/channels/123456789012345671/123456789012345672/123456789012345679".to_string()
        )]
    );
    assert!(said(msg("Bob", "hi", "dnd")).is_empty(), "not picked");
    assert_eq!(said(msg("Bob", "big OUTAGE", "dnd")).len(), 1, "keyword");
    assert!(said(msg("Ann", "hi", "online")).is_empty(), "only on do not disturb");
    // the text never reaches the log
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("OUTAGE") && !l.contains(" hi")));
}

#[test]
#[ignore = "needs plugins/voice-narrator built for wasm32-wasip2"]
fn the_voice_narrator_plugin_says_who_comes_and_goes() {
    use serde_json::json;
    let wasm = "plugins/voice-narrator/target/wasm32-wasip2/release/voice_narrator.wasm";
    let (sink, _) = collector();
    let e = built("narrator-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("voice channels"), "{e}");

    let mut p = built("narrator", wasm, &["voice-members"], sink);
    let mut s = std::collections::BTreeMap::new();
    for (k, v) in [("only-mine", json!(true)), ("quiet-deafened", json!(true)), ("bots", json!(false)),
        ("me", json!(false)), ("joined", json!("{name} joined")), ("left", json!("{name} left")),
        ("volume", json!(60)), ("speed", json!(2))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let mut said = |event: &str, data: serde_json::Value| {
        let before = crate::speech::tests::said().len();
        p.event(event, &data.to_string()).unwrap();
        crate::speech::tests::said().split_off(before)
    };
    let ev = |who: &str, me: bool, bot: bool, channel: &str| {
        json!({"user": {"id": "1", "name": who, "username": who, "bot": bot, "me": me},
            "server": {"id": "9", "name": "One"}, "channel": {"id": channel, "name": "Lounge"}})
    };
    assert!(said("cinder.voice-member-joined", ev("Ann", false, false, "12")).is_empty(), "i'm not in voice");
    assert!(said("cinder.voice-member-joined", ev("Me", true, false, "12")).is_empty(), "me, off");
    assert_eq!(said("cinder.voice-member-joined", ev("Ann", false, false, "12")), vec![("Ann joined".to_string(), 2, 60)]);
    assert!(said("cinder.voice-member-joined", ev("Bob", false, false, "13")).is_empty(), "elsewhere");
    assert!(said("cinder.voice-member-joined", ev("Music", false, true, "12")).is_empty(), "bot");
    said("cinder.voice-changed", json!({"muted": false, "deafened": true}));
    assert!(said("cinder.voice-member-left", ev("Ann", false, false, "12")).is_empty(), "deafened");
    said("cinder.voice-changed", json!({"muted": false, "deafened": false}));
    assert_eq!(said("cinder.voice-member-left", ev("Ann", false, false, "12"))[0].0, "Ann left");
    said("cinder.voice-left", json!({"seconds": 5}));
    assert!(said("cinder.voice-member-joined", ev("Ann", false, false, "12")).is_empty(), "left the call");
}

#[test]
#[ignore = "needs plugins/auto-status built for wasm32-wasip2"]
fn the_auto_status_plugin_switches_while_in_a_call() {
    use crate::status::{Status, ASKED};
    use serde_json::json;
    let wasm = "plugins/auto-status/target/wasm32-wasip2/release/auto_status.wasm";
    let (sink, lines) = collector();
    let e = built("auto-status-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("Change your status"), "{e}");

    crate::discord_data::tests::pretend(11);
    let status = |s: &str| {
        let ev = json!([{"session_id": "all", "status": s}]).to_string();
        crate::discord_data::tests::feed("SESSIONS_REPLACE", &ev);
    };
    status("online");
    let mut p = built("auto-status", wasm, &["status"], sink);
    let mut s = std::collections::BTreeMap::new();
    for (k, v) in [("status", json!("dnd")), ("fullscreen", json!(false)), ("apps", json!("")),
        ("hours", json!(false)), ("in-call", json!(true)), ("back", json!(true)), ("notice", json!(false))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let asked = || std::mem::take(&mut *ASKED.lock().unwrap());
    asked();
    p.event("cinder.voice-joined", r#"{"since": 0, "muted": false, "deafened": false}"#).unwrap();
    assert_eq!(asked(), vec![Status::Dnd]);
    status("dnd");
    // still in the call, already switched
    p.event("cinder.voice-joined", r#"{"since": 0, "muted": false, "deafened": false}"#).unwrap();
    assert!(asked().is_empty());
    // just switched: discord gets a moment before it switches back
    p.event("cinder.voice-left", r#"{"seconds": 3}"#).unwrap();
    assert!(asked().is_empty());
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("can't")), "{:?}", lines.lock().unwrap());
}

#[test]
#[ignore = "needs plugins/link-cleaner built for wasm32-wasip2"]
fn the_link_cleaner_plugin_passes_its_options_on() {
    use serde_json::json;
    let wasm = "plugins/link-cleaner/target/wasm32-wasip2/release/link_cleaner.wasm";
    let (sink, lines) = collector();
    let mut p = built("link-cleaner", wasm, &[], sink);
    let mut s = std::collections::BTreeMap::new();
    for (k, v) in [("amazon", json!(false)), ("also", json!("ref, ref_*")), ("notice", json!(true))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let (o, source) = crate::links::merged();
    assert_eq!(o.also, vec!["ref", "ref_*"]);
    assert!(!o.shorten_amazon && o.notice);
    assert!(source.is_some());
    assert_eq!(
        crate::links::clean_url("https://a.example/x?ref=1&id=2", &o).as_deref(),
        Some("https://a.example/x?id=2")
    );
    // a bad name in the setting gets refused, the old options stay
    let mut s = std::collections::BTreeMap::new();
    s.insert("also".to_string(), json!("a=b"));
    p.set_settings(s);
    p.event("cinder.settings-changed", r#"{"id": "also", "value": "a=b"}"#).unwrap();
    assert_eq!(crate::links::merged().0.also, vec!["ref", "ref_*"]);
    p.stop().unwrap();
    crate::links::release("link-cleaner");
    assert!(crate::links::merged().0.also.is_empty());
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("failed")));
}

/// discord's data and an icon button, with a made up server
#[test]
#[ignore = "needs docs/examples/server-info built for wasm32-wasip2"]
fn the_server_info_example_counts() {
    use crate::icon_buttons::{at, Place, CLICKED};
    let wasm = "docs/examples/server-info/target/wasm32-wasip2/release/server_info.wasm";
    crate::top_bar::tests::pretend();
    let (sink, lines) = collector();
    let id = "server-info-test";
    let all = ["current-channel", "servers", "voice-members"];
    assert!(built(id, wasm, &all[..1], sink.clone()).start().is_err());

    crate::discord_data::tests::pretend(11);
    let mut p = built(id, wasm, &all, sink.clone());
    p.start().unwrap();
    p.event("cinder.place-changed", "{}").unwrap();
    let mine = || -> Vec<_> {
        let all = at(Place::MessageBox).into_iter();
        all.filter(|(k, _)| k.0 == id).map(|(_, b)| b).collect()
    };
    assert_eq!(mine()[0].tooltip.as_deref(), Some("About One"));
    p.event(CLICKED, r#"{"id":1}"#).unwrap();
    let t = crate::notify::tests::kept().pop().unwrap();
    assert_eq!(t.title, "One");
    assert_eq!(t.body, "12 members, 2 channels, 2 roles, 1 in voice");

    // without "voice-members" it leaves that part out
    let mut q = built(id, wasm, &all[..2], sink);
    q.start().unwrap();
    q.event(CLICKED, r#"{"id":1}"#).unwrap();
    let t = crate::notify::tests::kept().pop().unwrap();
    assert_eq!(t.body, "12 members, 2 channels, 2 roles");

    // a dm: no server, no button
    crate::discord_data::tests::pretend(900);
    p.event("cinder.place-changed", "{}").unwrap();
    assert!(mine().is_empty());
    assert!(lines.lock().unwrap().is_empty());
}

#[test]
fn data_goes_only_where_it_may() {
    use super::{data_for, wants_data};
    use crate::discord_data::world::{News, VOICE_JOINED, VOICE_MEMBERS};
    let news = News {
        event: VOICE_JOINED,
        permission: Some(VOICE_MEMBERS),
        data: serde_json::json!({"user": {"id": "1"}, "friend": true}),
    };
    let may = |p: &[&str]| p.iter().map(|p| p.to_string()).collect::<BTreeSet<_>>();
    assert_eq!(data_for(&may(&["friends"]), &news), None);
    let some = data_for(&may(&["voice-members"]), &news).unwrap();
    assert!(!some.contains("friend"), "that says who's a friend");
    let all = data_for(&may(&["voice-members", "friends"]), &news).unwrap();
    assert!(all.contains("\"friend\":true"));

    let list = |e: &[&str]| e.iter().map(|e| e.to_string()).collect::<Vec<_>>();
    assert!(wants_data(&list(&["cinder.friend-status"])));
    assert!(!wants_data(&list(&["*", "cinder.voice-joined"])));
}

#[test]
fn the_plugins_own_json_is_fine() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    let mut n = 0;
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        if !e.path().join("plugin.json").exists() {
            continue;
        }
        n += 1;
        let id = e.file_name().to_string_lossy().into_owned();
        let p = crate::catalog::read_plugin(&id, &e.path());
        let rest: Vec<_> = p
            .problems
            .iter()
            .filter(|p| *p != "missing plugin.wasm")
            .collect();
        assert!(rest.is_empty(), "{id}: {rest:?}");
    }
    assert!(n >= 10, "{n}");
}

fn page_rows(id: &str) -> Vec<Vec<(String, String)>> {
    crate::plugin_page::of(id)
        .into_iter()
        .map(|(_, s)| s.rows.into_iter().map(|r| (r.text, r.detail)).collect())
        .collect()
}

#[test]
#[ignore = "needs plugins/voice-log built for wasm32-wasip2"]
fn the_voice_log_plugin_keeps_calls() {
    use serde_json::json;
    let wasm = "plugins/voice-log/target/wasm32-wasip2/release/voice_log.wasm";
    let (sink, lines) = collector();
    let e = built("voice-log-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("voice channels"), "{e}");

    let id = "voice-log-test";
    let mut p = built(id, wasm, &["voice-members"], sink);
    p.start().unwrap();
    assert!(page_rows(id).iter().all(|s| s.is_empty()), "nothing yet");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let ev = |who: &str, me: bool| {
        json!({"user": {"id": who, "name": who, "username": who, "bot": false, "me": me},
            "server": {"id": "9", "name": "One"}, "channel": {"id": "12", "name": "Lounge"}})
        .to_string()
    };
    p.event("cinder.voice-joined", &json!({"since": now - 125_000}).to_string()).unwrap();
    p.event("cinder.voice-member-joined", &ev("Me", true)).unwrap();
    p.event("cinder.voice-member-joined", &ev("Ann", false)).unwrap();
    assert_eq!(page_rows(id)[0][0].0, "Now: Lounge · One — with Ann");
    p.event("cinder.voice-left", r#"{"seconds": 125}"#).unwrap();
    let rows = page_rows(id);
    assert_eq!(rows[0].len(), 1);
    assert_eq!(rows[0][0].0, "Lounge · One — with Ann");
    assert!(rows[0][0].1.starts_with("Today ") && rows[0][0].1.ends_with(" · 2 min"), "{:?}", rows[0][0]);
    assert_eq!(rows[1][0].0, "2 min in 1 call");
    assert!(p.storage_get("calls").unwrap().contains("Ann"));
    // too short to keep
    p.event("cinder.voice-joined", &json!({"since": now}).to_string()).unwrap();
    p.event("cinder.voice-left", r#"{"seconds": 1}"#).unwrap();
    assert_eq!(page_rows(id)[0].len(), 1);
    p.event(crate::plugin_page::CLICKED, r#"{"id": 1}"#).unwrap();
    assert!(page_rows(id)[0].is_empty() && p.storage_get("calls").is_none());
    p.stop().unwrap();
    crate::plugin_page::release(id);
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("can't")));
}

#[test]
#[ignore = "needs plugins/friend-activity built for wasm32-wasip2"]
fn the_friend_activity_plugin_writes_a_timeline() {
    use serde_json::json;
    let wasm = "plugins/friend-activity/target/wasm32-wasip2/release/friend_activity.wasm";
    let (sink, _) = collector();
    let e = built("friend-activity-no", wasm, &["voice-members"], sink.clone()).start().unwrap_err();
    assert!(e.contains("See your friends"), "{e}");

    let id = "friend-activity-test";
    let mut p = built(id, wasm, &["friends", "voice-members"], sink);
    let mut s = std::collections::BTreeMap::new();
    for (k, v) in [("online", json!(true)), ("statuses", json!(false)), ("voice", json!(true)), ("only", json!(""))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let user = |who: &str| json!({"id": who, "name": who, "username": who.to_lowercase(), "bot": false, "me": false});
    let status = |who: &str, before: &str, now: &str| {
        json!({"user": user(who), "before": before, "status": now}).to_string()
    };
    let voice = |who: &str, friend: bool| {
        json!({"user": user(who), "server": {"id": "9", "name": "One"},
            "channel": {"id": "12", "name": "Lounge"}, "friend": friend})
        .to_string()
    };
    p.event("cinder.friend-status", &status("Ann", "offline", "online")).unwrap();
    p.event("cinder.friend-status", &status("Ann", "online", "idle")).unwrap();
    p.event("cinder.voice-member-joined", &voice("Ann", true)).unwrap();
    p.event("cinder.voice-member-joined", &voice("Stranger", false)).unwrap();
    p.event("cinder.voice-member-left", &voice("Ann", true)).unwrap();
    let feed: Vec<String> = page_rows(id)[1].iter().map(|r| r.0.clone()).collect();
    assert_eq!(feed, ["Ann left voice", "Ann joined Lounge · One", "Ann came online"]);
    assert_eq!(page_rows(id)[1][0].1, "Just now");
    p.event(crate::plugin_page::CLICKED, r#"{"id": 2}"#).unwrap();
    assert!(page_rows(id)[1].is_empty());
    p.stop().unwrap();
    crate::plugin_page::release(id);
}

#[test]
#[ignore = "needs plugins/game-night built for wasm32-wasip2"]
fn the_game_night_plugin_calls_when_friends_gather() {
    use serde_json::json;
    let wasm = "plugins/game-night/target/wasm32-wasip2/release/game_night.wasm";
    let (sink, lines) = collector();
    let e = built("game-night-no", wasm, &["voice-members"], sink.clone()).start().unwrap_err();
    assert!(e.contains("See your friends"), "{e}");

    let id = "game-night-test";
    let mut p = built(id, wasm, &["voice-members", "friends"], sink);
    let mut s = std::collections::BTreeMap::new();
    for (k, v) in [("at-least", json!(2)), ("only-free", json!(true)), ("how", json!("windows")),
        ("say", json!(false)), ("quiet", json!(30))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let mut told = |event: &str, who: &str, friend: bool, channel: &str| {
        let data = json!({"user": {"id": who, "name": who, "username": who, "bot": false, "me": who == "Me"},
            "server": {"id": "123456789012345671", "name": "One"},
            "channel": {"id": channel, "name": "Lounge"}, "friend": friend});
        let before = crate::notify::tests::kept().len();
        p.event(event, &data.to_string()).unwrap();
        let new = crate::notify::tests::kept().split_off(before);
        new.into_iter().map(|t| (t.title, t.body, t.launch)).collect::<Vec<_>>()
    };
    let lounge = "123456789012345672";
    assert!(told("cinder.voice-member-joined", "Ann", true, lounge).is_empty());
    assert!(told("cinder.voice-member-joined", "Stranger", false, lounge).is_empty(), "not a friend");
    assert_eq!(
        told("cinder.voice-member-joined", "Bob", true, lounge),
        vec![(
            "Friends are hanging out".to_string(),
            "Ann and Bob are in Lounge (One)".to_string(),
            "discord://-/channels/123456789012345671/123456789012345672".to_string()
        )]
    );
    assert!(told("cinder.voice-member-joined", "Cy", true, lounge).is_empty(), "said already");
    assert_eq!(page_rows(id)[0], vec![("Lounge · One".to_string(), "Ann, Bob and Cy".to_string())]);
    // in voice myself: quiet
    told("cinder.voice-member-joined", "Me", false, "13");
    told("cinder.voice-member-joined", "Di", true, "14");
    assert!(told("cinder.voice-member-joined", "Ed", true, "14").is_empty());
    p.stop().unwrap();
    crate::plugin_page::release(id);
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("Warn")), "{:?}", lines.lock().unwrap());
}

#[test]
#[ignore = "needs plugins/away-when-locked built for wasm32-wasip2"]
fn the_away_when_locked_plugin_stays_put_while_someones_there() {
    use serde_json::json;
    let wasm = "plugins/away-when-locked/target/wasm32-wasip2/release/away_when_locked.wasm";
    let (sink, lines) = collector();
    let e = built("away-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("Change your status"), "{e}");

    crate::discord_data::tests::pretend(11);
    let ev = json!([{"session_id": "all", "status": "online"}]).to_string();
    crate::discord_data::tests::feed("SESSIONS_REPLACE", &ev);
    let mut p = built("away", wasm, &["status"], sink);
    let mut s = std::collections::BTreeMap::new();
    // the lock screen and the idle check off: whatever this pc is doing, nothing to do
    for (k, v) in [("status", json!("idle")), ("locked", json!(false)), ("idle", json!(0))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    p.timer(1).unwrap();
    p.stop().unwrap();
    let lines = lines.lock().unwrap();
    assert!(lines.iter().all(|l| !l.contains("switched") && !l.contains("Warn")), "{lines:?}");
}

#[test]
#[ignore = "needs plugins/server-pulse built for wasm32-wasip2"]
fn the_server_pulse_plugin_counts_without_keeping_text() {
    use serde_json::json;
    let wasm = "plugins/server-pulse/target/wasm32-wasip2/release/server_pulse.wasm";
    let (sink, lines) = collector();
    let e = built("pulse-no", wasm, &[], sink.clone()).start().unwrap_err();
    assert!(e.contains("Read new messages"), "{e}");

    let id = "server-pulse-test";
    let mut p = built(id, wasm, &["messages"], sink);
    let mut s = std::collections::BTreeMap::new();
    for (k, v) in [("top", json!(5)), ("dms", json!(false)), ("mine", json!(true)), ("bots", json!(false))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let msg = |server: serde_json::Value, channel: &str, bot: bool| {
        json!({"id": "1", "server": server, "channel": {"id": channel, "name": channel, "kind": "text"},
            "author": {"id": "5", "name": "Ann", "username": "ann", "bot": bot, "me": false},
            "text": "secret words", "attachments": 0, "mentions-me": false, "mentions-everyone": false,
            "reply-to-me": false, "silent": false, "seen": false, "my-status": "online"})
        .to_string()
    };
    let one = json!({"id": "9", "name": "One"});
    for _ in 0..3 {
        p.event("cinder.message", &msg(one.clone(), "general", false)).unwrap();
    }
    p.event("cinder.message", &msg(json!({"id": "8", "name": "Two"}), "memes", false)).unwrap();
    p.event("cinder.message", &msg(one.clone(), "general", true)).unwrap();
    p.event("cinder.message", &msg(serde_json::Value::Null, "dm", false)).unwrap();
    p.timer(1).unwrap();
    let rows = page_rows(id);
    assert_eq!(rows[0][0].0, "4 messages", "no bot, no dm");
    assert_eq!(rows[1][0], ("One".to_string(), "3 messages · 75%".to_string()));
    assert_eq!(rows[2][0], ("#general".to_string(), "One · 3 messages".to_string()));
    p.stop().unwrap();
    let saved = p.storage_get("today").unwrap();
    assert!(saved.contains("general") && !saved.contains("secret"));
    p.start().unwrap();
    assert_eq!(page_rows(id)[0][0].0, "4 messages", "kept over a restart");
    p.event(crate::plugin_page::CLICKED, r#"{"id": 1}"#).unwrap();
    assert_eq!(page_rows(id)[0][0].0, "0 messages");
    p.stop().unwrap();
    crate::plugin_page::release(id);
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("secret") && !l.contains("Warn")));
}

#[test]
#[ignore = "needs plugins/welcome-back built for wasm32-wasip2"]
fn the_welcome_back_plugin_waits_while_someones_there() {
    use serde_json::json;
    let wasm = "plugins/welcome-back/target/wasm32-wasip2/release/welcome_back.wasm";
    let (sink, lines) = collector();
    let e = built("welcome-no", wasm, &["voice-members"], sink.clone()).start().unwrap_err();
    assert!(e.contains("See your friends"), "{e}");

    let id = "welcome-back-test";
    let mut p = built(id, wasm, &["friends", "messages", "voice-members"], sink);
    let mut s = std::collections::BTreeMap::new();
    // the lock screen and the idle check off: whatever this pc is doing, never away
    for (k, v) in [("locked", json!(false)), ("idle", json!(0)), ("how", json!("windows"))] {
        s.insert(k.to_string(), v);
    }
    p.set_settings(s);
    p.start().unwrap();
    let user = json!({"id": "1", "name": "Ann", "username": "ann", "bot": false, "me": false});
    p.event("cinder.friend-status", &json!({"user": user, "before": "offline", "status": "online"}).to_string())
        .unwrap();
    p.event("cinder.message", &json!({"author": user, "channel": {"id": "2", "name": "Ann", "kind": "dm"},
        "server": null, "text": "hey", "mentions-me": false, "reply-to-me": false}).to_string())
        .unwrap();
    let before = crate::notify::tests::kept().len();
    p.timer(1).unwrap();
    assert_eq!(crate::notify::tests::kept().len(), before);
    let cards = crate::plugin_page::of(id);
    assert_eq!(cards.len(), 1);
    assert!(cards[0].1.rows.is_empty() && !cards[0].1.empty.is_empty());
    p.stop().unwrap();
    crate::plugin_page::release(id);
    assert!(lines.lock().unwrap().iter().all(|l| !l.contains("Warn")), "{:?}", lines.lock().unwrap());
}

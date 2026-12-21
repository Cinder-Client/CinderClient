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

/// real call timer, no discord here so it fails cleanly
#[test]
#[ignore = "needs plugins/call-timer built for wasm32-wasip2"]
fn the_call_timer_plugin_runs() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../plugins/call-timer/target/wasm32-wasip2/release/call_timer.wasm"
    );
    let bytes = std::fs::read(path).expect("build plugins/call-timer first");
    let rt = Runtime::new().unwrap();
    let (sink, lines) = collector();
    let mut p = rt
        .load_bytes(
            "call-timer",
            &bytes,
            BTreeSet::new(),
            Storage::open(None),
            sink,
        )
        .unwrap();
    let e = p.start().unwrap_err();
    assert!(
        e.starts_with("it didn't start: can't time calls in this version of Discord"),
        "{e}"
    );
    assert!(lines.lock().unwrap().is_empty());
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

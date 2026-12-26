# Cinder plugin API

This is the reference for writing Cinder plugins: what a plugin is, how Cinder loads
and runs it, every function it can call, the limits it runs under, and a complete
example you can build and try.

Plugin API version: **0.1** (WIT package `cinder:plugin@0.1.0`)

## Contents

1. [What a plugin is](#1-what-a-plugin-is)
2. [Quick start](#2-quick-start)
3. [The plugin folder and `plugin.json`](#3-the-plugin-folder-and-pluginjson)
4. [Lifecycle](#4-lifecycle)
5. [Exports: what your plugin provides](#5-exports-what-your-plugin-provides)
6. [The `host` interface](#6-the-host-interface)
7. [The `discord` interface](#7-the-discord-interface)
   - [The `top-bar` interface](#the-top-bar-interface)
   - [The `buttons` interface](#the-buttons-interface)
   - [The `web` interface](#the-web-interface)
   - [The `data` interface](#the-data-interface)
   - [The `page` interface](#the-page-interface)
8. [Events](#8-events)
9. [Permissions](#9-permissions)
10. [Sandbox and limits](#10-sandbox-and-limits)
11. [Logging and debugging](#11-logging-and-debugging)
12. [Worked example: Ghost Hour](#12-worked-example-ghost-hour)
13. [Other languages](#13-other-languages)
14. [Versioning and compatibility](#14-versioning-and-compatibility)
15. [Error messages](#15-error-messages)
16. [What plugins can't do (yet)](#16-what-plugins-cant-do-yet)
17. [Sharing your plugin](#17-sharing-your-plugin)
18. [The full WIT file](#18-the-full-wit-file)

---

## 1. What a plugin is

A Cinder plugin is a **WebAssembly component**: a `.wasm` file built against the
interface in [`crates/cinder-plugin-api/wit/plugin.wit`](../crates/cinder-plugin-api/wit/plugin.wit).
Next to it sits a small `plugin.json` that names the plugin and says which API it was
built for.

Cinder runs every plugin inside a sandbox (wasmtime). A plugin:

- **can** write to Cinder's log, keep up to 1 MiB of its own data across restarts, set
  timers, receive events from Cinder, show Windows notifications, put text and buttons
  in Discord's top bar and message box, and switch on the Discord changes Cinder offers
  (invisible typing, hidden channels, the message logger and the rest; see
  [section 7](#7-the-discord-interface));
- **can**, if the user allows it, see the open channel, the user's servers, friends and
  who's in voice channels, send https requests to the sites it names, and put text on the
  clipboard (see [section 9](#9-permissions));
- **can't** touch files, the rest of the network, environment variables, other plugins,
  Discord's memory, or anything else on the computer. It only gets what the interface
  offers.

A plugin never runs inside Discord's own threads. Everything it asks for goes
through Cinder, and Cinder does the actual work in Discord. If a plugin crashes, hangs
or misbehaves, Cinder stops it, undoes the Discord changes it made, and shows why
on the Plugins page. Discord and the other plugins carry on.

Any language that can build a WebAssembly component works. This guide uses **Rust**,
which is what Cinder's own plugins are written in. [Section 13](#13-other-languages)
covers the others.

---

## 2. Quick start

This builds a plugin that turns on invisible typing and logs a line.

### What you need

- Rust 1.82 or newer ([rustup.rs](https://rustup.rs))
- The WebAssembly target:

  ```
  rustup target add wasm32-wasip2
  ```

- Cinder installed, so you can try the plugin in Discord.

`wasm32-wasip2` builds a component directly. No extra tools (like `wasm-tools` or
`cargo-component`) are needed.

### The short way: the template

Copy the [`plugin-template`](../plugin-template) folder. It's a small working plugin with
`plugin.wit` already in it, and its `build.bat` builds it and puts it into Cinder. Change
the name in `Cargo.toml` and `plugin.json`, write your code in `src/lib.rs`, and run
`build.bat`. Its `HOW-TO.txt` has the steps.

The rest of this section does the same by hand.

### 1. Make the crate

```
cargo new --lib my-plugin
cd my-plugin
mkdir wit
```

Copy [`plugin.wit`](../crates/cinder-plugin-api/wit/plugin.wit) into `wit/plugin.wit`.
That file is the whole contract between your plugin and Cinder. Don't change it: it says
what Cinder offers, and is the same for every plugin. Cinder's own plugins in `plugins/`
have the same copy.

### 2. `Cargo.toml`

```toml
[package]
name = "my-plugin"
version = "0.1.0"
edition = "2021"

[lib]
crate-type = ["cdylib"]

[dependencies]
wit-bindgen = "0.64"

[profile.release]
opt-level = "s"
lto = true
strip = true
```

`crate-type = ["cdylib"]` is required, because a plugin is a library that Cinder
loads, not a program. The release profile keeps the `.wasm` small; it isn't required.

### 3. `src/lib.rs`

```rust
wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

struct MyPlugin;

impl Guest for MyPlugin {
    fn start() -> Result<(), String> {
        discord::hide_typing(true)?;
        host::log(Level::Info, "hello from my plugin, typing is hidden");
        Ok(())
    }

    fn on_event(_name: String, _data: String) {}

    fn on_timer(_id: u32) {}

    fn stop() {
        host::log(Level::Info, "bye");
    }
}

export!(MyPlugin);
```

`wit_bindgen::generate!` reads `wit/plugin.wit` and creates:

- the `Guest` trait: the four functions your plugin must provide;
- the modules `cinder::plugin::host` and `cinder::plugin::discord`: the functions you
  can call;
- the `export!` macro, which connects your type to the component's exports.

### 4. `plugin.json`

```json
{
  "name": "My Plugin",
  "version": "0.1.0",
  "author": "you",
  "description": "Hides typing and says hello.",
  "api": "0.1"
}
```

### 5. Build

```
cargo build --release --target wasm32-wasip2
```

The result is `target/wasm32-wasip2/release/my_plugin.wasm` (dashes in the crate name
become underscores).

### 6. Install

1. Make a folder `%LocalAppData%\Cinder\plugins\my-plugin\`. The folder name is the
   plugin's id.
2. Copy `plugin.json` into it.
3. Copy `my_plugin.wasm` into it **as `plugin.wasm`**.

Cinder looks at the plugins folder every 3 seconds. Open Cinder's settings (the Cinder
section in Discord's settings, or Ctrl+Shift+Comma) and go to **Plugins**. "My Plugin"
shows up there, switched off. Switch it on.

Your log line appears in `%LocalAppData%\Cinder\logs\cinder-core.log`:

```
[INFO ] cinder_core::plugins::runtime: plugin[my-plugin]: hello from my plugin, typing is hidden
```

From now on, every time you copy a new `plugin.wasm` over the old one, Cinder stops
the plugin and starts the new build within about 3 seconds. You don't need to restart
Discord.

---

## 3. The plugin folder and `plugin.json`

### Where plugins live

```
%LocalAppData%\Cinder\plugins\
    my-plugin\            <- folder name = plugin id
        plugin.json
        plugin.wasm
```

The **folder name is the plugin's id**. Cinder uses it in the log, in settings, and
for the plugin's storage file. Rules:

- letters, digits, `-`, `_` and `.` only;
- 1 to 64 characters;
- can't start with `.`.

A folder that breaks these rules still shows on the Plugins page, with the problem
listed, but it won't run.

### `plugin.json` fields

| Field | Required | Type | Meaning |
|---|---|---|---|
| `api` | **yes** | string | The plugin API version the plugin was built for. Must be `"0.1"`. |
| `name` | no | string | Name shown on the Plugins page. Defaults to the folder name. |
| `version` | no | string | Shown on the plugin's page. Free text; `"1.2.0"` style is recommended. |
| `author` | no | string | Shown on the plugin's page. |
| `description` | no | string | Shown in the plugin's About card. Write it for the people using the plugin. |
| `main` | no | string | The `.wasm` file to run. Defaults to `"plugin.wasm"`. Must be a plain path inside the plugin folder: no `..`, no drive letters, no absolute paths. |
| `permissions` | no | list of strings | Permissions the plugin asks for. See [section 9](#9-permissions). |
| `events` | no | list of strings | Events the plugin wants to receive. `"*"` means all. See [section 8](#8-events). |
| `settings` | no | list of objects | Options people can change on the plugin's page. See [Plugin options](#plugin-options-settings). |

Unknown fields are ignored. A `plugin.json` that isn't valid JSON, or that doesn't
say `"api": "0.1"`, is listed as a problem on the Plugins page and the plugin isn't
started.

Full example:

```json
{
  "name": "Ghost Hour",
  "version": "1.0.0",
  "author": "Cinder",
  "description": "For one hour after you switch it on, nobody sees you typing and the files you send get random names.",
  "api": "0.1",
  "main": "plugin.wasm",
  "permissions": [],
  "events": ["cinder.theme-changed"]
}
```

### Plugin options (`settings`)

A plugin can list options under `"settings"`. Cinder draws them in an **Options** card
on the plugin's page, saves what people pick, and hands the values to the plugin with
[`setting-get`](#setting-getid-string---optionstring). Changing an option doesn't
restart the plugin: it gets a [`cinder.settings-changed`](#cindersettings-changed) event.

```json
"settings": [
  { "type": "heading", "label": "Look" },
  { "id": "greeting", "type": "text", "label": "Greeting", "default": "hi", "max": 40, "placeholder": "say something" },
  { "id": "loud", "type": "toggle", "label": "Loud mode", "help": "Logs more.", "default": false },
  { "id": "delay", "type": "slider", "label": "Delay", "min": 0, "max": 60, "step": 5, "unit": "s", "default": 10 },
  { "id": "tint", "type": "colour", "label": "Tint", "default": "#ff8a3d" },
  { "id": "mode", "type": "select", "label": "Mode", "options": [{ "value": "calm", "label": "Calm" }, "wild"], "default": "calm" }
]
```

| `type` | Control | Value the plugin gets | Extra fields |
|---|---|---|---|
| `toggle` | switch | `true` / `false` | `default` (false) |
| `text` | text box, saved when it loses focus | text | `default` (""), `max` characters (500, up to 10000), `placeholder`, `multiline` |
| `number` / `slider` | slider when both `min` and `max` are set, a number box otherwise | number | `default`, `min`, `max`, `step`, `unit` |
| `colour` (or `color`) | colour picker + hex box | `"#rrggbb"` (`"#rrggbbaa"` with `"alpha": true`) | `default` ("#ffffff"), `alpha` |
| `select` | dropdown | the option's `value` | `options`: text or `{ "value", "label" }`, `default` (the first) |
| `heading` | a title between groups | none | none |

Every entry except a heading needs an `id` (letters, digits, `-`, `_`, `.`; unique).
`label` defaults to the id, `help` is the small text under it. Up to 64 entries.

Values are always checked against this list: a value that no longer fits (the option
was removed, its type changed, a number is out of range, a select option is gone)
gives the plugin the default instead. A list Cinder can't read is a problem shown on
the Plugins page, and the plugin isn't started. Each option has a **Reset** link once
it's changed. Options travel in [share codes](#17-sharing-your-plugin) with the rest of
the user's setup.

---

## 4. Lifecycle

### Who runs what

All plugins run on **one Cinder thread**. Cinder calls into a plugin, waits for that
call to return, then moves on. So:

- calls into your plugin **never overlap**: `start`, `on_event`, `on_timer` and
  `stop` never run at the same time, so you never need locks;
- a slow call holds up every other plugin. Return quickly and use timers for anything
  that happens later.

### Discovery and syncing

Every 3 seconds, and right away when settings change, Cinder:

1. scans `%LocalAppData%\Cinder\plugins\`;
2. starts plugins that are switched on and not running yet;
3. stops plugins that were switched off or deleted;
4. restarts plugins whose files changed.

A plugin is **restarted** (stopped, then started again) when any of these change:

- the size or modified time of its `.wasm` file;
- the size or modified time of its `plugin.json`;
- the set of permissions granted to it.

### States

| State | Meaning |
|---|---|
| Off | Switched off in settings. |
| Starting | Being loaded; `start` is running. |
| Running | `start` returned `Ok`. Events and timers are delivered. |
| Failed | Something went wrong. The reason is shown on the plugin's page. |

### Starting

1. Cinder reads the `.wasm` file, compiles it, and instantiates it with the host
   functions linked in.
2. Cinder calls `start()`.
3. `Ok(())` means **Running**. `Err(message)` means **Failed**, and the plugin's page
   shows "It stopped: it didn't start: *message*".

Compiling, instantiating and `start` together have **5 seconds**.

### Running

While running, the plugin gets:

- `on_event(name, data)` for each event listed in `plugin.json`;
- `on_timer(id)` for each timer that comes due.

Each of these calls has **250 ms**.

### Stopping

`stop()` is called when the plugin is switched off, restarted (its files changed or
its permissions changed), or restarted with the **Restart plugin** button. It has
**1 second**.

After `stop()` returns, Cinder also:

- turns off every Discord change the plugin switched on, even if `stop` didn't;
- clears all of the plugin's timers;
- drops the plugin's memory. The next start begins from scratch.

> **`stop()` is not guaranteed to run when Discord closes.** When Discord quits, the
> process ends and plugins may not get a final call. Save anything important when it
> changes (with `storage-set`), not in `stop`.

### Failing

A plugin is stopped and marked **Failed** when:

- `start` returns an error;
- any call traps: a Rust `panic!`, an out-of-bounds access, `unreachable`, running
  out of memory, and so on;
- any call takes longer than its time budget.

When a plugin fails, Cinder undoes its Discord changes and shows the reason on its
page. A failed plugin **is not retried** until:

- it's switched off and on again;
- its files change (you copy a new build in);
- someone presses **Restart plugin** on its page.

---

## 5. Exports: what your plugin provides

Every plugin exports these four functions (`world plugin` in the WIT). In Rust, they
are the methods of the `Guest` trait.

### `start() -> result<_, string>`

Called once when the plugin is switched on, and when Discord starts with the plugin
already on. Set things up here: switch on Discord changes, read storage, start
timers.

- Return `Ok(())` to run.
- Return `Err("reason")` to refuse to start. The reason is shown to the user, so
  write it for them, for example `"can't hide typing in this version of Discord"`.
  The functions in the `discord` interface already return messages like that, so
  passing their errors on with `?` works well.

Budget: 5 s, shared with compiling and loading.

### `on-event(name: string, data: string)`

Called for each event the plugin listed in `plugin.json` under `"events"`. `name` is
the event name and `data` is JSON. See [section 8](#8-events).

Budget: 250 ms.

### `on-timer(id: u32)`

Called when a timer set with `set-timer` comes due. `id` is the number you chose.

Budget: 250 ms.

### `stop()`

Called when the plugin is switched off or restarted (see [Stopping](#stopping)). You
don't have to undo Discord changes here; Cinder does that anyway. It's still good
practice, and a good place to log.

Budget: 1 s.

---

## 6. The `host` interface

`cinder:plugin/host@0.1.0`. Every plugin gets these; no permission needed.

In Rust: `use cinder::plugin::host;`. WIT names use dashes and Rust names use
underscores: `storage-get` is `host::storage_get`.

### `log(level: level, message: string)`

Writes a line to Cinder's log, tagged with the plugin's id.

```rust
host::log(Level::Info, "started");
host::log(Level::Warn, &format!("couldn't do X: {e}"));
```

`level` is one of `Level::Debug`, `Level::Info`, `Level::Warn`, `Level::Error`.

- Up to **120 lines per minute**. Lines past that are dropped and counted, and a
  warning says how many were dropped.
- Lines longer than **2000 bytes** are cut and end in `…`.
- Control characters (newlines included) are removed; tabs are kept.
- **Never log personal data**: message text, tokens, passwords, email addresses. The
  log is plain text that users share when asking for help.

### Storage

Each plugin has its own small key/value store of strings. It survives restarts,
updates and Discord restarts. It's saved in
`%LocalAppData%\Cinder\plugin-data\<plugin id>.json`.

| Limit | Value |
|---|---|
| Key length | up to 256 bytes |
| Value length | up to 64 KiB |
| Total (all keys + values) | up to 1 MiB |

Storage is **plain text on disk**. Don't keep secrets in it.

Need structured data? Store JSON in a value (with `serde_json`, for example) or use
several keys.

#### `storage-get(key: string) -> option<string>`

The value for `key`, or `None` if there isn't one.

```rust
let count: u32 = host::storage_get("count")
    .and_then(|v| v.parse().ok())
    .unwrap_or(0);
```

#### `storage-set(key: string, value: string) -> result<_, string>`

Sets `key` to `value` and saves to disk right away. Fails when a limit would be
broken, or when the file can't be written; the error says which.

```rust
host::storage_set("count", &(count + 1).to_string())?;
```

#### `storage-delete(key: string)`

Removes `key`. A missing key is fine. If saving fails, a warning is logged.

#### `storage-keys() -> list<string>`

All keys, sorted.

### Timers

#### `set-timer(id: u32, delay-ms: u32, repeat: bool) -> result<_, string>`

Calls `on_timer(id)` after `delay-ms` milliseconds. With `repeat`, it keeps calling
every `delay-ms` until cleared.

- `id` is any number you pick. Setting a timer with an id that's already set
  **replaces** it.
- Delays under **50 ms** are raised to 50 ms.
- Up to **32 timers** at once. Setting a 33rd new id fails. Replacing an existing one
  always works.
- If a repeating timer falls behind (for example while another plugin was busy),
  missed ticks are **skipped**, not delivered in a burst.
- Timers are cleared when the plugin stops. They don't survive a restart: set them
  again in `start`.
- The longest delay is `u32::MAX` ms, about 49 days.

```rust
const TIMER_SAVE: u32 = 1;
host::set_timer(TIMER_SAVE, 30_000, true)?; // every 30 s
```

#### `clear-timer(id: u32)`

Cancels timer `id`. Unknown ids are ignored.

### `now-ms() -> u64`

The current time in milliseconds since 1970-01-01 UTC. There is no time zone
information.

### `has-permission(permission: string) -> bool`

`true` if the permission is listed in `plugin.json` **and** the user granted it on the
plugin's page. See [section 9](#9-permissions).

### `setting-get(id: string) -> option<string>`

One of the plugin's [options](#plugin-options-settings), as JSON text: `true`, `10`,
`"hi"`, `"#ff8a3d"`. It's the default until the user changes it. `None` for an id that
isn't in `plugin.json`. Values are ready from the moment `start` is called.

```rust
let delay: u64 = host::setting_get("delay")
    .and_then(|v| v.parse().ok())
    .unwrap_or(10);
let greeting: String = host::setting_get("greeting")
    .and_then(|v| serde_json::from_str(&v).ok())
    .unwrap_or_default();
```

Added after Cinder 0.0.3: a plugin that calls it won't load in older versions.

### `notify(title: string, text: string) -> result<_, string>`

Shows a Windows notification. Your plugin's name is always under it, so people know
where it came from. Clicking it just closes it.

```rust
host::notify("Time for a break", "You've been in this call for an hour.")?;
```

- The title can't be empty. Titles over 80 characters and texts over 300 are cut, and
  line breaks become spaces.
- Up to 5 a minute per plugin; after that it returns an error until the minute is over.
- `Ok` means it was handed to Windows. The user can still have notifications off or
  "Do not disturb" on.
- The text is never written to Cinder's log.

Added in Cinder 0.0.8: a plugin that calls it won't load in older versions.

### `notify-link(title: string, text: string, link: string) -> result<_, string>`

The same as `notify`, and clicking the notification opens a place in Discord. `link` has
to be `discord://-/channels/<server id or @me>/<channel id>`, with `/<message id>` after
it to open that message. Anything else is an error. It counts toward `notify`'s 5 a
minute.

```rust
let link = format!("discord://-/channels/{server}/{channel}/{message}");
host::notify_link("Ann (#general)", "is anyone around?", &link)?;
```

Added in Cinder 0.0.13: a plugin that calls it won't load in older versions.

### `show-notice(title: string, text: string, kind: notice-kind) -> result<_, string>`

Pops up an in-app notification: a small card in the top right corner of Discord's
window, the same kind Cinder uses to say a theme was applied or a plugin installed.
Your plugin's name is under it. While Cinder's own settings window is in front, the card
shows there instead. `notify` is a Windows notification; use this one for things that
only matter while the user is looking at Discord.

```rust
use cinder::plugin::host::{self, NoticeKind};

host::show_notice("Stretch break", "You've been in this call for an hour.", NoticeKind::Info)?;
```

- `kind` sets the colour and icon: `info` (blurple), `success` (green), `warning`
  (yellow) or `error` (red). It also sets how long it stays: 5 s for `info` and
  `success`, 8 s for `warning`, 10 s for `error`. Clicking it closes it early.
- Three show at once. The rest wait their turn and move up as others go; if more than a
  dozen are waiting, the oldest waiting ones are dropped.
- The same title and text from your plugin again while it's still up doesn't add a second
  card. It keeps the first one up longer.
- The title can't be empty. Titles over 80 characters and texts over 200 are cut, and line
  breaks become spaces. Long text wraps to up to 4 lines.
- Up to 6 a minute per plugin, counted apart from `notify`.
- If Discord is minimised, it waits until Discord is back.
- The text is never written to Cinder's log.

Added in Cinder 0.0.13: a plugin that calls it won't load in older versions.

### `speak(text: string, speed: s8, volume: u8) -> result<_, string>`

Says `text` out loud with the Windows voice (the one set under Windows Settings > Time &
language > Speech), after anything it's saying already.

```rust
host::speak("Ann joined", 1, 80)?;
```

- `speed` goes from -10 (slow) to 10 (fast); 0 is Windows' normal speed. `volume` goes
  from 0 to 100. Values outside are brought inside.
- Text over 200 characters is cut, and line breaks become spaces. It's read as plain
  text, never as speech markup.
- Up to 30 a minute per plugin. If 16 things are already waiting to be said, it returns
  an error.
- The text is never written to Cinder's log.

Added in Cinder 0.0.13: a plugin that calls it won't load in older versions.

### `copy-text(text: string) -> result<_, string>`

Puts text on the clipboard, up to 64 KiB. Needs the permission `clipboard`. It replaces
what the user had there, so do it when they asked for it, for example on a click. There's
no way to read the clipboard.

Added in Cinder 0.0.8.

### `fullscreen-app() -> bool`

`true` while another program's window fills its screen in front: a game, a video, a
presentation. Discord's own fullscreen (a stream, say) doesn't count. Cheap enough to
ask every few seconds.

Added in Cinder 0.0.14: a plugin that calls it won't load in older versions.

### `utc-offset() -> s32`

How many minutes the user's clock is ahead of UTC, daylight saving included. Plugins
have no time zone of their own, so this is how to get local times:

```rust
let local_minutes = (host::now_ms() / 60_000) as i64 + host::utc_offset() as i64;
let (hour, minute) = (local_minutes.rem_euclid(1440) / 60, local_minutes.rem_euclid(60));
```

Added in Cinder 0.0.14.

### `apps-running(names: list<string>) -> result<list<string>, string>`

Which of the apps named are running right now, returned as they were given. Names are
exe names like `obs64.exe`; the `.exe` can be left out, and case doesn't matter. Up to
20 names a call, no folders. Needs the permission `apps`.

There's no way to list the other apps: a plugin only learns about the ones it names.

Added in Cinder 0.0.14.

### `idle-seconds() -> u32`

Seconds since the last key press or mouse move anywhere on the PC, not just in Discord.
Games with a controller don't count as input.

Added in Cinder 0.0.14.

### `screen-locked() -> bool`

`true` while the Windows lock screen is up (Windows+L, or the PC locked itself). The
[Away When Locked](../plugins/away-when-locked/src/lib.rs) and
[Welcome Back](../plugins/welcome-back/src/lib.rs) plugins use both.

Added in Cinder 0.0.14.

---

## 7. The `discord` interface

`cinder:plugin/discord@0.1.0`. These functions switch on the changes Cinder can make to
Discord. In Rust: `use cinder::plugin::discord;`.

### How they behave

- **Shared switches.** A change stays on while at least one plugin wants it on. If two
  plugins both call `hide_typing(true)` and one later calls `hide_typing(false)`,
  typing stays hidden until the other one also lets go. `false` only ever withdraws
  **your** plugin's request.
- **Undone automatically.** When a plugin stops for any reason (switched off, failed,
  restarted), every change it switched on is withdrawn for it.
- **Can fail.** Cinder finds the code it changes in each Discord build at runtime.
  If a Discord update moved something Cinder can't find, the call returns an error
  such as `"can't hide typing in this version of Discord: ..."`. Pass it on from
  `start` with `?` so the user sees it, or log it and carry on if your plugin can do
  without that change.
- **Idempotent.** Calling `hide_typing(true)` twice is the same as once.
- **Settings pages come along.** Some changes have their own controls on the
  Plugins page (the message log, the friend list, the sounds picker). Those controls
  show on **your** plugin's page while your plugin has that change on.

### `hide-typing(hidden: bool) -> result<_, string>`

`true`: Discord stops sending the "is typing…" indicator to other people. You still
see other people typing. `false`: back to normal.

### `show-hidden-channels(show: bool) -> result<_, string>`

`true`: the channel list also shows channels the account can't view, so you can see
they exist. Their messages stay out of reach; Discord's servers refuse to send them.

### `log-messages(on: bool) -> result<_, string>`

`true`: Cinder keeps a log of deleted and edited messages, shown on the plugin's page.

- Messages are remembered only while this is on.
- By default, deleted messages stay visible in the chat, in red, until Discord reloads
  the channel. The user can turn that off on the page.
- Saving the log to disk is a setting on the page (off by default; when on, it's
  `%LocalAppData%\Cinder\message-log.json`).

The plugin itself never receives message contents. The log lives in Cinder and is
shown only to the user.

### `anonymise-uploads(on: bool) -> result<_, string>`

`true`: files the user sends get random names: letters and digits, the same length,
extension kept. `Screenshot of my desktop.png` becomes something like
`k3P9xQ2mT7aB1zR8wE4yU6iO.png`.

While on, an eye button next to the message box's gift/GIF/sticker/emoji buttons lets
the user pause it.

### `read-all-button(show: bool) -> result<_, string>`

`true`: a bell button in Discord's top bar, next to the back and forward arrows. One
click marks every server as read, like each server's own "Mark As Read".

### `watch-friends(on: bool) -> result<_, string>`

`true`: a Windows notification, with their avatar, when someone removes the user from
their friend list. That includes removals while Discord was closed, which are found at
the next start. Clicking the notification opens their profile.

The friend list is saved per account in `%LocalAppData%\Cinder\relations\` (ids,
names and avatar hashes only). The user's own unfriends and blocks aren't reported.

### `custom-sounds(on: bool) -> result<_, string>`

`true`: Discord plays the sounds the user picked on the Custom Sounds page (built-in
ones, or imported mp3/wav files) instead of its own. `false`: Discord's own sounds
come back.

Most changes are heard right away. Some may only apply after a Discord restart.

### `spotify-player(show: bool, compact: bool) -> result<_, string>`

`true`: a Spotify player above the user panel, with the cover, song, artist and album,
a seek bar, and shuffle, previous, play/pause, next and repeat. With `compact`, only
the song shows until the pointer is over the player. Call it again to change `compact`.

It controls the Spotify desktop app on the same PC through Windows' media controls, so
there's no login. It's hidden while Spotify is closed. The plugin itself never learns
what's playing.

### `call-timer(show: bool) -> result<_, string>`

`true`: how long the user has been in the current voice channel or call, in Discord's
top bar. Hidden outside a call. If it's switched on during a call, it starts with the
next one.

This is older than the `top-bar` interface and the voice events. The Call Timer plugin
now does the same with those, without this function, and is a good example to start
from: [`plugins/call-timer`](../plugins/call-timer/src/lib.rs).

### `set-status(status: string) -> result<_, string>`

Switches the user's own status the way picking it in Discord's status menu does:
`"online"`, `"idle"`, `"dnd"` or `"invisible"`, until it's changed again. Needs the
permission `status`. [`data.my-status`](#the-data-interface) says what it is now.

This one isn't a shared switch: it's done once, like a click, and isn't undone when the
plugin stops. Put the status back yourself if that's what your plugin promises, and
leave it alone if the user changed it by hand in between.

- Up to 6 a minute per plugin.
- Discord takes a moment to confirm, so `my-status` can show the old status for a few
  seconds after.
- Fails with `can't change status in this version of Discord: …` if Cinder can't find
  Discord's status menu in this build.

The [Auto Status plugin](../plugins/auto-status/src/lib.rs) uses it.

Added in Cinder 0.0.14: a plugin that calls it won't load in older versions.

### `clean-links(on: bool, options: link-cleaning) -> result<_, string>`

`true`: tracking comes off links pasted into Discord, like YouTube and Spotify's `?si=`,
`utm_` tags, `fbclid` and `gclid`, plus each big site's own (X's `s` and `t`, TikTok's
share bits, and so on). Discord gets a cleaned copy of what's pasted. What's on the
clipboard stays as it was, and other programs see it unchanged. Your plugin never sees
the clipboard or the links. It's a shared switch like the others above.

```rust
use cinder::plugin::discord::{self, LinkCleaning};

discord::clean_links(true, &LinkCleaning {
    also: vec!["ref".into(), "ref_*".into()],
    shorten_amazon: true,
    notice: false,
})?;
```

- `also`: more parameter names to take off, besides Cinder's own list. A `*` at the end
  matches the start: `ref_*` takes off `ref_a`, `ref_src` and so on. Letters, digits and
  `- _ . [ ]`, up to 64 characters each, up to 50 names.
- `shorten-amazon`: Amazon product links get cut down to `amazon.…/dp/<id>`.
- `notice`: an in-app notice each time a pasted link gets cleaned.
- Call it again with `true` to change the options. With several plugins on, their
  names add up, and either of the other two is on if any plugin wants it.
- Only the number of links cleaned is logged, never the links.

The [Link Cleaner plugin](../plugins/link-cleaner/src/lib.rs) uses it.

Added in Cinder 0.0.14.

### The `top-bar` interface

`cinder:plugin/top-bar@0.1.0`. Puts your own text and buttons in Discord's top bar,
right of its back and forward buttons. In Rust: `use cinder::plugin::top_bar;`. No
permission needed.

Added in Cinder 0.0.8: a plugin that uses it won't load in older versions.

```rust
use cinder::plugin::top_bar::{self, Item};

top_bar::set_item(1, &Item {
    text: "Take a break".into(),
    tooltip: Some("Click when you're back".into()),
    color: Some("#5865f2".into()),
    button: true,
})?;
```

You say what an item says; Cinder draws and places it.

| Field | Meaning |
|---|---|
| `text` | Up to 40 characters on one line. Longer text is cut. Can't be empty. |
| `tooltip` | Shown while the pointer is on the item, up to 100 characters. |
| `color` | `"#rrggbb"`: a pill in that colour with a dot. `None`: plain grey text, like Discord's own. |
| `button` | `true`: it can be clicked, and lights up under the pointer. |

#### `check() -> result<_, string>`

Fails with a message for the user if the top bar can't be found in this Discord build.
`set-item` fails the same way, so this is only for finding out in `start`, before you
have something to show:

```rust
fn start() -> Result<(), String> {
    top_bar::check()?;
    Ok(())
}
```

#### `set-item(id: u32, item: item) -> result<_, string>`

Adds an item, or changes the one that has this `id`. The ids are yours; other plugins'
items don't clash with them. Setting the same item again costs nothing, so a clock can
call it from a timer every second.

- Up to 3 items per plugin.
- Items stand in a row, sorted by plugin and then by `id`. They stop before Discord's
  title in the middle, so in a small window, or with many plugins, the last ones aren't
  shown until there's room.
- They go away on their own when the plugin stops.

#### `remove-item(id: u32)`

Removes it. Nothing happens if there's no such item.

#### Clicks

A click on an item with `button: true` arrives in `on-event` as
[`cinder.top-bar-click`](#cindertop-bar-click), only in the plugin that owns it.

### The `buttons` interface

`cinder:plugin/buttons@0.1.0`. Small icon buttons next to Discord's own. In Rust:
`use cinder::plugin::buttons;`. No permission needed.

Added in Cinder 0.0.9: a plugin that uses it won't load in older versions.

```rust
use cinder::plugin::buttons::{self, Button, Place};

buttons::set_button(1, &Button {
    place: Place::MessageBox,
    icon: "\u{e713}".into(),
    tooltip: Some("Open my thing".into()),
    active: false,
})?;
```

| Field | Meaning |
|---|---|
| `place` | `message-box`: left of the gift, GIF, sticker and emoji buttons. `top-bar`: in the row with the [top bar items](#the-top-bar-interface). |
| `icon` | One emoji or symbol, drawn in one colour. Or an icon from Windows' own icon font, Segoe Fluent Icons: look one up in [Microsoft's list](https://learn.microsoft.com/windows/apps/design/style/segoe-fluent-icons-font) and write its code as `"\u{e713}"`. |
| `tooltip` | Shown while the pointer is on it, up to 100 characters. |
| `active` | `true`: drawn in Discord's blue, for something that's switched on. |

#### `set-button(id: u32, button: button) -> result<_, string>`

Adds a button, or changes the one that has this `id`. It fails if Discord's buttons can't
be found in this Discord build.

- Up to 3 per plugin, in both places together. Their ids have nothing to do with the ids
  of top bar items.
- The message box has room for 4 from all plugins together. They're only there while a
  message box is, and never cover its left half.
- They go away on their own when the plugin stops.

#### `remove-button(id: u32)`

Removes it. Nothing happens if there's no such button.

A click arrives in `on-event` as [`cinder.button-click`](#cinderbutton-click), only in the
plugin that owns the button. A button can't read or change what's typed in the message box.

### The `web` interface

`cinder:plugin/web@0.1.0`. Web requests, and opening pages in the user's browser. In
Rust: `use cinder::plugin::web;`.

Every site has to be listed in `plugin.json` and allowed by the user on the plugin's
page. See [section 9](#9-permissions).

```json
"permissions": ["web:api.example.com"]
```

Added in Cinder 0.0.8: a plugin that uses it won't load in older versions.

#### `send(id: u32, request: request) -> result<_, string>`

Sends a request and returns right away. The answer comes later as the event
[`cinder.web-response`](#cinderweb-response) with the same `id`. The ids are yours.

```rust
use cinder::plugin::web::{self, Request};

web::send(1, &Request {
    method: "POST".into(),
    url: "https://api.example.com/v1/items".into(),
    headers: vec![("Content-Type".into(), "application/json".into())],
    body: Some(r#"{"name":"test"}"#.into()),
})?;
```

`Err` means it was never sent: the address or a header isn't allowed, the permission is
missing, or there were too many. Everything that goes wrong later is in the event.

| Rule | |
|---|---|
| Address | `https://` only, on the normal port. Anything unusual has to be %-encoded. |
| Methods | `GET`, `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`. |
| Headers | 8 KiB together. `Host`, `Cookie`, `User-Agent`, `Content-Length`, `Proxy-*`, `Sec-*` and a few more can't be set. |
| Body | Text, up to 256 KiB. None with `GET` and `HEAD`. |
| Answer | Text, up to 1 MiB. Bytes that aren't UTF-8 are replaced. |
| How many | 4 at once, 60 a minute. |
| Time | 60 seconds. |
| Redirects | Not followed. You get the 3xx status and `location`, and can send another request if that site is allowed too. |
| Cookies | Never kept or sent. |

The user's Windows proxy settings are used. Cinder doesn't log the address, the headers
or the body; don't log them yourself if there's a key in them.

If your plugin needs an API key, ask for it as an [option](#plugin-options-settings).
Options are part of the user's [share code](#17-sharing-your-plugin), so tell them not to
share one while the key is in it. **Never** ask for a Discord token.

#### `open-link(url: string) -> result<_, string>`

Opens a page in the user's browser. It needs the same permission as a request to that
site, because an address can carry data too. Up to 3 a minute.

### The `data` interface

`cinder:plugin/data@0.1.0`. What Discord knows about the open channel, the user's servers,
the people in them, voice channels and friends. In Rust: `use cinder::plugin::data;`.

Only for looking: nothing here changes anything in Discord. Messages aren't part of it.

Added in Cinder 0.0.9: a plugin that uses it won't load in older versions.

| Function | Permission | Returns |
|---|---|---|
| `ready()` | none | `true` once Discord's data is there |
| `current-place()` | `current-channel` | The open channel or DM with its server. `None` on pages without one. |
| `my-voice-channel()` | `voice-members` | The server voice channel the user is in, as a `place`. `None` if they aren't in one; a call in a DM doesn't count. Added in Cinder 0.0.13. |
| `my-status()` | `status` | The user's own status: `"online"`, `"idle"`, `"dnd"`, `"invisible"`, or `"unknown"` until Discord says. Added in Cinder 0.0.14. |
| `servers()` | `servers` | Every server: name, owner, members, online, boosts |
| `channels(server-id)` | `servers` | Name, kind, category and position |
| `roles(server-id)` | `servers` | Name, colour and position, highest first. Often empty, see below. |
| `members(server-id, skip)` | `servers` | Name, nickname, roles and status. Up to 1000 at once, by name; `skip` leaves out that many first. |
| `voice-members(server-id)` | `voice-members` | Everyone in the server's voice channels |
| `friends()` | `friends` | Every friend with their status |

```rust
use cinder::plugin::data;

if let Some(place) = data::current_place()? {
    if place.server_id.as_deref() == Some("1234567890") {
        // only in this server
    }
}

for m in data::voice_members(&server_id)? {
    host::log(Level::Debug, &format!("{} muted: {}", m.person.id, m.muted));
}
```

Each function returns an error if its permission isn't allowed, if the user isn't in that
server, or if this Discord build isn't understood. Ids are Discord's, as text. The fields
are all in [the WIT file](#18-the-full-wit-file).

**When it's there.** Discord sends most of this once, while it starts. Everything except
`current-place` is an error until then, so wait for [`cinder.data-ready`](#cinderdata-ready)
or check `ready()`. If the user switches on the first plugin that needs it while Discord is
already running, Discord has to be restarted once. The plugin's page tells them.

**What's missing.** Cinder only passes on what Discord itself was sent. It never asks for
more.

- `members` has the people Discord has shown or needed so far, which in a big server is a
  small part of them. Compare with `server.members` for the real number.
- `online` is known once the server has been opened.
- **Roles are usually missing.** Discord saves servers between starts and then only gets
  what's new. `complete` is `false` for those, and `roles` is empty or has only the ones
  that changed. After a normal start that can be every server, so don't build a plugin that
  can't do without role names. A member's role ids are there either way.
- In big servers, statuses and voice channels are updated less often while the server isn't
  open.

**Be careful with it.** This is about people who didn't install your plugin. Don't log names
or ids beyond testing, keep only what you need, and don't send it anywhere without saying so
in the description. If a plugin asks for one of these and for a site too, its page warns
that it can send what it sees there.

### The `page` interface

`cinder:plugin/page@0.1.0`. Cards on the plugin's own page in Cinder, under About: a
title, rows of text and maybe a button. Good for a history, a list or a few numbers. In
Rust: `use cinder::plugin::page;`. No permission needed.

Added in Cinder 0.0.14: a plugin that uses it won't load in older versions.

```rust
use cinder::plugin::page::{self, Row, Section};

page::set_section(1, &Section {
    title: "Recent calls".into(),
    empty: "No calls yet.".into(),
    rows: vec![Row { text: "Lounge · My server".into(), detail: "Today 21:04 · 12 min".into() }],
    button: Some("Clear history".into()),
})?;
```

| Field | Meaning |
|---|---|
| `title` | Up to 60 characters. Can't be empty. |
| `empty` | Shown while `rows` is empty, up to 200 characters. `""` shows nothing. |
| `rows` | Top first, up to 200. Each has `text` (up to 200 characters) and `detail`, a smaller grey line under it (up to 80, `""` for none). |
| `button` | A button under the rows, up to 30 characters. `none` for no button. |

#### `set-section(id: u32, section: section) -> result<_, string>`

Adds a card, or replaces the one with this `id`. Up to 4 per plugin, shown by id. Longer
text gets cut. They're kept in memory only: a plugin that wants them back after a restart
stores what's in them and sets them again in `start`.

#### `remove-section(id: u32)`

Removes it. Nothing happens if there's no such card. They all go when the plugin stops.

A click on the button arrives in `on-event` as [`cinder.page-click`](#cinderpage-click).
The [Voice Log](../plugins/voice-log/src/lib.rs) and
[Server Pulse](../plugins/server-pulse/src/lib.rs) plugins use cards.

---

## 8. Events

Events are how Cinder tells plugins that something happened.

### Subscribing

List the event names in `plugin.json`:

```json
"events": ["cinder.theme-changed", "cinder.voice-joined"]
```

`"*"` subscribes to every event, including ones added in later Cinder versions. Only
events you listed are delivered. Only **running** plugins get events; nothing is
queued for a plugin that's starting or stopped.

### Receiving

```rust
fn on_event(name: String, data: String) {
    if name == "cinder.theme-changed" {
        host::log(Level::Info, &format!("theme: {data}"));
    }
}
```

`data` is always a JSON document. Parse it with `serde_json` (add
`serde_json = "1"` to `Cargo.toml`) if you need the fields:

```rust
#[derive(serde::Deserialize)]
struct ThemeChanged {
    theme: Option<String>,
}

let ev: ThemeChanged = serde_json::from_str(&data).unwrap_or(ThemeChanged { theme: None });
```

### Event list

#### `cinder.theme-changed`

Discord's colours changed: the user picked another theme, went back to Discord's
own colours, or is previewing a theme in the theme builder.

```json
{ "theme": "builtin:ember" }
```

| `theme` value | Meaning |
|---|---|
| `null` | Discord's own colours, no Cinder theme. |
| `"builtin:<id>"` | One of Cinder's built-in themes, for example `"builtin:amethyst"`. |
| `"<file name>"` | A theme from `%LocalAppData%\Cinder\themes\`, without `.json`. |
| `"cinder:preview"` | The theme builder is showing a live preview. Another event follows when the preview ends. |

The theme Discord starts with is applied before plugins run, so there's no event for
it at startup.

#### `cinder.settings-changed`

The user changed one of the plugin's [options](#plugin-options-settings). Sent to the
plugin whose option it is, whether or not it's listed under `"events"`, once per
changed option:

```json
{ "id": "delay", "value": 15 }
```

`value` is what `setting-get` returns from now on.

#### `cinder.voice-joined`

The user joined a voice channel or a call.

```json
{ "since": 1797829200000, "muted": false, "deafened": false }
```

`since` is when it started, in milliseconds since 1970-01-01 UTC, so
`host::now_ms() - since` is how long it's been. The event doesn't say which channel,
server or person it is, and there are no events for other people.

- If the user is already in a call when your plugin starts, the event comes right after
  `start`. The exception is the first time a plugin with voice events is switched on
  while a call is already going on: Cinder hasn't seen that call begin, so the first
  event is for the next one.
- Moving to another channel is a `cinder.voice-left` followed by a
  `cinder.voice-joined`.
- If Cinder can't find Discord's voice events in this Discord build, a plugin that lists
  one of the voice events isn't started, and its page says why. With `"*"` it
  starts, and just doesn't get them.

Added in Cinder 0.0.8.

#### `cinder.voice-changed`

The user was muted or deafened, or that ended, while in a call. By themselves or by a
moderator, the event doesn't say which.

```json
{ "muted": true, "deafened": false }
```

Added in Cinder 0.0.8.

#### `cinder.voice-left`

The user left the call that the last `cinder.voice-joined` was about.

```json
{ "seconds": 1834 }
```

After a lost connection, Cinder waits about 30 seconds for Discord to rejoin the same
channel before it sends this. It isn't sent when Discord closes.

Added in Cinder 0.0.8.

#### `cinder.top-bar-click`

The user clicked one of the plugin's [top bar buttons](#the-top-bar-interface). Sent
only to the plugin that owns it, whether or not it's listed under `"events"`.

```json
{ "id": 1 }
```

Added in Cinder 0.0.8.

#### `cinder.button-click`

The user clicked one of the plugin's [icon buttons](#the-buttons-interface). Sent only to
the plugin that owns it, whether or not it's listed under `"events"`.

```json
{ "id": 1 }
```

Added in Cinder 0.0.9.

#### `cinder.page-click`

The user clicked the button on one of the plugin's [page cards](#the-page-interface).
Sent only to that plugin, whether or not it's listed under `"events"`.

```json
{ "id": 1 }
```

Added in Cinder 0.0.14.

#### `cinder.data-ready`

Discord's data is there and the [`data`](#the-data-interface) functions work. `data` is `{}`.
A plugin that starts later gets it right after `start`. It comes again when Discord has had
to load everything anew, for example after losing the connection for longer.

Added in Cinder 0.0.9.

#### `cinder.place-changed`

The user opened another channel, DM or page. Needs the permission `current-channel`. Also
sent right after `start`.

```json
{
  "server": { "id": "1234", "name": "My server" },
  "channel": { "id": "5678", "name": "general", "kind": "text" }
}
```

`server` is `null` in a DM, both are `null` on a page without a channel. `kind` is one of
`text`, `voice`, `announcement`, `stage`, `forum`, `thread`, `dm`, `group-dm` and `other`.
In a DM the channel's `name` is who it's with. A `name` can be `null` if it isn't known yet.

Added in Cinder 0.0.9.

#### `cinder.friend-status`

A friend came online, went offline or changed their status. Needs the permission `friends`.

```json
{
  "user": { "id": "42", "name": "Ann", "username": "ann", "bot": false, "me": false },
  "before": "offline",
  "status": "online"
}
```

Both are one of `online`, `idle`, `dnd` and `offline`. Friends who are already online when
Discord starts don't cause one.

Added in Cinder 0.0.9.

#### `cinder.voice-member-joined` and `cinder.voice-member-left`

Someone joined or left a voice channel in one of the user's servers. Both need the
permission `voice-members`.

```json
{
  "user": { "id": "42", "name": "Ann", "username": "ann", "bot": false, "me": false },
  "server": { "id": "1234", "name": "My server" },
  "channel": { "id": "5679", "name": "Lounge" },
  "friend": true
}
```

- Moving to another channel is a left and then a joined.
- `friend` is only there if the plugin also has the permission `friends`.
- The user themselves counts too (`"me": true`). For how long their own call takes, use
  [`cinder.voice-joined`](#cindervoice-joined).
- `name` is empty for someone Discord hasn't loaded yet.

Added in Cinder 0.0.9.

#### `cinder.message`

A new message in one of the user's servers or DMs, as it arrives. Needs the permission
`messages`. Messages from before the plugin started don't come.

```json
{
  "id": "1300000000000000003",
  "server": { "id": "1234", "name": "My server" },
  "channel": { "id": "5678", "name": "general", "kind": "text" },
  "author": { "id": "42", "name": "Ann", "username": "ann", "bot": false, "me": false },
  "text": "is anyone around?",
  "attachments": 0,
  "mentions-me": false,
  "mentions-everyone": false,
  "reply-to-me": false,
  "silent": false,
  "seen": false,
  "my-status": "dnd"
}
```

- `server` is `null` in a DM or group DM; `kind` is then `dm` or `group-dm`.
- `author.name` is their nickname in that server if they have one. The user's own
  messages come too (`"me": true`).
- `mentions-me` is true for an @mention of the user or of one of their roles.
  `@everyone` and `@here` are `mentions-everyone`.
- `silent` is a message sent with `@silent`.
- `seen` is true when that channel is open and Discord is the window in front, so the
  user already sees it.
- `my-status` is the user's own status: `online`, `idle`, `dnd`, `offline`, or
  `unknown` before Discord said.
- `text` is cut after 4000 bytes. Never write it to the log: plugin log lines go into
  Cinder's log file.

Added in Cinder 0.0.13.

> List the events above by name. `"*"` delivers them too, but doesn't make Cinder start
> reading Discord's data.

#### `cinder.web-response`

The answer to a [`web.send`](#the-web-interface). Sent only to the plugin that asked,
whether or not it's listed under `"events"`. If the plugin was restarted in between, it
doesn't come.

```json
{ "id": 1, "status": 200, "type": "application/json", "location": null, "body": "{\"ok\":true}" }
```

`body` is the text as it came, so JSON has to be parsed once more. A 404 or 500 is an
answer too: check `status`. `type` and `location` are `null` if the site didn't send
them. If there was no answer at all, there's only an `error`:

```json
{ "id": 1, "error": "the site couldn't be found (no internet?)" }
```

Added in Cinder 0.0.8.

More events will be added in later versions. Existing ones keep their names and
fields, though new fields may be added.

---

## 9. Permissions

Permissions are for things that need the user's say-so. They work like this:

1. The plugin lists what it wants in `plugin.json`:

   ```json
   "permissions": ["example:thing"]
   ```

2. The plugin's page shows a **Permissions** card with a switch for each one. All of
   them start **off**.
3. The user switches on the ones they're fine with.
4. The plugin checks with `has-permission("example:thing")` before using that feature.

A permission counts only when it's **both** listed in `plugin.json` and granted by
the user. Granting or revoking one restarts the plugin, so `start` always sees the
current state.

### The permissions there are

| Permission | Switch on the page | Unlocks |
|---|---|---|
| `web:<site>`, for example `web:api.example.com` | "Connect to api.example.com" | [`web.send`](#the-web-interface) and `web.open-link` for that site |
| `clipboard` | "Copy text" | [`copy-text`](#copy-texttext-string---result_-string) |
| `current-channel` | "See what's open" | [`data.current-place`](#the-data-interface) and `cinder.place-changed` |
| `servers` | "See your servers" | `data.servers`, `channels`, `roles` and `members` |
| `voice-members` | "See who's in voice channels" | `data.voice-members`, `cinder.voice-member-joined` and `-left` |
| `friends` | "See your friends" | `data.friends`, `cinder.friend-status` |
| `messages` | "Read new messages" | `cinder.message` |
| `status` | "Change your status" | [`discord.set-status`](#set-statusstatus-string---result_-string) and `data.my-status` |
| `apps` | "Check for apps" | [`apps-running`](#apps-runningnames-liststring---resultliststring-string) |

Everything else in this document works without one.

- Each site is a permission of its own, for that exact name: `web:example.com` doesn't
  cover `www.example.com` or `api.example.com`. There are no wildcards. If an update of
  your plugin needs another site, the user is asked for that one.
- These can't be listed: IP addresses, names on the local network (`localhost`,
  `*.local`, `*.lan`, …) and Discord's own addresses (`discord.com`, `discordapp.com`,
  `discord.gg`, …). A `plugin.json` with one of them is shown with the problem and
  isn't started.
- A permission Cinder doesn't know does nothing harmful: the user can grant it, and
  `has-permission` reports it, but it unlocks nothing.
- Ask for as little as you can, and say in the description what you do with it.

If your plugin can't do anything without its permission, say so in `start`. Granting it
starts the plugin again:

```rust
if !host::has_permission("web:api.example.com") {
    return Err("switch on \"Connect to api.example.com\" under Permissions".into());
}
```

---

## 10. Sandbox and limits

| What | Limit |
|---|---|
| Memory | 128 MiB per plugin |
| Load + `start` | 5 s |
| `on-event`, `on-timer` | 250 ms per call |
| `stop` | 1 s |
| Timers | 32 per plugin, minimum delay 50 ms |
| Notifications | 5 a minute, title 80 characters, text 300 characters |
| In-app notifications | 6 a minute, title 80 characters, text 200 characters |
| Speech | 30 a minute, 200 characters, 16 waiting |
| Status changes | 6 a minute |
| Apps asked about | 20 per call |
| Top bar items | 3 per plugin, text 40 characters, tooltip 100 characters |
| Icon buttons | 3 per plugin, 4 in the message box in all, one symbol, tooltip 100 characters |
| Page cards | 4 per plugin, 200 rows each, title 60 characters, row 200 + 80 characters, button 30 characters |
| Server members | 1000 per call |
| Web requests | 4 at once, 60 a minute, 60 s each, 256 KiB sent, 1 MiB received |
| Links | 3 a minute |
| Copied text | 64 KiB |
| Storage | key 256 B, value 64 KiB, total 1 MiB |
| Log | 120 lines/minute, 2000 bytes/line |
| stdout/stderr | 64 KiB buffered per call, written to the log line by line |
| Instances / tables / memories | 64 / 64 / 16 |

Time budgets are checked about every 10 ms, so an endless loop is stopped within a
few milliseconds of running out of time.

### WASI

Plugins target **WASI preview 2** (`wasm32-wasip2`), because language runtimes and
standard libraries expect it. In Cinder it's an empty room:

- **Files:** none. No folders are shared with the plugin; any attempt to open a file fails.
- **Network:** off. TCP, UDP and DNS lookups are refused.
- **Environment variables and arguments:** empty.
- **Clocks:** work. `std::time::SystemTime::now()` is the same as `host::now_ms()`.
- **Random numbers:** work (`getrandom`, `rand` and so on).
- **stdout / stderr:** go to Cinder's log. Each complete line of stdout becomes an
  `Info` line and each line of stderr a `Warn` line. So `println!` and `eprintln!`
  work for quick debugging. Panics print their message to stderr, so a panic's message
  ends up in the log just before the plugin is marked Failed.

---

## 11. Logging and debugging

### Where to look

- **The plugin's page** in Cinder's settings shows its state, and why it failed if it
  did. It also has **Restart plugin** and **Open plugin folder** buttons.
- **The log:** `%LocalAppData%\Cinder\logs\cinder-core.log`. Plugin lines look like:

  ```
  2026-12-19 18:02:11.512 [INFO ] cinder_core::plugins::runtime: plugin[ghost-hour]: ghost hour started
  ```

  Cinder's own lines about plugins (`cinder_core::plugins:`) say when a plugin starts,
  stops, restarts or fails, and why:

  ```
  [INFO ] cinder_core::plugins: plugins: started Ghost Hour (ghost-hour) in 14 ms
  [WARN ] cinder_core::plugins: plugins: ghost-hour failed in timer 1: it took longer than 250 ms; stopped
  ```

Tip: in PowerShell, `Get-Content "$env:LOCALAPPDATA\Cinder\logs\cinder-core.log" -Wait -Tail 20`
follows the log live.

### A fast edit-build-try loop

Build and copy in one go (PowerShell, from your crate's folder):

```powershell
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\my_plugin.wasm "$env:LOCALAPPDATA\Cinder\plugins\my-plugin\plugin.wasm"
```

Cinder notices the new file within about 3 seconds and restarts the plugin.

### Common mistakes

- **Built for the wrong target.** `wasm32-unknown-unknown` and `wasm32-wasip1` build
  plain modules, not components. Use `wasm32-wasip2`.
- **Forgot `crate-type = ["cdylib"]`.** There's no `.wasm` in `target/`, or it has no
  exports.
- **Copied with the crate's file name.** Cinder looks for `plugin.wasm` unless
  `plugin.json` says otherwise with `"main"`.
- **Doing slow work in a call.** Anything over 250 ms in `on_event`/`on_timer` stops the
  plugin. Split work across timer ticks.
- **Saving only in `stop`.** It may never run when Discord closes. Save as you go.

---

## 12. Worked example: Ghost Hour

The complete, buildable source is in
[`docs/examples/ghost-hour/`](examples/ghost-hour/). Cinder's test suite loads it to
check it keeps working.

**What it does:** when switched on, nobody sees you typing and the files you send get
random names, for one hour. After the hour both go back to normal. If Discord restarts
during the hour, it picks up where it left off.

It uses most of the API:

- `start` and `stop`;
- two `discord` switches, one required and one optional;
- storage, to remember when the hour ends across Discord restarts;
- a one-shot timer and a repeating timer;
- `now-ms` and logging;
- an event subscription.

### `plugin.json`

```json
{
  "name": "Ghost Hour",
  "version": "1.0.0",
  "author": "Cinder",
  "description": "For one hour after you switch it on, nobody sees you typing and the files you send get random names. Then everything goes back to normal.",
  "api": "0.1",
  "events": ["cinder.theme-changed"]
}
```

### `src/lib.rs`

```rust
wit_bindgen::generate!({
    world: "plugin",
    path: "wit",
});

use cinder::plugin::discord;
use cinder::plugin::host::{self, Level};

const HOUR_MS: u64 = 60 * 60 * 1000;
const KEY_UNTIL: &str = "until";
/// one shot, when the hour is over
const TIMER_END: u32 = 1;
/// repeating, logs how long is left
const TIMER_STATUS: u32 = 2;
const STATUS_EVERY_MS: u32 = 15 * 60 * 1000;

struct GhostHour;

fn minutes_left(until: u64) -> u64 {
    until.saturating_sub(host::now_ms()).div_ceil(60_000)
}

fn saved_until() -> Option<u64> {
    host::storage_get(KEY_UNTIL)?.parse().ok()
}

fn ghost(on: bool) -> Result<(), String> {
    // typing is the point of the plugin, without it there's no reason to run
    discord::hide_typing(on)?;
    // uploads are a bonus, a build where that can't be found still gets the rest
    if let Err(e) = discord::anonymise_uploads(on) {
        host::log(Level::Warn, &format!("uploads stay as they are: {e}"));
    }
    Ok(())
}

impl Guest for GhostHour {
    fn start() -> Result<(), String> {
        let now = host::now_ms();
        let until = match saved_until() {
            Some(t) if t > now => {
                host::log(Level::Info, &format!("back with {} min left", minutes_left(t)));
                t
            }
            _ => {
                let t = now + HOUR_MS;
                host::storage_set(KEY_UNTIL, &t.to_string())?;
                host::log(Level::Info, "ghost hour started");
                t
            }
        };
        ghost(true)?;
        let left = u32::try_from(until - now).unwrap_or(u32::MAX);
        host::set_timer(TIMER_END, left, false)?;
        host::set_timer(TIMER_STATUS, STATUS_EVERY_MS, true)?;
        Ok(())
    }

    fn on_timer(id: u32) {
        match id {
            TIMER_END => {
                host::clear_timer(TIMER_STATUS);
                match ghost(false) {
                    Ok(()) => host::log(
                        Level::Info,
                        "hour is over, typing and uploads are back to normal",
                    ),
                    Err(e) => host::log(Level::Error, &format!("couldn't switch back: {e}")),
                }
            }
            TIMER_STATUS => {
                if let Some(t) = saved_until() {
                    host::log(Level::Info, &format!("{} min left", minutes_left(t)));
                }
            }
            _ => {}
        }
    }

    fn on_event(name: String, data: String) {
        // data is json, {"theme":"builtin:ember"} or {"theme":null}
        if name == "cinder.theme-changed" {
            host::log(Level::Debug, &format!("theme changed: {data}"));
        }
    }

    fn stop() {
        // switched off: the next switch on starts a fresh hour
        host::storage_delete(KEY_UNTIL);
        let _ = ghost(false);
        host::log(Level::Info, "ghost hour stopped");
    }
}

export!(GhostHour);
```

(In the repository the `path` points at Cinder's own copy of the WIT file. In your
own project it's `"wit"`, as in the quick start.)

### Walkthrough

**`start`**

1. Reads `until` from storage, the time the hour ends.
   - If it's still in the future, Discord was restarted during the hour, so the plugin
     carries on with the time that's left.
   - Otherwise (first run, or the last hour is over) it starts a new hour and saves
     the end time **right away**. `stop` might not run when Discord closes, so the
     end time has to be saved now, not later.
2. Switches on the changes with `ghost(true)`. `hide_typing` failing is an error,
   passed on with `?`: the plugin refuses to start and the user sees why. Failing
   `anonymise_uploads` only logs a warning, because the plugin is still useful without it.
3. Sets two timers: `TIMER_END` once, when the hour is over, and `TIMER_STATUS` every
   15 minutes.

**`on_timer`**

- `TIMER_END`: switches both changes off and cancels the status timer. The plugin
  keeps running but does nothing more until it's switched off and on again.
- `TIMER_STATUS`: logs the minutes left.

Both calls are tiny, far inside the 250 ms budget.

**`on_event`**

Logs theme changes at debug level, just to show events. A real plugin might switch
something on or off when the user picks a particular theme.

**`stop`**

Deletes `until`, so switching the plugin on again starts a fresh hour. It also switches
the changes off; Cinder would do that anyway, but it's clearer. Since `stop` also runs
when the plugin is restarted (for example when you copy in a new build), a restart
starts a new hour too.

### Try it

```
cd docs/examples/ghost-hour
cargo build --release --target wasm32-wasip2
```

Then copy `plugin.json`, and `target/wasm32-wasip2/release/ghost_hour.wasm` as
`plugin.wasm`, into `%LocalAppData%\Cinder\plugins\ghost-hour\`, and switch it on.

### A second example: Discord Status

[`docs/examples/discord-status`](examples/discord-status) shows in the top bar whether
Discord has an outage. It's short, and uses the newer parts together: a permission, a web
request on a timer, a top bar button that opens a page, a notification, an option and
storage.

### More examples: Server Info and Friend Alerts

[`docs/examples/server-info`](examples/server-info) puts a button in the message box that
shows how many members, channels and roles the open server has. It uses `buttons`, `data`
and `cinder.place-changed`.

[`plugins/friend-alerts`](../plugins/friend-alerts) is a real plugin made from two events
and three options: it says when a friend comes online or joins a voice channel.

---

## 13. Other languages

Cinder doesn't care what language a plugin is written in, as long as the result is a
WebAssembly component for the `plugin` world in `plugin.wit`. The WIT file is the
contract. Point your language's bindings generator at it.

The rules for every language:

- The component **imports** `cinder:plugin/host@0.1.0` and
  `cinder:plugin/discord@0.1.0` (only the functions it uses), plus whatever WASI
  preview 2 interfaces its runtime needs.
- It **exports** `start`, `on-event`, `on-timer` and `stop`.
- WIT `result<_, string>` means: return success, or return an error string.

### JavaScript / TypeScript

Use [`jco`](https://github.com/bytecodealliance/jco) (`jco componentize`). The
imports come in as ES modules named after the WIT interfaces, and the exports are
functions with camel-cased names. A sketch:

```js
import { log } from "cinder:plugin/host@0.1.0";
import { hideTyping } from "cinder:plugin/discord@0.1.0";

export function start() {
  hideTyping(true); // throws if it fails, which jco turns into the error result
  log("info", "hello from js");
}
export function onEvent(name, data) {}
export function onTimer(id) {}
export function stop() {}
```

```
jco componentize plugin.js --wit plugin.wit --world-name plugin --out plugin.wasm
```

JavaScript plugins embed a JS engine, so they're several MB and take longer to start.
The 5-second start budget covers that comfortably. We haven't tested this path as
thoroughly as Rust; check jco's documentation for how it maps `result`, `enum` and
`option` in the version you use.

### Others

Go (TinyGo with `wasip2`), C/C++ (`wit-bindgen c` with wasi-sdk), C# and Python all
have component toolchains. Any of them that can build a `wasip2` component for
`plugin.wit` will run.

---

## 14. Versioning and compatibility

- `"api": "0.1"` in `plugin.json` means WIT package `cinder:plugin@0.1.0`. A plugin
  that says another version isn't started, and its page says why.
- Within 0.1, Cinder only **adds** things: new functions, new interfaces such as `top-bar`,
  new events. Nothing that exists is removed or changed. Plugins built against an
  older copy of the 0.1 WIT keep working.
- A plugin built against a **newer** 0.1 WIT that uses a function this Cinder doesn't
  have yet fails to start with an error like `` instance export `custom-sounds` has the
  wrong type: function implementation is missing ``. Updating Cinder fixes it. To
  support older Cinder versions, build against the oldest WIT that has what you need.
- A breaking change would come as a new API version (0.2), and Cinder would say so on
  the Plugins page.

---

## 15. Error messages

What the Plugins page or the log says, and what to do.

| Message | Cause | Fix |
|---|---|---|
| `missing plugin.json` | The folder has no `plugin.json`. | Add one. |
| `plugin.json is not valid: …` | JSON syntax error, or a field has the wrong type. | Fix the JSON; the message says where. |
| `plugin.json doesn't say which plugin API it uses ("api": "0.1")` | No `api` field. | Add `"api": "0.1"`. |
| `made for plugin API X; this Cinder runs 0.1` | Wrong `api` value. | Build for 0.1, or update Cinder. |
| `missing plugin.wasm` | No `.wasm` file under that name. | Copy your build in as `plugin.wasm`, or set `"main"`. |
| `"main" must be a file in the plugin's folder, not …` | `main` points outside the folder. | Use a plain file name. |
| `the folder name may only use letters, digits, '-', '_' and '.'` | Invalid plugin id. | Rename the folder. |
| `not a WebAssembly component Cinder can run: …` | Built as a plain module, or a corrupt file. | Build for `wasm32-wasip2`. |
| `… matching implementation was not found in the linker …` | Uses a host function this Cinder doesn't have. | Update Cinder, or build against an older WIT. |
| `it didn't start: <your message>` | `start` returned `Err`. | Read your own message. |
| `it took longer than 5000 ms` | Loading + `start` too slow. | Do less in `start`; move work to a timer. |
| `failed in event <name>: it took longer than 250 ms` | `on_event` too slow. | Make it faster or defer work. |
| `failed in timer <id>: …` | `on_timer` trapped or was too slow. | Check the log line before it for a panic message. |
| `can't … in this version of Discord: …` | A `discord` function can't find its code in this Discord build. | Not your bug. Cinder needs an update for that Discord version. |
| `a plugin can have up to 32 timers` | 33rd timer id. | Reuse ids or clear old timers. |
| `a plugin can show up to 5 notifications a minute` | Too many `notify` calls. | Put several things in one notification, or wait. |
| `a plugin can say up to 30 things a minute` | Too many `speak` calls. | Say less, or wait. |
| `too much to say at once, try again in a moment` | 16 things are already waiting to be said. | Wait a moment. |
| `a plugin can change the status up to 6 times a minute` | Too many `set-status` calls. | Switch less often, or wait. |
| `"…" isn't a link parameter name …` / `up to 50 more names` | A bad name in `clean-links`' `also`. | Use plain parameter names, 50 at most. |
| `the status has to be online, idle, dnd or invisible` | Another word in `set-status`. | Use one of those four. |
| `"…" isn't an app name like obs64.exe …` / `up to 20 apps at once` | A bad name, or too many in `apps-running`. | Use exe names, 20 at most. |
| `a plugin can show up to 6 in-app notifications a minute` | Too many `show-notice` calls. | Put several things in one notice, or wait. |
| `a notification needs a title` | `notify` or `show-notice` with an empty title. | Give it a title. |
| `this needs the permission "…"` | Not in `plugin.json`, or not allowed yet. | List it, then switch it on on the plugin's page. |
| `permission "web:…" in plugin.json: …` | Not a public site by its full name, or one of Discord's. | See [section 9](#9-permissions). |
| `a plugin can have up to 4 requests going at once` | Too many at the same time. | Send the next one when an answer comes. |
| `a plugin can have up to 3 top bar items` | 4th top bar id. | Reuse ids or remove one. |
| `a plugin can have up to 3 buttons` | 4th button id. | Reuse ids or remove one. |
| `a plugin can have up to 4 cards` / `a card can have up to 200 rows` | Too many page cards or rows. | Reuse ids, or show fewer rows. |
| `a card needs a title` | `set-section` with an empty title. | Give it a title. |
| `a button's icon is one emoji or symbol` | Empty, or a word. | Use one symbol. |
| `Discord's data isn't there yet, …` | A `data` function was called too early, or the plugin was the first to need it. | Wait for `cinder.data-ready`. Restart Discord if it never comes. |
| `the user isn't in that server` | Unknown server id. | Take ids from `data.servers`. |
| `"…" isn't a #rrggbb colour` | Bad `color` in a top bar item. | Use `#` and six hex digits. |
| `keys can be up to 256 bytes` / `values can be up to 64 KiB` / `a plugin can store up to 1 MiB` | Storage limit. | Store less. |

---

## 16. What plugins can't do (yet)

API 0.1 is deliberately small. These aren't possible today:

- **Reading or sending messages, or slash commands.** Plugins never see message
  contents, and can't send messages or add commands to the message box.
- **Their own UI**, apart from text and buttons in the [top bar](#the-top-bar-interface)
  and the [message box](#the-buttons-interface), [cards](#the-page-interface) on their
  page, and notifications. A plugin's page also shows its
  `plugin.json` details, its permissions, its [options](#plugin-options-settings), and
  the built-in controls of the Discord changes it has on.
- **Open network access.** Only https requests to sites the user allowed. No sockets, no
  WebSockets, nothing on the local network.
- **Files.** Storage is the only way to keep data.
- **Changing anything in Discord's data**, or calling Discord's API, apart from the
  user's own status ([`set-status`](#set-statusstatus-string---result_-string)). The
  [`data` interface](#the-data-interface) is only for looking, and has what Discord
  itself has loaded.
- **Talking to other plugins.**

Some of these are planned. Anything that touches messages or personal data will need
a permission the user grants per plugin.

---

## 17. Sharing your plugin

A plugin is just a folder. To share one, zip the folder with `plugin.json` and
`plugin.wasm` in it. To install it, the user unzips it into
`%LocalAppData%\Cinder\plugins\` and switches it on under **Plugins**.

The plugin's page says what it asks for. Users should only install plugins from people
they trust. The sandbox limits what a plugin can do, but the Discord changes are
real.

### On the Cinder website

Plugins listed on the website come from this repository: a pull request adds
`plugins/<id>/` with `plugin.json`, the built **`plugin.wasm`**, `Cargo.toml`,
**`Cargo.lock`**, `src/` and `wit/`. A Cinder administrator reviews it by hand. Once it's
merged, they pick that commit and the site packages `plugin.json` and `plugin.wasm` exactly
as they are in the repository. The site doesn't compile anything, so the committed
`plugin.wasm` is what users get. Build it from the committed source with
`cargo build --release --locked --target wasm32-wasip2` so a reviewer can rebuild it and
compare.

People install listed plugins from **Plugins → Browse** in Cinder (themes from
**Themes → Browse**). Before anything is installed, Cinder:

- checks the download's size and SHA-256 against the listing;
- only unpacks `plugin.json` and `plugin.wasm` from the ZIP's root, and refuses unsafe
  paths;
- checks `plugin.json` the same way it checks a local plugin;
- installs the plugins in `dependencies` first.

The new copy replaces the old one only once all of that passes. A failed download keeps the
copy that was there. `minCinderVersion` is the Cinder release, the version the launcher
installs (0.0.9 or later for this API). A plugin needing a newer Cinder shows as
"Needs Cinder …" and can't be installed. When the site takes a listing down, Cinder
switches off the copies it installed from the directory. It never touches a local plugin
that happens to use the same id.

---

## 18. The full WIT file

This is `crates/cinder-plugin-api/wit/plugin.wit` for API 0.1. Copy it into your
plugin's `wit/` folder.

```wit
/// interface between cinder and its plugins
///
/// a plugin is a wasm component targeting the `plugin` world below, any language that
/// builds components works (js/ts with jco componentize, rust with wit-bindgen...)
///
/// sandboxed: only what this file offers. wasi is there because runtimes expect it but
/// with no files, env or network. anything sensitive needs a permission declared in
/// plugin.json and granted in settings
package cinder:plugin@0.1.0;

/// what every plugin gets
interface host {
    enum level { debug, info, warn, error }

    /// a log line under the plugin's name
    log: func(level: level, message: string);

    /// own storage, small text values that survive restarts
    /// keys up to 256 bytes, values up to 64 KiB, 1 MiB total
    storage-get: func(key: string) -> option<string>;
    storage-set: func(key: string, value: string) -> result<_, string>;
    storage-delete: func(key: string);
    storage-keys: func() -> list<string>;

    /// on-timer(id) after `delay-ms` (min 50), then every `delay-ms` if `repeat`
    /// same id again replaces it, max 32 timers
    set-timer: func(id: u32, delay-ms: u32, repeat: bool) -> result<_, string>;
    clear-timer: func(id: u32);

    /// ms since the unix epoch
    now-ms: func() -> u64;

    /// granted in settings (also has to be listed under "permissions" in plugin.json)
    has-permission: func(permission: string) -> bool;

    /// one of the plugin's own settings (listed under "settings" in plugin.json, shown on
    /// its page) as json: true, 4, "text", "#ff8a3d". its default until changed, none for
    /// an id plugin.json doesn't list. a change arrives as the event
    /// "cinder.settings-changed" with {"id": ..., "value": ...}, listed in "events" or not
    setting-get: func(id: string) -> option<string>;

    /// a windows notification with the plugin's name under it. a click just closes it
    /// title up to 80 characters, text up to 300 (longer ones get cut), 5 a minute
    notify: func(title: string, text: string) -> result<_, string>;

    /// the same, and a click opens that place in discord. `link` is
    /// discord://-/channels/<server id or @me>/<channel id>, a message id after another /
    /// opens that message. counts toward notify's 5 a minute. added in cinder 0.0.13
    notify-link: func(title: string, text: string, link: string) -> result<_, string>;

    /// how an in-app notification looks: its colour and icon
    enum notice-kind {
        info,
        success,
        warning,
        error,
    }

    /// an in-app notification: a card that pops up top right over discord (or in cinder's
    /// own window while that's in front) with the plugin's name under it. a click closes
    /// it, otherwise it goes after 5 s (info, success), 8 s (warning) or 10 s (error).
    /// three show at once, the rest wait their turn. the same title and text again while
    /// it's up just keeps it up longer. title up to 80 characters, text up to 200 (longer
    /// ones get cut), 6 a minute. added in cinder 0.0.13
    show-notice: func(title: string, text: string, kind: notice-kind) -> result<_, string>;

    /// says `text` out loud with the windows voice, after whatever it's saying already.
    /// `speed` -10 (slow) to 10 (fast), 0 is normal. `volume` 0 to 100. text up to 200
    /// characters, 30 a minute. added in cinder 0.0.13
    speak: func(text: string, speed: s8, volume: u8) -> result<_, string>;

    /// puts text on the clipboard, up to 64 KiB. needs the permission "clipboard"
    /// there's no way to read what's on it
    copy-text: func(text: string) -> result<_, string>;

    /// true while another program's window fills its screen in front: a game, a video, a
    /// presentation. discord's own fullscreen doesn't count. added in cinder 0.0.14
    fullscreen-app: func() -> bool;

    /// minutes the user's clock is ahead of utc, daylight saving included, for working out
    /// local times from now-ms. added in cinder 0.0.14
    utc-offset: func() -> s32;

    /// seconds since the last key press or mouse move anywhere on the pc. added in cinder
    /// 0.0.14
    idle-seconds: func() -> u32;

    /// true while the windows lock screen is up. added in cinder 0.0.14
    screen-locked: func() -> bool;

    /// which of these apps (exe names like "obs64.exe", the ".exe" can be left out) are
    /// running right now, as they were given. up to 20 at once, there's no way to list the
    /// others. needs the permission "apps". added in cinder 0.0.14
    apps-running: func(names: list<string>) -> result<list<string>, string>;
}

/// https requests and links, to the sites listed under "permissions" in plugin.json as
/// "web:api.example.com". each one gets allowed on its own in settings, and covers that
/// exact name only. no discord addresses, no ip addresses, nothing on the local network
interface web {
    record request {
        /// GET, HEAD, POST, PUT, PATCH or DELETE
        method: string,
        /// https://...
        url: string,
        /// up to 8 KiB. host, cookie, user-agent and the like can't be set
        headers: list<tuple<string, string>>,
        /// up to 256 KiB
        body: option<string>,
    }

    /// returns right away, the answer is the event "cinder.web-response" (listed in
    /// "events" or not) with the same id: {"id", "status", "type", "location", "body"}, or
    /// {"id", "error"} if there was none. up to 1 MiB. redirects aren't followed.
    /// 4 at once, 60 a minute
    send: func(id: u32, request: request) -> result<_, string>;

    /// opens the user's browser, 3 a minute
    open-link: func(url: string) -> result<_, string>;
}

/// text and buttons in discord's top bar, right of its back/forward buttons. cinder draws
/// them. they go away when the plugin stops, and ones that don't fit aren't shown
interface top-bar {
    record item {
        /// up to 40 characters
        text: string,
        /// shown while the pointer is on it, up to 100 characters
        tooltip: option<string>,
        /// "#rrggbb" = a pill in that colour, none = plain grey text
        color: option<string>,
        /// true = can be clicked: the event "cinder.top-bar-click" with {"id": ...}, listed
        /// in "events" or not
        button: bool,
    }

    /// fails if this discord build's top bar can't be found. set-item checks too, this one
    /// is for finding out in start
    check: func() -> result<_, string>;

    /// adds an item, or changes the one with this id. up to 3 per plugin
    set-item: func(id: u32, item: item) -> result<_, string>;
    remove-item: func(id: u32);
}

/// what discord knows: the open channel, servers, people, voice channels, friends. only
/// for looking, nothing here changes anything. ids are discord's, as text
///
/// each kind needs its permission (in plugin.json, allowed in settings): "current-channel",
/// "servers", "voice-members", "friends"
///
/// it comes from what discord gets sent, so it's there from cinder.data-ready on. until
/// then everything but current-place is an error. discord doesn't load all of it: members
/// are the ones it has shown or needed so far, and big servers are updated less often
/// while they aren't open
interface data {
    enum status { online, idle, dnd, offline }

    record person {
        id: string,
        /// their display name. empty if discord hasn't said it yet
        name: string,
        username: string,
        bot: bool,
        /// the user themselves
        me: bool,
    }

    record place {
        /// none in a dm
        server-id: option<string>,
        server-name: option<string>,
        channel-id: string,
        /// who it's with in a dm
        channel-name: option<string>,
        /// "text", "voice", "announcement", "stage", "forum", "thread", "dm", "group-dm" or
        /// "other"
        kind: string,
    }

    record server {
        id: string,
        name: string,
        owner-id: option<string>,
        members: option<u32>,
        /// known once the server was opened
        online: option<u32>,
        boosts: option<u32>,
        /// false = discord had it saved and only got what's new, so roles can be missing
        complete: bool,
    }

    record channel {
        id: string,
        name: string,
        /// like in place, or "category"
        kind: string,
        /// the category it's in
        parent-id: option<string>,
        position: s32,
    }

    record role {
        id: string,
        name: string,
        /// "#rrggbb", none = no colour
        color: option<string>,
        position: s32,
    }

    record member {
        person: person,
        nickname: option<string>,
        /// role ids
        roles: list<string>,
        /// none = not known
        status: option<status>,
    }

    record voice-member {
        person: person,
        channel-id: string,
        /// by themselves or by the server
        muted: bool,
        deafened: bool,
        streaming: bool,
        camera: bool,
    }

    record friend {
        person: person,
        status: option<status>,
    }

    /// true once discord's data is there (cinder.data-ready says when)
    ready: func() -> bool;

    /// the open channel or dm, none on pages without one. needs "current-channel"
    current-place: func() -> result<option<place>, string>;

    /// these need "servers"
    servers: func() -> result<list<server>, string>;
    channels: func(server-id: string) -> result<list<channel>, string>;
    /// highest first
    roles: func(server-id: string) -> result<list<role>, string>;
    /// by name, up to 1000 at once, `skip` = how many to leave out at the start
    members: func(server-id: string, skip: u32) -> result<list<member>, string>;

    /// everyone in the server's voice channels. needs "voice-members"
    voice-members: func(server-id: string) -> result<list<voice-member>, string>;

    /// the server voice channel the user is in, none if they aren't in one (a call in a
    /// dm doesn't count). needs "voice-members". added in cinder 0.0.13
    my-voice-channel: func() -> result<option<place>, string>;

    /// the user's own status: "online", "idle", "dnd", "invisible", or "unknown" until
    /// discord says. needs "status". added in cinder 0.0.14
    my-status: func() -> result<string, string>;

    /// needs "friends"
    friends: func() -> result<list<friend>, string>;
}

/// small icon buttons next to discord's own. cinder draws them, they go away when the
/// plugin stops
interface buttons {
    enum place {
        /// in the message box, left of the gift/gif/emoji buttons
        message-box,
        /// in the top bar, in the row with the top-bar items
        top-bar,
    }

    record button {
        place: place,
        /// one emoji or symbol, drawn in one colour. or an icon from windows' icon font
        /// (segoe fluent icons), like "\u{e713}" for the cog
        icon: string,
        /// shown while the pointer is on it, up to 100 characters
        tooltip: option<string>,
        /// true = drawn in discord's blue, for something that's on
        active: bool,
    }

    /// adds a button, or changes the one with this id. up to 3 per plugin, the message box
    /// has room for 4 in all. a click is the event "cinder.button-click" with {"id": ...},
    /// listed in "events" or not
    set-button: func(id: u32, button: button) -> result<_, string>;
    remove-button: func(id: u32);
}

/// changing what discord does. each change ends when the plugin stops (switched off,
/// failed or restarted) or discord closes
interface discord {
    /// true = stop sending the typing indicator, false = back to normal
    /// fails if this discord build's typing code can't be found
    hide-typing: func(hidden: bool) -> result<_, string>;

    /// true = list channels the account can't view (messages stay out of reach, the servers
    /// refuse them). fails if the permission check can't be found
    show-hidden-channels: func(show: bool) -> result<_, string>;

    /// true = keep a log of deleted + edited messages (shown on the plugins page). messages
    /// are only remembered while on, saving to disk is a setting there. fails if the message
    /// event handling can't be found
    log-messages: func(on: bool) -> result<_, string>;

    /// true = random names for uploaded files (letters/digits, same length, extension kept)
    /// fails if the attachment writer can't be found
    anonymise-uploads: func(on: bool) -> result<_, string>;

    /// true = show a read all button in the top bar next to back/forward that marks every
    /// server read (like each server's "Mark As Read"). fails if that code can't be found
    read-all-button: func(show: bool) -> result<_, string>;

    /// true = windows notification when someone removes me as a friend, live or while
    /// discord was closed (friend list saved locally per account, ids/names/avatars).
    /// clicking opens their profile. fails if discord's friend events can't be found
    watch-friends: func(on: bool) -> result<_, string>;

    /// true = discord plays the sounds picked on the custom sounds page (built in ones or
    /// imported mp3/wav) instead of its own. false puts discord's back
    custom-sounds: func(on: bool) -> result<_, string>;

    /// true = a spotify player above the user panel: cover, song, seek bar and buttons, for
    /// the spotify app on this pc (through windows' media controls, no login). shown while
    /// spotify is open. compact = just the song until the pointer is over it
    spotify-player: func(show: bool, compact: bool) -> result<_, string>;

    /// true = how long the user has been in the voice channel, in the top bar while in one
    /// fails if discord's voice events can't be found
    /// (older than top-bar and the voice events, plugins/call-timer shows how to make it
    /// with those)
    call-timer: func(show: bool) -> result<_, string>;

    /// switches the user's own status the way picking it in discord's menu does: "online",
    /// "idle", "dnd" or "invisible", until it's changed again. 6 a minute. needs the
    /// permission "status". fails if this discord build's status menu can't be found.
    /// added in cinder 0.0.14
    set-status: func(status: string) -> result<_, string>;

    record link-cleaning {
        /// more query parameters to take off, besides cinder's own list. "ref_*" = every
        /// one starting with ref_. up to 50
        also: list<string>,
        /// amazon product links get cut down to amazon.../dp/<id>
        shorten-amazon: bool,
        /// an in-app notice each time a pasted link gets cleaned
        notice: bool,
    }

    /// true = tracking comes off links pasted into discord (?si=, utm_..., fbclid...).
    /// discord gets a cleaned copy, what's on the clipboard stays as it was. plugins never
    /// see the clipboard. call it again to change the options. added in cinder 0.0.14
    clean-links: func(on: bool, options: link-cleaning) -> result<_, string>;
}

/// cards on the plugin's own page in cinder, under About: a title, rows of text (a
/// history, a list, numbers) and maybe a button. they go away when the plugin stops.
/// added in cinder 0.0.14
interface page {
    record row {
        /// up to 200 characters
        text: string,
        /// smaller and grey, under the text, up to 80 characters. "" = none
        detail: string,
    }

    record section {
        /// up to 60 characters
        title: string,
        /// shown while there are no rows, up to 200 characters. "" = nothing
        empty: string,
        /// top first, up to 200
        rows: list<row>,
        /// a button under the rows, up to 30 characters: clicking it is the event
        /// "cinder.page-click" with {"id": ...}, listed in "events" or not
        button: option<string>,
    }

    /// adds a card, or changes the one with this id. up to 4 per plugin
    set-section: func(id: u32, section: section) -> result<_, string>;
    remove-section: func(id: u32);
}

world plugin {
    import host;
    import discord;
    import top-bar;
    import web;
    import data;
    import buttons;
    import page;

    /// switched on (or discord started with it on). an error stops it and gets shown
    export start: func() -> result<_, string>;

    /// something listed under "events" in plugin.json happened, `data` is json
    /// - cinder.theme-changed {"theme": ...}
    /// - cinder.page-click {"id": ...}, a page card's button, only to its plugin. added in
    ///   cinder 0.0.14
    /// - cinder.voice-joined {"since": ms since the unix epoch, "muted", "deafened"}, also
    ///   right after start if the user is in a voice channel already
    /// - cinder.voice-changed {"muted", "deafened"}
    /// - cinder.voice-left {"seconds": how long it was}
    /// - cinder.data-ready {}, also right after start if it was before, and after a reconnect
    /// - cinder.place-changed {"server": {"id", "name"} or null, "channel": {"id", "name",
    ///   "kind"} or null}, another channel or page got opened. also right after start.
    ///   needs "current-channel"
    /// - cinder.friend-status {"user": {"id", "name", "username", "bot", "me"}, "status",
    ///   "before"}, one of online, idle, dnd, offline. needs "friends"
    /// - cinder.voice-member-joined {"user": {...}, "server": {"id", "name"}, "channel":
    ///   {"id", "name"}, "friend": true or false (only with "friends" allowed too)}
    /// - cinder.voice-member-left, the same. moving to another channel is a left and a
    ///   joined. both need "voice-members"
    /// - cinder.message {"id", "server": {"id", "name"} or null, "channel": {"id", "name",
    ///   "kind"}, "author": {...}, "text", "attachments": how many, "mentions-me" (me or a
    ///   role of mine), "mentions-everyone", "reply-to-me", "silent" (@silent),
    ///   "seen" (open in discord while it's in front), "my-status": online, idle, dnd,
    ///   offline or unknown}, a new message. needs "messages". added in cinder 0.0.13
    export on-event: func(name: string, data: string);

    export on-timer: func(id: u32);

    /// switched off or restarted. may not run when discord closes, save as you go
    export stop: func();
}
```

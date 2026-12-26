# How Cinder works

The technical reference behind the [README](../README.md): how each feature is
found and changed inside Discord Phoenix, where Cinder keeps its files, and
how to repair it after a Discord update. For writing plugins, see
[plugin-api.md](plugin-api.md).

## Why "structural locators", not byte patterns

AOB (byte-pattern) signatures break on every Phoenix build. Cinder resolves
everything at runtime from **durable structure**: string literals, panic-location
paths, type names, tables and the call graph. Each locator must resolve to
**exactly one** place — ambiguity is treated as a miss, never a guess — and
results are cached per build. **There are no hardcoded offsets anywhere.**

## Usage

### Launch Phoenix with Cinder injected

```powershell
cinder-launcher                                   # auto-detects Phoenix
cinder-launcher --target "C:\path\to\Discord.exe" # or point at it
```

Phoenix is single-instance: a second launch hands itself off to the running
copy and exits, taking Cinder with it. So if Phoenix is already running (also
in the tray), the launcher says so, closes it, waits until every one of its
processes is gone, and starts it again with Cinder (`--force` skips this and
launches anyway). It reports an error if the new Phoenix exits within 3
seconds, which happens on a hand-off or when Phoenix has fallen back to the
Electron client after repeated failed starts. After such a restart it waits up
to 20 seconds for the new Discord window and brings it to the front.

### Cinder settings

Discord's settings get a **Cinder** section with **Plugins** and **Themes**;
their pages are drawn inside Discord's settings. **Ctrl+Shift+Comma** (the `,`
key next to M) opens the same pages in Cinder's own window, with an About page.
Plugins are cards with a switch each (search with `/`, filter by All, Enabled,
Running or Disabled); **Configure** opens a plugin's own page with its
settings, the options it declares in its `plugin.json`, permissions, details,
and Restart / Open folder buttons. Themes are
cards with a small preview of Discord in their colours.
Choices are saved in `%LocalAppData%\Cinder\settings.json`; logs go to
`%LocalAppData%\Cinder\logs\cinder-core.log`, locator results are cached under
`%LocalAppData%\Cinder\cache`.

- **Themes** recolour Discord, and apply as soon as you pick one: no restart.
  Cinder ships nine built-in themes: Ember, Abyss, Amethyst, Verdant, Neon Dusk,
  Crimson and Obsidian (dark), and Rosewater and Sandstone (light), from the
  repo's [themes](../themes) folder (new built-ins are added there). A theme
  shows whichever mode Discord is in: the result for the theme's own mode is
  copied into Discord's other-mode themes, token by token. Your own themes are
  `.json` files in `%LocalAppData%\Cinder\themes`:

  ```json
  {
    "name": "My theme",
    "mode": "dark",
    "palette": { "tint": "#1b1f2a", "accent": "#ff8a3d", "strength": 0.85 },
    "areas": { "server-list": "#101218", "chat": "#1d212c" },
    "colors": { "text-link": "#ffb27a" }
  }
  ```

  A `palette` recolours everything from two colours: `tint` becomes the main
  background (all greys follow it) and `accent` replaces Discord's blurple.
  Status colours (red, green, yellow) are kept. `areas` colour one part of
  Discord at a time: `server-list`, `channel-list`, `chat`, `message-box`,
  `popouts`, `hover`, `text`, `muted-text`, `icons`, `links`, `buttons`,
  `mentions`, `borders` and `scrollbars`. Each covers a group of Phoenix's
  tokens; they keep their own transparency and hover/pressed states get a
  shade of the colour. `colors` sets single tokens by the names Phoenix's own
  themes use (`background-base-lowest`, …), as `#rrggbb` or `#rrggbbaa`, and
  wins over the palette and areas. `mode` says which of Discord's themes (dark
  or light) the theme is made from.

  The **theme builder** (Themes → *Create a theme*, *Edit* on your own themes,
  *Customise* on a built-in) makes these files without touching JSON: name,
  author and description, background and accent pickers, strength, mode,
  *Start from* a built-in or a random palette, a colour per area, and single
  colours picked by name from the tokens of the running Discord build. A small
  Discord drawn in the colours the theme would give (computed from Phoenix's
  own table) updates as you edit; pointing at part of it outlines that area
  and clicking it starts colouring it. Discord itself recolours too (about half a second after the
  last change; leaving without saving puts your theme back). *Save* writes
  `themes\<name>.json` (editing keeps the file) and applies it; *Copy as JSON*
  is for sharing.

  At the bottom of the builder, **Desktop icon** changes the icon on Cinder's
  desktop and Start menu shortcuts: Cinder's own, six others (Ember, Autumn,
  Frost, Forest, Blood Moon, Festive), or an uploaded PNG, JPEG, BMP or ICO
  picture (up to 25 MB, made square and saved as `icons\custom.ico`). The
  installer's shortcuts point at `%LocalAppData%\Cinder\cinder.ico`, so Cinder
  rewrites that file (keeping the installer's copy as `icons\installed.ico`) and
  tells Explorer to refresh. If an installer update puts its own icon back,
  Cinder puts the picked one back at the next start. The launcher's window shows
  the picked icon too. It doesn't change with the theme.

  How it works: at start-up Cinder rewrites the colour values in Phoenix's
  embedded theme document before Phoenix reads it. While Discord runs, Cinder
  finds Phoenix's parsed colour table and its in-memory copies by their exact
  current contents, swaps them, and asks Discord's window to redraw. If a live
  switch can't be done safely, nothing is changed and the window asks you to
  restart Discord instead.

  Discord's own colour themes (Appearance → the gradient presets such as Mint
  Apple or Sunset) mix their gradient over the palette, which used to bury a
  Cinder theme. While a Cinder theme is on, Cinder gives every preset the
  theme's background as its colours and turns its mix off, so picking one keeps
  Cinder's colours; with no Cinder theme the presets are Discord's again. The
  preset table is found from the first preset's name and every record is
  checked before anything changes. Custom colour themes made in Discord's own
  editor still override Cinder.

  **Customize** (under the theme cards) changes things on top of whichever
  theme is picked, Discord's own colours too, without making a theme: sliders
  for background brightness, saturation, text contrast and (for palette
  themes) theme strength, an accent colour, and a switch plus colour picker
  for each part of Discord (the same parts as `areas`). Part colours and the
  accent go into the theme as if it had them; the sliders run last over the
  finished colours. Changes apply live a moment after the last one and are
  saved as `theme_tweaks` in settings.json.

- **Share your setup** (About page). *Copy share code* puts one code on the
  clipboard (`CINDER1-` and the settings JSON, compressed); *Save as JSON
  file* writes the same JSON to Downloads. It holds the theme (a built-in's
  id, or a whole custom theme), Customize, the plugins that are on and their
  options, a couple of plugin toggles and built-in sound picks. Pasting a code
  or a JSON into *Use someone's setup* lists what it would change before
  anything happens. Never in it: granted permissions (a plugin that asks for
  some has to be allowed on its page again), imported sound files, the message
  log or whether it's kept on disk. Plugins that aren't installed are skipped
  and named; a custom theme is saved into the themes folder (an identical one
  is reused).

- **Cinder badges** (always on). Each startup, Cinder fetches the public badge
  manifest from `https://cinderclient.xyz/api/client/badges` on a worker thread.
  Administrators manage badge definitions, icons, and Discord user ID
  assignments on the website. The former Cinder Developer badge is seeded as
  an editable definition. A hook adds assigned badges to a profile's JSON
  before Discord reads it, copying an existing badge's fields and types. A
  separate icon URL hook points each Cinder icon at its public website image.
  Only people using Cinder see these badges. If the manifest cannot be loaded,
  Cinder leaves profiles unchanged for that session.

- **The Cinder section in Discord's settings** (About → Inside Discord; on by
  default). How it works, all at start-up before any of Discord's code runs,
  and all found at runtime by structure (never by address):
  - Phoenix draws the sidebar from a fixed table of sections, each a list of
    settings pages. Cinder gives the sidebar a copy of that table with its own
    section added right above "Games & Apps" (at the end if a build has no
    such section).
  - Each row is one of Phoenix's settings pages. Cinder's rows borrow pages
    that no other part of the sidebar or the search uses.
  - Small hooks give those rows their own labels and icons, and note clicks on
    them. Every other row is left exactly as Discord made it.

  If any required part can't be found or checked, the section isn't added at
  all; icons are optional and fall back to Discord's. If Discord doesn't close
  normally while this is on, Cinder switches it off at the next start.

- **Cinder's pages inside Discord's settings** (About → Inside Discord; on by
  default). Clicking Plugins or Themes lets Discord switch pages and highlight
  the row as usual, and Cinder draws its page over Discord's page area.
  - Placement: each settings view type (`PageArea`, `PageScroller`, …) has
    its own GPUI layout code, named in a diagnostic string. From those
    strings Cinder finds each view's `prepaint` and the generic
    `layout_bounds` call in it, and hooks `layout_bounds` to keep the views'
    bounds every frame, together with the window's scale factor.
  - Native look: the borrowed pages are Account sub-pages in Discord. While
    a Cinder row is showing, Cinder hooks Discord's two small page functions
    (`top_level`, which picks the highlighted row, and `parent`, which feeds
    the header's breadcrumb), and the header's title label call, so the
    Cinder row highlights and the header reads "Plugins" or "Themes".
  - The page itself: Cinder adds a DirectComposition visual of its own on top
    of the visual that shows Discord's surface. Its content is a swap chain
    on Cinder's own Direct3D device, which Cinder's own thread draws the egui
    pages into (`egui_d3d`: shaders compiled with `D3DCompile`), so Discord's
    device and render state are never used. The visual is added, moved and
    removed right before Discord's own `Commit` of its window, so it changes
    in the same frame as Discord's page. To know which visual shows Discord's
    surface, the hooks must be in before Discord builds its window: `DllMain`
    points Discord's imports of `DCompositionCreateDevice3` and
    `DCompositionCreateDevice` (found by name in its import table) at Cinder,
    and the hooks go in as Discord creates its first device.
  - Closing: Esc (seen by a message hook on Discord's UI thread), the header's
    X, or a click outside the settings hides the page in Discord's next frame.
  - Input: Discord's window is subclassed. Mouse messages over the page go to
    Cinder's page; everything else goes to Discord.
  - Takes effect at the next start. Switches itself off if Discord dies twice
    in a row within 10 minutes of starting (a Windows shutdown counts as a
    normal close). A session that ran longer before it was cut off, by
    Discord's updater, sleep or Task Manager, doesn't count. A Windows
    notification says when it switched off, and Ctrl+Shift+Comma > About >
    Inside Discord switches it back on.

### Plugins

**Writing a plugin:** see [docs/plugin-api.md](plugin-api.md), the full API
reference with a worked example ([docs/examples/ghost-hour](examples/ghost-hour)).

Plugins are folders in `%LocalAppData%\Cinder\plugins`, each with a
`plugin.json` and a WebAssembly component (`plugin.wasm`). Switch them on in
Cinder's Plugins page; they start within a few seconds and restart when their
files change. The launcher copies plugins shipped in a `plugins\` folder next
to it into that folder if they aren't there yet (never overwriting); they start
switched off.

**The directory:** Plugins → Browse and Themes → Browse list what's on
`https://cinderclient.xyz/api/registry`. Cinder fetches the list 20 seconds
after Discord starts and when Browse opens, at most every 10 minutes, using the
ETag so an unchanged list costs nothing. Install and Update only download from
`cinderclient.xyz`. Older theme links pinned to a commit of this repository on
GitHub are also allowed. The download's size and SHA-256 must match the listing.
A plugin ZIP gives up only `plugin.json` and `plugin.wasm` from its root, after
every path in it is checked. It's unpacked into `%LocalAppData%\Cinder\directory\staging`,
checked like a local plugin, then renamed into place. The old copy comes back if
anything fails. `directory\installed.json` records what came from the directory,
and only those copies are updated or switched off when the site takes a listing
down. A local plugin or theme with the same name is never overwritten.

**Notifications:** Cinder's own news (a theme applied, an install that worked
or failed, something the crash guard switched off, a listing taken down) pops
up as a small card in the top right corner of Discord's window, drawn the same
way as the in-Discord buttons. While Cinder's own window is in front, the cards
show there instead. Three show at once and the rest wait their turn; a click
closes one. Plugins can show them too, with `show-notice` (see the plugin API).

```json
{
  "name": "My plugin",
  "version": "0.1.0",
  "author": "you",
  "description": "What it does.",
  "api": "0.1",
  "main": "plugin.wasm",
  "events": ["cinder.theme-changed"],
  "permissions": []
}
```

- The interface is `crates/cinder-plugin-api/wit/plugin.wit`: plugins export
  `start`, `on-event`, `on-timer` and `stop`, and can log, keep their own
  storage (`plugin-data\<id>.json`), set timers, read the time and show Windows
  notifications (5 a minute, always with the plugin's name on them).
- `top-bar`: a plugin's own text and buttons next to Read All. The plugin says
  what's in them, Cinder draws them, and a click comes back as an event.
- `web`: https requests (WinHTTP) and links, only to the sites a plugin names
  in `plugin.json` (`web:api.example.com`), each allowed by the user on its
  own. No Discord addresses, IP addresses or local names, no redirects,
  cookies or Windows logins. Requests run on their own threads and never get
  logged.
- Plugins can also change Discord through the `discord` interface. Changes
  end when the plugin stops.
  - `hide-typing`: Discord stops sending "… is typing" for you. Cinder finds
    Discord's typing op by its panic records in `client/src\ops\typing.rs` and
    makes it return early.
  - `show-hidden-channels`: channels you can't view are listed. Cinder hooks
    Discord's channel-permission calculation (the only function that loads
    `0x1_0231_0400`) and adds View Channel to the bitmask it returns. Discord's
    servers send hidden channels without their names, so they show as "No
    Access"; their messages stay out of reach.
  - `log-messages`: a log of deleted and edited messages ("View message log"
    on the plugin's page; "Save log to file" writes a text copy to Downloads). Cinder finds Discord's gateway event handlers by
    name in its event table and hooks them: each handler gets the event's
    JSON, which Cinder copies before Discord's code runs as normal.
    `MESSAGE_CREATE` is remembered in memory (the last 20,000), so a later
    `MESSAGE_DELETE`/`_BULK` or `MESSAGE_UPDATE` can be matched with what the
    message said. `READY` leaves out servers Phoenix already has saved, so
    channel names are read from Discord's own channel store when a message
    arrives (the lookup found in the `MESSAGE_CREATE` handler, the layout from
    Discord's channel serializer). Only deleted/edited messages go into the
    log (up to 2,000), kept in memory, or in `message-log.json` if the user
    switches on "Save log to disk". Message text never goes into
    Cinder's log file.

    Deleted messages can also stay in the chat, in red ("Keep deleted
    messages in chat", on by default): instead of letting
    Discord's delete handler run, Cinder hands Discord's own `MESSAGE_UPDATE`
    handler the message with its text in a red `ansi` code block, and returns
    the delete handler's "Ok" (read from that handler) without running it.
    Messages you delete yourself are deleted as usual: Cinder observes the
    request behind Discord's delete dialog (found from its panic records and
    the single-message route) and notes the ids in it. Deleting a message
    shown in red, or removing it from the log, takes it out of the chat,
    through Discord's own delete handler on Discord's thread.
  - `anonymise-uploads`: files you send get random names (letters and digits,
    same length, extension kept). The message Discord sends is written out
    by the one serializer with an `enforce_nonce` field; within three calls
    of it (tail jumps count) is the one function writing both `filename` and
    `uploaded_filename` (Discord's local cache has another, not reached from
    the message). Cinder hooks it and rewrites `filename`'s text in place
    just before it's written; `filename`'s offset comes from that writer, the
    text's pointer and length from the field writer it calls. While it's on,
    a toggle next to the composer's gift/GIF/sticker/emoji buttons switches
    it off and on (remembered in `settings.json` as `anonymise_paused`).
  - `read-all-button`: a bell button in the top bar, right of back and
    forward (over the server rail), marks every server read with Discord's own `guild_rail_view::ops::mark_guilds_read`
    (behind a folder's "Mark As Read"): found from the name of the task it
    starts, its arguments from Discord's UI context (`{app, workspace id}`,
    learnt by hooking the `cx → workspace` helper the folder menu calls
    first; the lookup it calls, which every one of hundreds of places in
    Discord's UI uses, is hooked so they're known before any click). The
    server ids are every server with a channel in Discord's
    channel store, read on Discord's thread at a gateway event; the call
    runs on Discord's UI thread from a message posted to its window.
  - `set-status`: switches the user's own status with Discord's own
    `discord_desktop_app_api::nav::status::pick_status`, the function behind
    the status menu's items: found from the name of the task it starts (task
    name → its loader → spawner → `pick_status` → the menu's dispatcher, whose
    call just before is the helper naming the status). It has to begin with
    Read All's client and pair helpers, and the naming helper has to know
    `STATUS_ONLINE`, or nothing is called. It gets the workspace and app the
    Read All hook learnt, and runs on Discord's UI thread the same way, so
    Discord saves it like a click in its menu (status 0 online, 1 idle, 2 do
    not disturb, 3 invisible, until changed).
  - `clean-links`: tracking comes off links pasted into Discord. Discord
    reads pasted text with `user32!GetClipboardData`; while on, its import
    slot points at Cinder, and text with a link carrying tracking (Cinder's
    list, each site's own, and the plugins' extra names) comes back as a
    cleaned copy. The clipboard itself stays as it was, and only Discord's own
    calls come through Cinder. Only the number of links cleaned is logged.
  - `watch-friends`: a Windows notification when someone removes you as a
    friend, with their avatar; clicking it opens their profile
    (`discord://-/users/<id>`, or "Open in browser"). The gateway hooks above
    also pass on `READY` (the whole friend list) and `RELATIONSHIP_ADD` /
    `_REMOVE` / `_UPDATE`. The list is saved per account in
    `%LocalAppData%\Cinder\relations\<account id>.json` (ids, names and avatar
    hashes only) and compared at the next `READY`, so removals while Discord
    was closed are found too. Your own unfriends and blocks aren't reported:
    every request builder on Discord's `/users/@me/relationships/{id}` route
    is hooked and the ids in its arguments noted, and a removal waits three
    seconds in case your own block follows it. Toasts go through WinRT under
    the app id `Cinder.Client` (name and icon registered in
    `HKCU\Software\Classes\AppUserModelId`); avatars come from Discord's CDN.
  - `custom-sounds`: Discord plays the sounds picked on the plugin's page
    instead of its own. Phoenix embeds its sounds (`sounds/<name>.mp3`) as
    static `{name, data}` records in `.rdata`; they're found by shape (name
    pointer and length, data pointer and length, data that starts like an
    mp3) and each name has to match exactly one record. A swap points a
    record's data half at Cinder's buffer, and turning it off points it back.
    The pages are made writable just for those two stores, and the order of
    the stores keeps a reader in bounds. Buffers are never freed. At startup
    the swap runs from the per-build cache inside `DllMain`, before Discord
    loads a sound. Built-in sounds are synthesised at runtime (original
    tones, 16-bit WAV); imported files are checked (an mp3 frame header, or
    WAV re-written as plain 16-bit PCM) and copied to
    `%LocalAppData%\Cinder\sounds`. Previews use `PlaySound`/MCI. After two
    unclean exits in a row with swaps live, the next start leaves Discord's
    sounds alone.
  - `spotify-player`: a player above the user panel. What's playing, the
    cover and the buttons go through Windows' media sessions (WinRT, called
    through COM vtables), which the Spotify app fills in: no login, token or
    web request. Only the Spotify app's session is used, and song names are
    never logged. The user panel has no view name to find it by, so it's
    recognised by its shape and place in Discord's layout, along with the
    voice panel on top of it. To make room, the server and channel lists are
    told they're shorter in their `layout_bounds` answer, so they still
    scroll to their last row. The player hides while settings, a profile or a
    menu is open over it.
  - `call-timer`: time in the current voice channel, in the top bar. The Call
    Timer plugin itself no longer uses this: it's made from `top-bar` and the
    `cinder.voice-joined` / `cinder.voice-left` events, which work the same
    way. The gateway hooks also pass on `VOICE_STATE_UPDATE`; mine is the one with the
    session id from `READY`, or, when Discord resumed without a `READY`, the
    join next to a `VOICE_SERVER_UPDATE` for the same server. That event
    holds a voice token: only `guild_id` is read from it, in place, and it's
    never copied. Ids stay in memory and aren't logged.
  - The buttons are small layered windows of Cinder's, owned by Discord's
    window and never activated. Their places come from Discord's own
    layout: `ComposerView` and the rail's views (`RailActionView`,
    `RailTileView`, …; the highest item is the logo) are found like the
    settings views, and while a button is shown every `layout_bounds`
    answer is seen. The toggle goes left of the composer's row of small
    square buttons; Read All right of the top bar's back and forward buttons
    (two buttons the same size, side by side, above the rail), their size
    and spacing, held where it is while Discord lays out bits of the bar.
  - The `data` functions and events (open channel, servers, voice members,
    friends) come from the gateway events Discord receives anyway; Cinder
    never asks Discord's servers for anything. One function in Discord hands
    out every event, `READY` included. It's found as the one that compares
    event names in its code and is called with the text `READY`, and hooked
    to look only: the few events in `discord_data::WATCHED` are copied
    before Discord's code runs as normal, and read on a thread of Cinder's.
    `VOICE_SERVER_UPDATE` isn't one of them. The result is kept in memory
    only and never logged, and Cinder only collects it while a plugin that
    uses it is on. Discord saves servers between starts and then gets only
    what changed, so missing server names and channels are read from
    Discord's own memory, on Discord's thread. The open channel comes from
    the function that builds the window title.
  - Plugins' icon buttons are windows like the ones above: the message box's
    go left of the file-name toggle's place, the top bar's into the row with
    the text items.
  - Page cards (`page` interface) are drawn by Cinder's own window on the
    plugin's page, under About: a title, rows of text and maybe a button. They
    live in memory only, and go when the plugin stops.
- Any language that builds components works: Rust (`wit-bindgen`, see
  `plugins/invisible-typing`, `plugins/show-hidden-channels`,
  `plugins/message-logger`, `plugins/anonymise-file-names`,
  `plugins/read-all-notifications`, `plugins/relations-manager`,
  `plugins/custom-sounds`, `plugins/spotify-controls`,
  `plugins/call-timer`, `plugins/friend-alerts`,
  `plugins/custom-notifications`, `plugins/voice-narrator`,
  `plugins/auto-status`, `plugins/link-cleaner`, `plugins/voice-log`,
  `plugins/friend-activity`, `plugins/game-night`,
  `plugins/away-when-locked`, `plugins/welcome-back` and
  `plugins/server-pulse`), or TypeScript/JavaScript (`jco componentize`
  against the same WIT).
- Sandbox: wasmtime, one store per plugin, 128 MiB of memory, a time budget per
  call (5 s for `start`, 250 ms for events and timers). WASI is there for
  language runtimes but has no files, environment or network behind it. A
  plugin that traps or runs out of time is stopped, and the Plugins page says
  why; Discord and the other plugins carry on.
- Events so far: `cinder.theme-changed` (`{"theme": id or null}`),
  `cinder.voice-joined` (`{"since": ms, "muted", "deafened"}`),
  `cinder.voice-changed` (`{"muted", "deafened"}`), `cinder.voice-left`
  (`{"seconds": n}`), and, only for the plugin concerned,
  `cinder.settings-changed`, `cinder.top-bar-click`, `cinder.button-click`,
  `cinder.page-click` and `cinder.web-response`. These voice events are about the user alone and
  name no channel, server or person. With a permission each:
  `cinder.place-changed`, `cinder.friend-status` and
  `cinder.voice-member-joined` / `-left`, plus `cinder.data-ready`.

### After a Discord update

Phoenix updates itself. Locators are structural, so most survive; when one
doesn't, the feature turns itself off (the log says which and why) and Discord
carries on. To repair one: run the `real_` tests against the new exe
(`CINDER_PHOENIX_EXE`, see [Build](../README.md#building-from-source)) to see which locator broke, then use
`cinder-analyze` on the new build to see what changed.

## Safety rules (enforced in code and in review)

- **No hardcoded offsets.** Everything is resolved at runtime by locators.
- **Never log or send** auth tokens, message contents, or `Authorization`
  headers. The logger redacts them. (The message logger keeps message text
  for the user, in memory unless they choose to save it, never in logs.
  Plugins see message text only with the `messages` permission the user
  switched on, only as messages arrive, and Cinder keeps none of it. Custom
  Notifications puts it in the notification and nowhere else.)
- **Never write into Discord's install folder.** Never commit Discord binaries.
- A locator miss, a panic, or an unexpected payload disables **only that
  feature** and keeps Phoenix's original behaviour (`catch_unwind` at every
  FFI boundary).


<div align="center">

<a href="https://cinderclient.xyz">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset=".github/assets/banner-light.svg">
    <img alt="Cinder: an open-source client mod for Discord Phoenix built in Rust" src=".github/assets/banner-dark.svg" width="100%">
  </picture>
</a>

<br>

[![Website](https://img.shields.io/badge/website-cinderclient.xyz-ff7a5c?style=for-the-badge&logo=firefoxbrowser&logoColor=white)](https://cinderclient.xyz)
[![Discord](https://img.shields.io/badge/discord-join%20us-5865F2?style=for-the-badge&logo=discord&logoColor=white)](https://discord.gg/y2WJh4XTsK)
[![License: GPL-3.0](https://img.shields.io/badge/license-GPL--3.0-e2453a?style=for-the-badge)](LICENSE)
<br>
[![Platform](https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-26252d?style=for-the-badge&logo=windows11&logoColor=white)](#install)
[![Built with Rust](https://img.shields.io/badge/built%20with-Rust-a80f24?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org)
[![Contributions welcome](https://img.shields.io/badge/contributions-welcome-45434f?style=for-the-badge)](#contributing)

**Themes and plugins for Discord Phoenix, the new native Discord desktop app.**

[Website](https://cinderclient.xyz) ·
[Discord](https://discord.gg/y2WJh4XTsK) ·
[Install](#install) ·
[Plugins](#plugins) ·
[Write a plugin](docs/plugin-api.md) ·
[How it works](docs/how-it-works.md) ·
[Report a bug](https://github.com/Cinder-Client/CinderClient/issues/new)

</div>

---

## About

=======
Cinder is a client mod for **Discord Phoenix**, Discord's new native desktop
app. It works in the spirit of [Vencord](https://github.com/Vendicated/Vencord),
but Phoenix gives it nothing to patch in JavaScript.

Phoenix isn't Electron. It is one stripped native binary of about 500 MB
(internal name `discord-desktop`), and its UI is a fork of Zed's GPUI drawn
with Direct3D. It has no `app.asar`, no V8 and no webpack, so Vencord-style
module patching can't work. Instead, Cinder **injects a Rust DLL** into Phoenix
and makes small native hooks.

> [!IMPORTANT]
> Cinder runs on **Windows 10/11 x64 only**, and only with Discord's **new**
> desktop app. If Discord's settings sidebar has a **Phoenix** entry, you have
> that app.

## Features

<table>
<tr>
<td width="33%" valign="top">

### 🎨 Themes
Nine built-in themes, both dark and light, apply the moment you pick one. The
**theme builder** recolours Discord live as you edit, so you never have to
touch JSON.

</td>
<td width="33%" valign="top">

### 🧩 Plugins
Plugins are sandboxed **WebAssembly** components. You can write them in Rust,
TypeScript or any language that builds components. A plugin that crashes is
stopped, and Discord keeps running.

</td>
<td width="33%" valign="top">

### ⚙️ Native settings
Discord's own settings get a **Cinder** section, with its pages drawn right
inside them. **Ctrl+Shift+Comma** opens the same pages in Cinder's own window.

</td>
</tr>
<tr>
<td width="33%" valign="top">

### 🔍 No hardcoded offsets
Cinder finds everything at runtime from durable structure: strings, panic
paths, type names and the call graph. When Discord updates, most features
keep working.

</td>
<td width="33%" valign="top">

### 🛡️ Fails safe
If a feature can't be found or checked, Cinder turns off only that feature
and Discord keeps its normal behaviour. Cinder never writes into Discord's
install folder.

</td>
<td width="33%" valign="top">

### 🔄 Self-updating
The launcher checks the website for a new version each time it starts, and
verifies each download by its SHA-256 checksum. Your themes, plugins and
settings are kept.

</td>
</tr>
</table>

## Install

1. **Download** the latest release from **[cinderclient.xyz](https://cinderclient.xyz)**.
2. **Unzip** it anywhere, for example your Desktop or Documents, but not inside
   Discord's own folder.
3. **Run `cinder-launcher.exe`.** Discord starts with Cinder in it. If Discord
   is already running (in the tray too), the launcher closes it and starts it
   again.

The first time Cinder runs, a short tour shows you around. From then on, start
Discord with `cinder-launcher.exe` whenever you want Cinder. If you start
Discord the normal way, you get plain Discord.

> [!TIP]
> Windows may warn you the first time, because the launcher isn't signed.
> Click **More info**, then **Run anyway**. Some antivirus programs flag tools
> that load code into other programs, and loading code into Discord is exactly
> what Cinder does.

<details>
<summary><b>Launcher options</b></summary>

```powershell
cinder-launcher                                   # finds Phoenix on its own
cinder-launcher --target "C:\path\to\Discord.exe" # or point it at Discord
cinder-launcher --no-update                       # skip the update check
cinder-launcher --force                           # don't close a running Discord first
```

Phoenix only runs one copy at a time: a second launch hands itself off to the
running copy and exits, and Cinder would go with it. That's why the launcher
closes a running Discord first. It reports an error if the new Discord exits
within 3 seconds.

</details>

<details>
<summary><b>Uninstall</b></summary>

1. Quit Discord, and from now on start it the normal way.
2. Delete the Cinder folder.
3. To remove Cinder's settings, themes, plugins and logs too, delete
   `%LocalAppData%\Cinder`.

</details>

## Plugins

Cinder comes with seven plugins. They all start switched off, and you turn
them on in **Settings → Cinder → Plugins**.

| Plugin | What it does |
|---|---|
| **Invisible Typing** | Others don't see "… is typing" when you type. |
| **Show Hidden Channels** | Lists the channels of a server that you aren't allowed to view. You still can't read them, because Discord's servers don't send their messages. |
| **Message Logger** | Keeps messages that are deleted or edited while it's on, and can leave deleted messages in the chat, shown in red. The log stays in memory unless you choose to save it. |
| **Anonymise File Names** | Files you send get a random name of the same length, with the extension kept. |
| **Read All Notifications** | Adds a button next to back and forward that marks every server read in one click. |
| **Relations Manager** | Shows a Windows notification when someone removes you as a friend, even if it happened while Discord was closed. |
| **Custom Sounds** | Replaces Discord's notification sounds and ringtones with built-in sounds or your own mp3 and wav files. |

**Want to write your own?** The [plugin API reference](docs/plugin-api.md)
covers the whole interface and walks through an example plugin,
[Ghost Hour](docs/examples/ghost-hour).

## Themes

Pick a theme in **Settings → Cinder → Themes**. Nine are built in: Ember,
Abyss, Amethyst, Verdant, Neon Dusk, Crimson and Obsidian (dark), and
Rosewater and Sandstone (light). To make your own, use **Create a theme**, or
**Customise** on a built-in theme. You can also drop a `.json` file into
`%LocalAppData%\Cinder\themes`:

```json
{
  "name": "My theme",
  "mode": "dark",
  "palette": { "tint": "#1b1f2a", "accent": "#ff8a3d", "strength": 0.85 },
  "colors": { "text-link": "#ffb27a" }
}
```

`tint` becomes the main background, and all of Discord's greys follow it.
`accent` replaces Discord's blurple. `colors` sets single tokens by the names
Discord's own themes use. [More in the theme docs](docs/how-it-works.md#cinder-settings).

## How it works

Byte-pattern signatures break with every Phoenix build, so Cinder uses
**structural locators** instead. It resolves each hook at runtime from things
that rarely change: string literals, panic-location paths, type names, tables
and the call graph. A locator must resolve to **exactly one** place, and any
ambiguity counts as a miss, never a guess. Results are cached per Discord
build.

The full technical write-up, covering every hook and how to repair Cinder
after a Discord update, is in **[docs/how-it-works.md](docs/how-it-works.md)**.

<details>
<summary><b>Project layout</b></summary>

| Crate | Kind | Role |
|-------|------|------|
| [`cinder-locator`](crates/cinder-locator) | lib | PE parsing (on disk **and** live-mapped), string and xref scanning with `iced-x86`, `.pdata` unwind walk to function starts. |
| [`cinder-analyze`](crates/cinder-analyze) | bin | Offline tool for a Phoenix exe: sections, strings, xrefs, disassembly, panic records and call paths. **This is how locators are written, and how Cinder is repaired after a Discord update.** |
| [`cinder-launcher`](crates/cinder-launcher) | bin | Finds Phoenix, starts it suspended, injects `cinder_core.dll` with `QueueUserAPC(LoadLibraryW)` and resumes it. Updates itself first and installs bundled plugins. |
| [`cinder-core`](crates/cinder-core) | cdylib | The injected payload: themes, the settings section and pages, the plugin runtime, and the hooks that plugins can switch on. |
| [`cinder-plugin-api`](crates/cinder-plugin-api) | lib | The plugin interface ([`wit/plugin.wit`](crates/cinder-plugin-api/wit/plugin.wit)). |

The bundled plugins live in [`plugins/`](plugins), and each one builds on its
own for WebAssembly.

</details>

## Building from source

**You need** a recent stable Rust toolchain (MSVC host) with the
`x86_64-pc-windows-msvc` target, the MSVC build tools and Windows SDK, and for
plugins the `wasm32-wasip2` target (`rustup target add wasm32-wasip2`).

```powershell
# Build Cinder
cargo build --release

# Lint and test
cargo clippy --workspace --all-targets
cargo test --workspace

# Test against a real Phoenix build (read-only)
$env:CINDER_PHOENIX_EXE = "$env:LOCALAPPDATA\Discord\phoenix-<version>\Discord.exe"
cargo test -p cinder-core -- --ignored

# Build a plugin
cd plugins\message-logger
cargo build --release --target wasm32-wasip2
```

The launcher and `cinder_core.dll` end up in `target\release`.
[`packaging/make-package.ps1`](packaging/make-package.ps1) builds a
release zip with the plugins included.

## Contributing

Cinder is open source, and **contributions are very welcome**: bug reports,
fixes, new plugins, themes, docs, or help repairing a locator after a Discord
update.

- 🐛 **Found a bug?** [Open an issue](https://github.com/Cinder-Client/CinderClient/issues/new).
  Include your Discord build and the relevant lines from
  `%LocalAppData%\Cinder\logs\cinder-core.log`.
- 💡 **Have an idea?** Open an issue or bring it to the [Discord server](https://discord.gg/y2WJh4XTsK).
- 🔧 **Sending code?** Fork the repo, make your change on a branch, and open a
  pull request. Make sure `cargo clippy` and `cargo test` pass.

Every change must follow these rules, which are enforced in code and in review:

- **No hardcoded offsets.** Everything is resolved at runtime by locators.
- **Never log or send** auth tokens, message contents or `Authorization`
  headers.
- **Never write into Discord's install folder**, and never commit Discord
  binaries.
- **Fail safe.** A locator miss, a panic or an unexpected payload turns off
  only that feature, and Discord keeps its normal behaviour.

## Community

Come say hi, get help, or share your themes and plugins:

<a href="https://discord.gg/y2WJh4XTsK"><img alt="Join the Cinder Discord" src="https://img.shields.io/badge/Join%20the%20Cinder%20Discord-5865F2?style=for-the-badge&logo=discord&logoColor=white"></a>

## Disclaimer

> [!WARNING]
> Using a client mod may break Discord's Terms of Service, and accounts can be
> actioned for it. Use Cinder at your own risk, and consider trying it on a
> second account first.

Cinder is an independent project, not affiliated with or endorsed by Discord.
It changes only your own client, on your own machine. Automating accounts or
tampering with other users' clients is out of scope and unwelcome.

## License

Cinder is free software, licensed under the
**[GNU General Public License v3.0](LICENSE)**. You may use, study, share and
change it. If you distribute a modified version, you must publish its source
under the same license.

<div align="center">
<br>
<a href="https://cinderclient.xyz"><img src=".github/assets/logo-256.png" width="64" alt="Cinder logo"></a>
<br>
<sub>Made with 🔥 by the Cinder contributors</sub>
</div>

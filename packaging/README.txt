CINDER
A client mod for Discord's new desktop app (Windows 10/11, 64-bit)
=====================================================================

Cinder adds themes and plugins to Discord's new desktop app, a bit like
Vencord did for the old one.

READ THIS FIRST
---------------
* Client mods break Discord's Terms of Service. Using one is at your own
  risk, and accounts can be actioned for it. If you want to be safe, try it
  on a second account first.
* Cinder only works with Discord's NEW desktop app. If your Discord
  settings have a "Phoenix" entry in the sidebar, you have it.
* Discord updates itself. After an update some Cinder features may stop
  working until Cinder is updated. When that happens, the feature simply
  switches itself off; Discord keeps working normally.
* Cinder updates itself: each time the launcher starts it checks
  cinderclient.xyz and downloads a newer version if there is one. The
  downloaded files live in %LocalAppData%\Cinder\bin. Your plugins, themes
  and settings are kept. To skip the check, start it with --no-update.
* Windows may warn you the first time you open cinder-launcher.exe, because
  it isn't signed. Click "More info", then "Run anyway". Some antivirus
  programs flag tools that load code into other programs; that's what
  Cinder does (into Discord only).


INSTALL
-------
1. Unzip this folder anywhere you like, for example on your Desktop or in
   Documents. Don't put it inside Discord's own folder.
2. Double-click cinder-launcher.exe. A small Cinder window shows what it's
   doing, then Discord starts with Cinder in it.
   If Discord is already running (also in the tray), the launcher closes
   it and starts it again with Cinder.
3. Cinder's pages are in Discord's settings, in the Cinder section, or
   press Ctrl+Shift+Comma for Cinder's own window.

From now on, start Discord with cinder-launcher.exe whenever you want
Cinder. Tip: right-click cinder-launcher.exe > Send to > Desktop (create
shortcut). Starting Discord the normal way gives you plain Discord.


USING IT
--------
Open Discord's settings (the gear next to your name). The sidebar has a
new "Cinder" section:

* Themes - pick one and Discord recolours right away. Nine are built in;
  light ones turn Discord light even if it's set to dark.
  Make your own with "Create a theme": pick a background and an accent
  colour, watch Discord change as you go, give it a name and save it.
  "Customise" on a built-in theme starts from its colours, "Edit" changes
  one of yours. Themes are saved in %LocalAppData%\Cinder\themes.
* Plugins - switch plugins on and off. They start within a few seconds.

You can also press Ctrl+Shift+Comma (the comma key, next to M) in Discord
to open Cinder's own window with the same pages.


INCLUDED PLUGINS (all start switched off)
-----------------------------------------
* Invisible Typing - others don't see "... is typing" when you type.

* Show Hidden Channels - lists the channels of a server you aren't allowed
  to see, with a lock icon. Discord doesn't send their names or messages,
  so they show as "No Access" and can't be read.

* Message Logger - keeps messages that other people delete or edit while
  it's on. Click "Configure" on its card in the Plugins page, then
  "View message log" ("Save log to file" puts a copy in Downloads).
  - Deleted messages also stay in the chat, with their text in red. You
    can turn that off on the plugin's page.
  - Messages YOU delete are deleted normally.
  - To get rid of a red message: delete it like any message (if you're
    allowed to), or click "Remove" next to it in the log ("Clear log"
    removes them all).
  - It only sees messages that arrived while it was on.
  - Privacy: the log is kept in memory and is gone when Discord closes,
    unless you switch on "Save log to disk". Nothing is ever
    sent anywhere.


* Anonymise File Names - files you send get a random name (letters and
  digits, same length, extension kept), so names like
  "Screenshot of my desktop.png" don't give anything away.
  While it's on, an eye button next to the gift/GIF/sticker/emoji buttons
  of the message box turns it off and on (blue crossed eye = random names).


* Read All Notifications - a bell button at the top left, next to
  the back and forward arrows: one click marks every server read.


* Relations Manager - a Windows notification with their avatar when
  someone removes you from their friend list, also when it happened
  while Discord was closed (you find out at the next start). Click it
  to open their profile. Your own unfriends and blocks don't count.
  Its page lists everyone who removed you and can send a test
  notification. Your friend list is kept in %LocalAppData%\Cinder\relations
  (names and ids only) and never sent anywhere.


* Custom Sounds - pick your own sound for new messages, mentions, the
  incoming call ringtone, the outgoing call, joining and leaving voice,
  mute, deafen, streams and more. Choose from built-in sounds made for
  Cinder, or import your own mp3 or wav files (up to 15 MB) on the
  plugin's page; the play button previews each one. Imported files are
  kept in %LocalAppData%\Cinder\sounds. Most changes play right away; if
  Discord still plays its old sound, restart Discord.


* Spotify Controls - a Spotify player above your user panel: cover, song,
  seek bar, shuffle, previous, play/pause, next and repeat. Click the
  cover or the song to open Spotify. It shows while the Spotify desktop
  app is open (not the website) and needs no login. The arrow at its
  top right folds it down to the seek bar and back. "Only show the
  controls on hover" is on the plugin's page.


* Call Timer - how long you've been in a voice channel or call, at the
  top left while you're in one. If you switch it on during a call, it
  starts with the next one you join.
* Friend Alerts - a Windows notification when a friend comes online or
  joins a voice channel in one of your servers. Asks before it looks.


TROUBLESHOOTING
---------------
* "Discord ... is still running": the launcher couldn't close Discord.
  Quit it yourself (right-click the Discord icon in the taskbar tray,
  bottom-right near the clock, > "Quit Discord") and try again.

* Discord opened the OLD version: after a few crashes in a row Discord
  switches back to its old app. Switch to the new app again in Discord's
  own settings, quit Discord fully, and start it with cinder-launcher.exe.

* The Cinder section is missing from Discord's settings: press
  Ctrl+Shift+Comma, go to About, and check the switches under
  "Inside Discord". If Discord closed unexpectedly while they were on,
  Cinder turns them off as a precaution; turn them back on and restart.

* Something else: Cinder writes a log you can send to whoever gave you
  Cinder: %LocalAppData%\Cinder\logs\cinder-core.log
  (paste that path into the File Explorer address bar). It never contains
  your password, token or messages.


UNINSTALL
---------
1. Quit Discord and start it the normal way from now on.
2. Delete this folder.
3. To remove Cinder's settings, themes, plugins and logs too, delete the
   folder %LocalAppData%\Cinder


Cinder is free and open source (GPL-3.0, see the LICENSE file).
It is not made by or affiliated with Discord.

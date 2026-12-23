# Glint

**By [neilmartinmolina](https://github.com/neilmartinmolina)** · [MIT License](LICENSE) · Windows 11

A light launcher for Windows 11 that puts **Dungaw** (web) and **Pane** (files) first.
When it starts it takes over the screen with its own dock, in place of the Windows taskbar.
One ~500 KB exe, native Win32 (no web view), a few MB of memory.

> Working name. "Glint" may clash with Microsoft's Viva Glint; check before a public release.

## Install

Download `Glint-Setup.exe` from [Releases](https://github.com/neilmartinmolina/glint/releases)
and run it. Setup installs Glint just for you (no admin) into `%LOCALAPPDATA%\Programs\Glint`,
adds it to the Start menu (and the desktop if you like), starts it at sign-in, and lists it in
Settings › Apps › Installed apps, where you can uninstall it. Your settings stay in
`%APPDATA%\Glint`. Once installed, Glint is a regular Windows app: it has its own name and icon
in notifications, `glint` works in Win+R, and Installed apps shows the version it updated to.
Only one Glint runs at a time, and the newest wins. Updating keeps the version before as a
fallback: if a new version crashes while starting (or twice in ten minutes), Glint goes back to it
until a newer one arrives or you choose Try again in Settings › About.

## What it does (v0.5.10)

- **The dock:** a centered bar at the bottom, Mac style. Settings › Dock look sets its width, the
  space around its icons, magnify on hover, smooth resizing and how the clock stacks:
  - **Windows logo:** Glint's start menu (the search box, opening upward). Right-click for
    Windows' own Start menu, settings, switching back to the Windows taskbar, or quitting.
  - **Apps:** pinned apps (Dungaw and Pane to start with) and every open app, with their icons.
    A dot means open, the amber bar means in front. Click to bring forward, click again to
    minimize, click with several windows to cycle. Middle-click opens a new one.
    Right-click: its recent files, Keep in dock / Remove from dock, Don't show in dock, Open new
    window, Close. **Scroll** over an open app to change just its volume. An app asking for
    attention gets an amber ring until you open it. Apps are grouped like on the Windows taskbar:
    each Chrome or Edge web app gets its own icon, and Steam-style helper windows count as the app.
    **Drag** icons to rearrange; drag an open app among your kept apps to keep it; drag a kept app
    up off the dock to remove it.
  - **Now playing (right side):** cover, song and artist from any app that reports to Windows
    (Spotify, Dungaw, YouTube in any browser…), with previous / play-pause / next, tinted with
    the cover's colour. Click the cover to bring the player forward.
  - **^:** a popup with other apps' tray icons (click and right-click work as on the taskbar).
  - **Wi-Fi, sound and battery (next to ^):** live icons in their own pill. Click for **quick
    settings**, modelled on Windows 11's: Wi-Fi and Bluetooth on and off (`>` for the network
    list or Bluetooth devices), airplane mode, energy saver, accessibility (Magnifier, Narrator,
    colour filters, sticky keys) and live captions; brightness and volume sliders (`>` after the
    volume picks your speakers or headphones); battery and a
    Windows Settings gear at the bottom. Scroll on the pill to change the volume. Turn the pill off
    in Settings › Dock to have them inside ^ as tiles instead.
  - **Clock:** opens a calendar with the time (scroll or use the arrows to change month; click the
    month to jump back to today).
  - **Gets out of the way:** maximized windows stop just above the dock; it slides down out of
    sight only for full-screen apps (games, full-screen video, F11 browsers) and back up when you
    leave them.
- **Desktop widgets:** clock & calendar (the time, the date and the week ahead), weather (now and
  four days, from Open-Meteo, for the city set in Settings › Weather), system (CPU, memory, disk,
  network) and now playing (cover and controls). They sit on the wallpaper behind every window;
  drag them anywhere and Glint remembers where.
- **Start transition:** when Glint starts (or updates), all windows minimize, and other widget apps
  (Windows Widgets, Rainmeter) close since Glint has its own. Both can be turned off in
  Settings › General. Glint doesn't open Dungaw or Pane by itself; Ctrl+Alt+A arranges them.
- **Takeover:** while Glint runs, the Windows taskbar and desktop icons are hidden, and apps'
  tray icons come to Glint's dock (they're passed on to Windows too, so nothing is lost on quit). Ctrl+Alt+B switches between Glint's dock
  and the Windows taskbar. Quitting Glint always gives the Windows taskbar back.

- **Startup apps (Settings › Startup):** Windows' startup list with On / Later / Off per app.
  "Later" means Glint opens the app itself a little after sign-in (Settings sets how long), one at
  a time, instead of Windows starting everything at once.
- **Background apps (Settings › Background apps):** programs running with no window and the memory
  they use. End one now, or mark it "End when unused" to have Glint close it after it has gone a
  while without a window. Nothing is ended unless you chose it.
- **Arrange (Ctrl+Alt+A):** opens Pane and Dungaw and places them side by side (or one of them full
  screen, per Settings › Windows).
- **Search box (Ctrl+Space):** type to find:
  - **apps:** everything in the Start menu, Store apps included. Matches by start of name, any word, initials (`vsc`) or letters in order (`pwsh`).
  - **folders and files:** type a path (`C:\`, `~\Downloads`, `%APPDATA%`). Folders open in Pane. Press **Tab** to complete.
  - **web addresses:** `github.com` opens in Dungaw.
  - **anything else:** searched on the web in Dungaw.
  - With the box empty, you get Dungaw, Pane and "Arrange" right away.
- **Power:** type lock, sign out, restart or shut down in search.
- **Win+E and folders → Pane:** turn on Pane's own switch (Pane → About → Default file manager).
- **Links → Dungaw:** tray menu → "Make Dungaw my default browser…", then choose Dungaw for HTTP/HTTPS.

## Keys

| Keys | Does |
|---|---|
| Windows key | Glint's start menu (Win+E, Win+L etc. still work; `windows_key = windows` to turn off) |
| Ctrl+Space | Open or close search |
| ↑ ↓, Enter | Pick a result |
| Tab | Complete a path or name |
| Esc | Close search |
| Ctrl+Backspace | Delete the last word |
| Ctrl+Alt+A | Re-open and re-arrange Pane and Dungaw |
| Ctrl+Alt+B | Switch between Glint's dock and the Windows taskbar |
| Ctrl+Alt+Shift+R | Emergency: give Windows its taskbar back and close Glint, even if Glint is stuck |

## Settings

Right-click the start button (or the tray icon) → **Settings…** (type in its search box to find
any setting): General, Dock (size, auto-hide,
what's playing), Windows (startup layout, Pane's share, gap), Apps, Search engine, Shortcuts
(click one and press the new keys), About (What's new, the welcome tour, the settings file, the log).

Everything is saved in `%APPDATA%\Glint\glint.ini` (commented; edits there apply within a couple of
seconds too). Problems are listed in `%APPDATA%\Glint\glint.log`.

The first start shows a short welcome tour; after each update, a What's new page.

Glint looks for Dungaw in `%LOCALAPPDATA%\DungawBrowser\current\Dungaw.exe` and Pane in
`%LOCALAPPDATA%\Programs\Pane\pane.exe` (where their installers put them). Set `dungaw =` or
`pane =` to a path if yours are elsewhere.

`fast_startup = true` removes Windows' ~10 second delay before startup apps run after sign-in,
so Glint (and your other startup apps) come up sooner. Setting it back to false undoes it.

## Updating

Glint checks [Releases](https://github.com/neilmartinmolina/glint/releases) once every morning
and once every evening (turn it off in Settings › Updates). When there's a newer version it
downloads the release's `Glint-Setup.exe` in the background and checks its SHA-256 against the
one GitHub lists for it. Then a card above the dock asks: **Restart now** (Glint swaps itself and
restarts in a few seconds) or **Next launch** (it installs the next time Glint starts, before
anything shows). The tray menu and Settings › Updates offer the restart until then. Only published
releases count: pushes to the repo don't update anyone.

By hand: drop a new build next to `Glint.exe` named `Glint.new.exe`. The running Glint notices within a
few seconds, swaps itself out and restarts; no need to quit it first.

## Build

Needs stable Rust with the MSVC toolchain and Visual Studio Build Tools (C++ workload), same as Pane.

```
cargo build --release
```

The exe is `target\release\glint.exe`.

## Layout

| File | What's in it |
|---|---|
| `src/main.rs` | Tray icon, hotkeys, start-up, placing windows on time |
| `src/dock.rs` | The dock: start button, apps, now playing, status, sliding, hover labels |
| `src/tray.rs` | Hosting other apps' tray icons, and the ^ popup |
| `src/status.rs` | Volume, network, battery, clock and calendar readings |
| `src/flyouts.rs` | The Wi-Fi, sound, battery and calendar panels |
| `src/wifi.rs` | Wi-Fi networks: current, nearby, connect, disconnect |
| `src/widgets.rs` | The desktop widgets |
| `src/weather.rs` | Weather from Open-Meteo (Windows' own HTTP) |
| `src/sysinfo.rs` | CPU, memory, disk and network readings |
| `src/procs.rs` | Closing other widget apps at start |
| `src/keys.rs` | The Windows key opening Glint's start menu (its own thread) |
| `src/panels.rs` | Settings, the welcome tour and What's new |
| `src/media.rs` | What's playing (Windows media sessions) and cover images |
| `src/icons.rs` | App icons and drawing helpers |
| `src/gfx.rs` | Smooth (anti-aliased) shapes via GDI+, and Windows 11 font picks |
| `src/search.rs` | The search box window and its results |
| `src/apps.rs` | The installed-apps list (shell:AppsFolder) |
| `src/layout.rs` | Finding windows, placing Dungaw and Pane, hiding Windows' taskbar and icons |
| `src/config.rs` | Reading `glint.ini` |
| `src/text.rs` | Matching, address and path detection, quoting (no Windows calls; tested anywhere) |
| `src/util.rs` | Wide strings, log, registry, launching |

## Known limits in v0.2

- The dock is on the main screen only; other screens keep no taskbar while Glint runs.
- The Windows key still opens Windows' own Start menu.
- Search results show names, not icons yet.

## License

MIT, see [LICENSE](LICENSE). Copyright (c) 2026 neilmartinmolina.

Glint works alongside [Dungaw](https://www.dungaw.co) and Pane. Weather data comes from
[Open-Meteo](https://open-meteo.com) (CC BY 4.0).

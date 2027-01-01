# Changelog

## 0.5.13

- Quick settings: each slider on an output's page sits in its own card (the output, then each app). The scroll wheel changes only the card it's over, and does nothing between cards; on the main page it changes brightness or volume only over their rows.
- A bubble over the knob shows the level (0–100) while you drag or scroll, then fades, as Windows does.
- The output page resizes to fit as apps start and stop playing (it could cut the last app off).
- The Play on arrow draws with the icon font.

## 0.5.12

- The search shortcut (Ctrl+Space) is left to the app in front when it's full screen (Windows reports a full-screen game, video or presentation, or the window covers its whole screen), or when it's a game filling most of its screen, windowed or not: games are recognised by their engine's window (Minecraft Java's GLFW and LWJGL, SDL, Unity, Unreal, Source, GameMaker and others) or by name (Minecraft for Windows). Maximized everyday apps like a browser still get Glint's search. Settings › Search › Leave the shortcut to games turns it off (`search_leave_games`).

## 0.5.11

- Quick settings › Sound output: each speaker or headset has a page (its `>`) with its own volume and mute, "Make default", and every app playing on it with its own volume slider, mute (click its icon), a live level bar and the scroll wheel. Apps playing now come first. The page reads levels ten times a second only while it's open; everything runs on the audio worker, and slider drags send only their latest value.
- Play on: send an app's sound to another output (or back to the default) from its row. This uses the same interface as Windows' own volume mixer settings, which Microsoft hasn't documented; if a Windows update changes it, only Play on stops working.
- Menus have submenus, nested as deep as needed: they open after a short hover or with → / Enter, ← or Esc closes one level, there's a grace period for moving diagonally into an open submenu, and they flip sides at the screen's edge and stay above the dock.
- Start button right-click: Task Manager, Terminal, Settings, File Explorer, System tools › (Device Manager, Disk Management, Event Viewer), Run, Shut down or sign out › (Lock, Sign out, Sleep, Restart, Shut down), Desktop, and Glint › (settings, Windows Start menu, Windows taskbar, Quit).
- App right-click: Recent › and, with several windows, Windows › to pick one by title.
- Clock right-click: Calendar, Notification centre, Quick settings, Clock layout ›, Do not disturb ›, Adjust date and time.
- Dock: start, ^, the status icons and the clock act on press instead of release. Animations (slide, resize, magnify, the ^, Settings scrolling) are paced by the screen's refresh instead of a 15.6 ms timer and stop when nothing moves. The dock keeps its drawing buffer between paints and copies only what changed. Tooltips, menus and other apps' popups no longer trigger a dock refresh; focus moving between listed apps just repaints. Window previews appear sooner.
- Wi-Fi: scanning, listing, connecting, disconnecting, joining and forgetting run on their own worker thread, in quick settings and the Wi-Fi panel alike, so a busy adapter can't freeze Glint (the cause of the two 9-second hangs in the 0.5.10 log).
- Git bundles are kept out of the repo.

## 0.5.10

- Settings › Startup: everything that starts when you sign in, with On / Later / Off. Switching works the way Task Manager does (nothing is deleted, and both always agree). "Later" is Glint's own: Windows doesn't start the app, Glint does, a little after sign-in and one app at a time, so the desktop comes up faster. Apps installed for every user need an administrator, so their button opens Windows' startup page.
- Settings › Background apps: programs running with no window, each with the helpers it started and the memory they use. "End now" closes one (its windows are asked to close first; only what's left a few seconds later is ended). "End when unused" closes it once it has gone the chosen number of minutes without a window. Glint never ends anything you haven't chosen, and never lists Windows' own processes or security software.
- Apps in the dock are matched the way the Windows taskbar does: a window that names its app (Chrome and Edge web apps, Store apps) gets its own icon, names come from the Start menu, and apps that move to a new version folder on every update (Discord-style) stay pinned. Right-click an open app and choose "Don't show in dock" to keep it out (Settings › Dock › Hidden apps brings it back).
- Scroll over an open app in the dock to change only that app's volume.
- Right-click an app for its recent files, like a taskbar jump list.
- Quick settings: the arrow at the end of the volume slider opens Sound output, to pick your speakers or headphones (and the volume mixer).
- The music part of the dock takes its colour from the album cover (Settings › Dock › Colour from the album).
- Settings has a search box that finds any setting, typos and all ("taskbar" finds the dock).
- Ctrl+Alt+Shift+R gives Windows its taskbar back and closes Glint, even when Glint isn't responding (Glint's guard process holds the key).
- Glint follows Windows' "Animation effects" setting: with it off, magnify, smooth resizing and Settings' scrolling are instant.
- Glint hands memory back while a game or video is full screen.
- An app that flashes for attention right as it opens keeps its amber ring.
- Pinning Steam (and other apps whose window comes from a helper, like Epic's web helper) now pins the app itself, not `steamwebhelper.exe`; old helper pins are repaired automatically.
- A bigger, roomier dock: 34 px icons with space all around them (15 px by default), more room
  side to side, bolder icons for Wi-Fi, sound, battery and the media controls, and a clock that
  stacks the time over the date. ^, the status pill and the clock sit together without
  separators. New Settings › Dock look: width (compact, comfortable, wide), space around icons
  (4–24 px), magnify on hover, smooth resizing, and the clock (time on top, date on top, or one
  line).
- Wi-Fi, volume and battery in the dock (and in quick settings) are drawn as smooth shapes
  instead of font icons, and show the live state: Wi-Fi signal bars, one speaker wave per 25% of
  volume (a cross when muted), and the battery's charge: green with a lightning bolt while
  plugged in, amber with energy saver on, red when low. Each icon is centred in its spot and has its own label: the network and signal,
  the volume, or the battery.
- Quick settings' `>` on Wi-Fi and Bluetooth open pages inside the panel, each with an on/off
  switch and a refresh button. Wi-Fi: click a network to connect, click the connected one to
  disconnect; a new secured network asks for its password right in its row (Glint saves a
  profile and connects; if it doesn't connect, the profile is forgotten so it can be retried).
  Bluetooth: paired devices on top, new devices found nearby below; click a paired headset or
  speaker to connect or disconnect it (through the Bluetooth audio driver, as Windows'
  Settings does), or a new device to pair it. The Wi-Fi tile shows the live signal. Quick
  settings opens centred over the Wi-Fi, sound and battery icons.
- The brightness slider sets the brightness (WMI wanted its timeout as a signed number; DDC/CI is
  tried too when WMI refuses).
- The clock is easier to read: a bigger, bolder time and a brighter date.
- A new look for Glint's settings: a bigger window you can resize, a sidebar with Glint's star,
  its version and an icon for each section, a subtitle under each section's title, and each
  section's rows together in one rounded card with hover highlights. Toggles slide, choices are
  segmented controls, and long sections scroll smoothly under a fixed header with an overlay
  scrollbar. Only the rows in view are drawn, and timers run only while something moves.
- Magnify on hover: icons grow as the pointer passes over them, Mac style.
- Smooth resizing: the dock animates its width as apps open and close, new icons grow in, and a
  dropped icon glides into its slot.
- Glint's right-click menus (the dock, its start button and Glint's tray icon) are Glint's own
  now: dark, rounded, and always above the dock instead of behind it.
- Maximized windows are resized to fit when the dock's height changes (Windows doesn't do this
  by itself).

- Wi-Fi, sound and battery move out of the ^ popup into their own pill between ^ and the clock
  (Settings › Dock, on by default; off puts them back in ^). Click it for quick settings, modelled
  on Windows 11's: Wi-Fi and Bluetooth tiles (toggle on the left, `>` on the right for the network
  list or Bluetooth settings), airplane mode (turns every radio off and remembers which were on),
  energy saver, accessibility (Magnifier, Narrator, colour filters, sticky keys) and live
  captions; a brightness slider (laptop screens through WMI, external monitors through DDC/CI;
  hidden when neither works) and a volume slider with mute and the volume mixer; the battery and a
  Windows Settings gear at the bottom. Esc, clicking outside or clicking the pill closes it.
  Scrolling on the pill changes the volume.
- Dragging dock icons to rearrange them is instant: the dock draws the new order on release, and
  saving it no longer reloads every setting. Every change Glint makes itself (Settings toggles,
  widget positions, pinned apps) now applies just that setting; edits by hand in `glint.ini`
  still reload the file.
- Icons switch to Phosphor (MIT), embedded in the exe as two small fonts (35 KB). Wi-Fi, volume
  and battery levels and the start button are glyphs now too.
- Glint does next to nothing while nothing changes: volume, output device, network and battery
  arrive as Windows' change notices instead of a 2-second poll; full-screen apps are noticed by
  watching only the app in front, on its own thread; the dock's window list follows window events
  (a 30-second check stays as a safety net) and caches each window's app ID; widgets repaint
  only what changed (the clock once a minute, stats every 2.5 s, media when the song changes) and
  pause while a maximized or full-screen window covers the desktop; the ^ popup repaints on tray
  changes instead of a timer; each paint shares one GDI+ surface. `glint.log` gets a memory and
  CPU line each minute for the first ten minutes, then hourly.
- An app flashing its window for attention gets an amber ring in the dock until you open it.
- A full-screen window that's minimized, hidden or on another desktop no longer keeps the dock
  away.

## 0.5.9

- Updates download by themselves: when the morning or evening check finds a new version, Glint
  fetches and verifies it in the background, then asks in a card above the dock: Restart now, or
  Next launch (it installs the next time Glint starts, before anything shows). It doesn't ask
  over a game or full-screen video. The tray menu and Settings › Updates offer the restart too.
- Task Manager lists Glint under Apps (with its name and icon), not Background processes:
  Glint now has a regular, invisible app window. Ending it there quits Glint properly.

## 0.5.8

- One Glint at a time, and the newest wins: starting a newer version takes over from an older one
  that's running; an older or the same version just opens the running one's search.
- Fallback: installing or updating keeps the version it replaces as `Glint.prev.exe`. If the new
  version crashes while starting, or twice in ten minutes, the earlier one takes over and the
  updater doesn't offer the crashing version again; Settings › About has Try again. A one-off
  crash later on just restarts Glint.
- Releases carry only `Glint-Setup.exe`; updates download it and check it against the SHA-256
  GitHub lists for it.

## 0.5.7

- Window previews: hover an open app in the dock for a live picture of each of its windows; click
  one to switch to it, × or middle-click to close it (Settings › Dock).
- The dock's ^ turns over to point down while its popup or panels are open, and back when they
  close.
- Greeting: when Glint starts, the start menu opens with "Get Started" in the box and your recents
  below (Settings › General). Recents are what you opened from the start menu plus Windows' recent
  files; clear them in Settings › Search.
- Glint as an app: its own app identity for its windows, notifications and Start menu shortcut,
  `glint` in Win+R, and Installed apps shows the version it updated to. A copy that isn't
  installed offers Install in Settings › About.
- The installer is now just `Glint-Setup.exe`.

## 0.5.6

- Glint Setup (`Glint-0.5.6-setup.exe`): installs for the current user into
  `%LOCALAPPDATA%\Programs\Glint` with Start menu and optional desktop shortcuts, start at sign-in,
  and an Installed apps entry that uninstalls it (settings are kept).
- Updates: checks GitHub Releases every morning and evening, offers new versions in a
  notification, the tray menu and Settings › Updates; downloads, verifies the SHA-256 and swaps
  itself in.
- The ^ popup stays open while a tray app's right-click menu is up (it closes after you pick
  an item, as the taskbar does).
- A tiny guard process brings the Windows taskbar, desktop icons and work area back if Glint
  crashes, is ended, or stops responding for 10 seconds, and logs why.
- Fixed a crash at startup when a widget had empty text to draw (Windows read from an invalid
  address). Calls into other apps' windows no longer wait on them, so a frozen app can't freeze
  Glint, and a crash or freeze now writes where it happened to the log.
- Weather now shares the same small HTTPS helper as the updater.

## 0.5.5
- The dock stays up for maximized windows (browsers, file managers), which now stop just above it.
- It slides away only for full-screen apps: games, and full-screen video or F11 browsers.

## 0.5.3
- Ownership and licensing: MIT LICENSE, author and repository in Cargo.toml, copyright headers in
  every source file, name/version/copyright in Glint.exe's Windows file details, and a GitHub
  link in Settings › About.

## 0.5.2
- Smooth (anti-aliased) drawing everywhere: corners, pills, toggles, circles, the Wi-Fi icon,
  weather pictures and album covers.
- Windows 11 fonts: Segoe UI Variable for text, Segoe Fluent Icons for symbols.

## 0.5.1
- Closes Windows Widgets and Rainmeter when Glint starts (it has its own widgets).
- Minimizes all windows on every start, after updates too.
- No longer opens Dungaw and Pane by itself; Arrange (Ctrl+Alt+A) still does.

## 0.5
- Desktop widgets: clock & calendar, weather (Open-Meteo), system stats, now playing. Draggable;
  positions remembered.
- Other windows minimize when Glint starts.
- Icons in search results.

## 0.4.5.6
- Ctrl+Space is caught ahead of other apps.
- More padding inside the dock.
- Live Wi-Fi signal icon; refresh in the Wi-Fi panel; back buttons on the system panels.
- Scroll on the sound tile to change the volume.

## 0.4.5
- Wi-Fi, sound and battery moved into the ^ popup.
- Glint's own Wi-Fi, sound, battery and calendar panels above the dock.

## 0.4
- Settings window, welcome tour, What's new after updates.
- Drag to rearrange dock icons.
- Windows key no longer lags over maximized apps.

## 0.3
- Tray icons and status (Wi-Fi, volume, battery, clock) in the dock.
- The dock slides away for maximized apps.

## 0.2
- The dock: start button, pinned and open apps, now playing. Takeover of the Windows taskbar.
- Windows key opens Glint's start menu. Self-updating builds.

## 0.1
- Tray app with search (apps, folders, web), Dungaw + Pane layout, start at sign-in.

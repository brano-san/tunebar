# tunebar

Lightweight Windows 11 taskbar media widget in Rust: cover art, track info and playback controls, ~7 MB RAM, single ~330 KB exe.

Inspired by [FluentFlyout](https://github.com/unchihugo/FluentFlyout) — the taskbar widget recreated without .NET/WPF.

## Features

- Shows the current media session (any app using Windows media controls): cover, title, artist
- Previous / play-pause / next buttons, pause overlay on the cover
- Click opens the player window, mouse wheel changes system volume
- Right-click menu: switch media session, open player, exit
- Follows light/dark theme and DPI, survives Explorer restarts
- Hides itself when nothing is playing
- Idle CPU usage is near zero: redraws only on changes and during animations

## Build

Requires the Rust MSVC toolchain and the Windows SDK (`rc.exe`).

```
cargo build --release
```

The binary is `target/release/tunebar.exe`. To start it with Windows, add it to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

## License

GPL-3.0. Icon and parts of the widget logic come from FluentFlyout.

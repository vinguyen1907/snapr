# snapr

A lightweight macOS screenshot tool written in Rust. It lives in the menu bar (no Dock icon). Press `Cmd+Shift+S` anywhere, drag to select a screen region, annotate it with a few basic tools, then copy it with `Ctrl+C` or save it as PNG/JPG. It uses native AppKit through `objc2` and CPU-only rendering (`tiny-skia`): no webview, no GPU.

> Status: `snapr-core` is unit tested. The macOS GUI paths (hotkey, overlay, editor, clipboard, dialogs, launch at login) have **not yet been exercised on a real run**. See [docs/manual-test-checklist.md](docs/manual-test-checklist.md).

## Miniapps on the notch

Hover over (or click) the notch to open the panel; move away to close it. On a Mac without a notch it is a thin bar at the top centre of the primary display.

- **Drop box**: drag files onto the notch to hold them, then drag one tile, or "All", into another app. It keeps references: the original stays where it is, dragging out copies, and the list is empty after a restart. Double-click opens a file. Screenshots you save are added automatically. Only files are accepted, not text or images dragged straight from a web page.
- **Clipboard** (`Ctrl+Cmd+V`): opens from any app with the keyboard ready: Up/Down to choose, Return to paste into the text input you were in, Esc (or the hotkey again) to close. Outside a text input, Return only copies. Pasting needs snapr allowed in System Settings > Privacy & Security > Accessibility (macOS asks the first time; until then Return only copies). With an ad-hoc signature, allow it again after a rebuild. Change it with `clipboard_hotkey`. Holds the last 50 copied texts, images and files, in memory only. Click to copy again, drag into an app, or pin. Items that password managers mark as concealed are skipped. If macOS blocks reading, allow snapr in System Settings > Privacy & Security > Paste from Other Apps.
- **Timer**: 5/15/25/45 minutes or a repeating Pomodoro (25/5). The countdown shows beside the notch.
- **Monitor**: CPU load over the last minute (hover the chart for a value) and per core, memory, GPU, chip temperature (hottest sensor), network, disk and battery. Needs no admin rights. Temperatures come from an undocumented macOS interface and may be missing on some Macs.
- **Capture**: the camera button starts a region capture, same as the hotkey.

Set `notch = false` or `clipboard_history = false` in the config to turn these off.

Debug builds have two development helpers: `snapr render-notch <dir>` writes every panel state to PNG, and `snapr notch-selftest` drives the real view with synthetic clicks and drops.

## Build and run

```
cargo build --release -p snapr-macos
target/release/snapr
```

Requires macOS 14 or later (uses ScreenCaptureKit).

### Package as an app

```
scripts/package-macos.sh
```

This builds the release binary and creates, in `dist/` (git-ignored): `snapr.app` (bundle id `com.snapr.app`, menu bar only, macOS 14+), `snapr-<version>-<arch>.zip` and `snapr-<version>-<arch>.dmg`. Drag `snapr.app` to `/Applications` to install. Running it as an app (instead of from a terminal) makes Screen Recording permission belong to snapr itself rather than to your terminal.

- **Signing.** By default the app is signed ad-hoc (`-`), which is enough to run on the Mac that built it. On another Mac, Gatekeeper rejects an ad-hoc app downloaded from the internet: right-click the app and choose Open, or run `xattr -dr com.apple.quarantine /Applications/snapr.app`. With an ad-hoc signature, macOS may ask for Screen Recording permission again after you rebuild.
- **Distribution to others.** Needs an Apple Developer ID: `SIGN_IDENTITY="Developer ID Application: Name (TEAMID)" scripts/package-macos.sh` (hardened runtime is enabled for non-ad-hoc identities), then notarize and staple: `xcrun notarytool submit dist/snapr-<version>-<arch>.zip --keychain-profile <profile> --wait` and `xcrun stapler staple dist/snapr.app`.
- **Intel + Apple Silicon.** `rustup target add x86_64-apple-darwin`, then `UNIVERSAL=1 scripts/package-macos.sh` (the script never installs targets itself).
- **CLI.** The executable inside the bundle is `snapr.app/Contents/MacOS/snapr`; to use `snapr capture` from a terminal, link it: `ln -s /Applications/snapr.app/Contents/MacOS/snapr /usr/local/bin/snapr`.
- **Launch at login** registers the path of the running executable, so it points inside `snapr.app` once you run the installed app; set it up (or reload the config) from `/Applications`, not from `dist/`.

### Screen Recording permission

On the first capture macOS asks for Screen Recording access, and snapr opens System Settings > Privacy & Security > Screen Recording. Enable snapr (or the terminal you started it from), then restart snapr; the first capture after granting may need a restart.

> Known deviation from the design spec (§7): instead of an alert with a button, permission guidance is a notification, and System Settings opens at Screen Recording automatically. The app may need a restart after granting. All snapr messages (permission, save failures, hotkey taken, saved path) are notifications sent through `osascript`, so they appear as coming from Script Editor; if Script Editor notifications are not allowed (System Settings > Notifications > Script Editor), they are silent.

## Usage

Run `snapr`, press `Cmd+Shift+S`, drag a region. Hold `Space` while dragging to move the region. `Esc` or right-click cancels; a region smaller than 3×3 px counts as cancel. While selecting, the hotkey is ignored. While the editor is open, a hotkey that is also an editor shortcut runs that shortcut (the default `Cmd+Shift+S` is Save As); any other hotkey is ignored.

Menu bar items: Capture, Open Config, Reload Config, Quit.

### Editor tools

| Tool | Key | Notes |
|---|---|---|
| Arrow | `A` | drag start to end |
| Rectangle | `R` | `Shift` = square |
| Ellipse | `E` | `Shift` = circle |
| Pen | `P` | freehand |
| Highlight | `H` | thick, semi-transparent |
| Text | `T` | click to place; `Enter` = newline; `Esc` or click outside commits |
| Blur/Pixelate | `B` | drag a region; pixelate by default |
| Select | `V` | select and move shapes; `Delete` removes |

### Shortcuts

| Action | Shortcut |
|---|---|
| Copy to clipboard and close | `Ctrl+C` (also `Cmd+C`) |
| Quick save PNG to `save_dir` and close | `Cmd+S` (`snapr-YYYY-MM-DD-HH.MM.SS.png`) |
| Save As (PNG/JPG dialog) | `Cmd+Shift+S` in editor, or toolbar button |
| Undo / Redo | `Cmd+Z` / `Cmd+Shift+Z` |
| Cancel and close (while typing text, the first Esc commits the text) | `Esc` |

### CLI

`snapr capture` triggers a capture in the running instance (useful for binding in other tools). It prints "snapr is not running" and exits 1 if no instance is running. Starting a second `snapr` reports "snapr is already running".

## Configuration

`~/.config/snapr/config.toml`, read at startup and on Reload Config. Missing file gives defaults; an invalid value gives the default for that key (plus a notification); a wrong-typed value or broken TOML falls back to ALL defaults (and leaves launch-at-login unchanged). Set `SNAPR_CONFIG` to use another path.

Hotkey format: modifiers `cmd`|`shift`|`ctrl`|`alt` joined by `+`, then one single-character key (a-z, 0-9), e.g. `cmd+shift+s`; at least one of `cmd`/`ctrl`/`alt` is required. `default_stroke` is clamped to 1..=64 (with a notification).

```toml
hotkey = "cmd+shift+s"
save_dir = "~/Desktop"
default_color = "#FF3B30"
default_stroke = 3
launch_at_login = false
```

### Launch at login

`launch_at_login = true` writes a user LaunchAgent, `~/Library/LaunchAgents/com.snapr.app.plist` (`RunAtLoad`, and `KeepAlive` with `SuccessfulExit = false` so it restarts only after a crash, not after Quit). `false` removes it. It is applied at startup and on Reload Config. If the config file cannot be read or parsed, the existing LaunchAgent is left unchanged.

## Measurements

Measured on 2026-11-22, macOS 26.7.3, arm64:

- Release binary `target/release/snapr`: 1,768,448 bytes (1.69 MB), under the 8 MB flag threshold. Profile: `opt-level = "z"`, `lto`, `codegen-units = 1`, `strip`, `panic = "abort"`.
- Idle RSS (30 s after launch, no capture): 47,008 / 47,008 / 46,976 KB (about 46 MB). This is above the spec's 10 to 20 MB estimate (a measurement target, not a guarantee); not yet investigated.
- RSS after a capture-then-copy cycle: not measured (needs the GUI); it is a checklist item.

## Architecture

Cargo workspace with a hard boundary between portable logic and OS code.

- `snapr-core/`: pure Rust, no OS dependencies, unit tested. Shape model, undo/redo, editor controller, `tiny-skia` renderer (the same function draws the editor view and the export), pixelate/blur, PNG/JPG encoding, TOML config, the app state machine (Idle, Capturing, Selecting, Editing) and the `Platform` trait.
- `snapr-macos/`: the `snapr` binary. All `objc2`/FFI code: Carbon hotkey, ScreenCaptureKit capture, overlay, editor window and toolbar, clipboard, save dialog, menu bar, notifications (via `osascript`), permission check, `snapr capture` IPC over a Unix socket at `$TMPDIR/snapr.sock`, LaunchAgent handling.

Shapes are stored in point coordinates and rendered at the display scale, so exports are at native Retina resolution. When idle there are no windows or image buffers.

## Future Linux port (not in scope now)

`snapr-core` has no OS dependencies and all OS access goes through `Platform`, so a `snapr-linux` crate could implement it. On Wayland there is no generic global hotkey API: use the GlobalShortcuts portal where available, otherwise bind `snapr capture` in system settings. Capture would go through `xdg-desktop-portal`, region selection through a fullscreen window, and the tray through StatusNotifierItem.

## Testing

`cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. For the real-Mac pass, follow [docs/manual-test-checklist.md](docs/manual-test-checklist.md).

Design spec: `docs/superpowers/specs/2026-11-22-snapr-design.md`.

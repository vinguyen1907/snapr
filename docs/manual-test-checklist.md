# snapr manual test checklist

No GUI path of `snapr-macos` has been exercised on a real run yet (all earlier work was build + unit tests + clippy). Every item below is unticked and waiting for a human on a real Mac. Build first: `cargo build --release -p snapr-macos`, then run `target/release/snapr`.

If something goes wrong with a stuck overlay: the overlay cancels itself after 30 s of no activity; `Esc` or right-click also cancels; `pkill -x snapr` as a last resort.

## Smoke test (5 minutes)

- [ ] 1. Start `target/release/snapr`: a menu bar icon appears, no Dock icon, no window.
- [ ] 2. Press Cmd+Shift+S with Screen Recording not yet granted: a notification appears and System Settings opens on Privacy > Screen Recording; no overlay shows. Grant permission, then quit and restart snapr. If permission is already granted, skip to 3 (or remove snapr in System Settings > Privacy & Security > Screen Recording and relaunch to test the flow).
- [ ] 3. With another app focused, press Cmd+Shift+S: the display under the cursor freezes and dims about 40 %, cursor is a crosshair.
- [ ] 4. Drag-select a region: it shows at full brightness with a thin white border and a `W × H` pixel label; on mouse up the editor appears exactly over the region with no shift or blur, toolbar below it.
- [ ] 5. Press `a` and drag an arrow, press `r` and drag a rectangle: both draw in the selected color; Cmd+Z removes the last one, Cmd+Shift+Z brings it back.
- [ ] 6. Press `t`, click in the region, switch to the macOS Vietnamese Telex input source and type `Tiếng Việt` (do not type a trailing space): diacritics compose live.
- [ ] 7. Press Ctrl+C right after the last letter: the editor closes.
- [ ] 8. Paste (Cmd+V) into Preview (File > New from Clipboard) and into Notes: the annotated image appears, sharp on Retina, and shows `Việt` exactly once.
- [ ] 9. Capture again, press Cmd+S: a PNG `snapr-YYYY-MM-DD-HH.MM.SS.png` appears on the Desktop, a notification shows the path, the editor closes.
- [ ] 10. Capture again, press Esc during selection, then again and press Esc in the editor: both cancel cleanly, focus returns to the previous app, and Cmd+Shift+S works again.

## Notch

- [ ] Hover the notch: the panel opens smoothly and lines up with the hardware notch; moving away closes it. Crossing it quickly does not open it.
- [ ] Typing continues in the frontmost app while the panel is open and after clicking in it.
- [ ] Drag two files from Finder onto the notch: it opens, highlights, and holds both; the originals stay in place.
- [ ] Drag one tile, then "All", to Finder, Slack and a browser upload field: files are copied, never moved.
- [ ] Copy text, an image and a file: all three appear in Clipboard. Click one and paste it. Drag an image row into Slack.
- [ ] While typing in another app press Ctrl+Cmd+V: Clipboard opens with the first row selected. Down, Return: the item is pasted into that app without clicking (try Notes, a browser field, Slack, a terminal). With a file selected in Finder, Return only copies. Without Accessibility permission, Return copies and macOS asks for it once. Esc, the hotkey again, and clicking elsewhere all close it and typing continues in the app.
- [ ] Copy a password from a password manager: it does not appear.
- [ ] Start a 5 minute timer and close the panel: the countdown shows beside the notch without covering menu bar items you need. At zero: sound and notification.
- [ ] Open Monitor for a minute: CPU and memory roughly match Activity Monitor, hovering the chart shows past values, the panel opens without a stutter.
- [ ] Click the camera button: the capture overlay appears without the panel in it. After Copy, Save or Esc the notch is still there; after Save the file is in the Drop box.
- [ ] Unplug and replug an external display, close the lid with one attached, and open a fullscreen app: the notch panel is in the right place.
- [ ] Set `notch = false`, Reload Config: the panel disappears; set it back: it returns.

## Permission and startup

- [ ] Before anything else: Script Editor notifications are allowed (System Settings > Notifications > Script Editor). ALL snapr messages (permission, save failure, hotkey taken, saved path) are delivered via `osascript` and are silent otherwise.
- [ ] Permission flow (first run, Screen Recording not granted): press the hotkey; no overlay appears, System Settings opens at Privacy & Security > Screen Recording, and a notification mentions restarting snapr.
- [ ] First run without Screen Recording permission, Cmd+Shift+S: system prompt and/or snapr notification, System Settings opens on Privacy > Screen Recording, no overlay.
- [ ] After granting permission: capture works (restart snapr if the first capture still fails).
- [ ] Start a second `snapr` while one is running: prints "snapr is already running" and exits; only one icon in the menu bar.
- [ ] Config with a hotkey already taken by another app: notification and menu bar warning state; fix `hotkey` in config, Reload Config, warning clears.
- [ ] Missing config file: app starts with defaults. Invalid `default_color`: starts, notification, default red color used.
- [ ] Menu bar "Open Config" creates/opens `~/.config/snapr/config.toml`; "Reload Config" applies a changed `save_dir`, `default_color`, `default_stroke`, `hotkey`; "Quit" exits.
- [ ] `snapr capture` in a terminal while snapr runs triggers a capture; with snapr not running it prints "snapr is not running" and exits 1.

## Overlay and selection

- [ ] Hold Space mid-drag: the region moves without resizing; release Space: resizing continues.
- [ ] Right-click, and separately Esc: the overlay disappears completely, focus returns to the previous app, hotkey works again.
- [ ] Leave a capture untouched for 30 s: it cancels by itself (stderr shows `selection idle for 30s, cancelling`).
- [ ] Click without drag, or drag smaller than 3x3 px: treated as cancel, no editor.
- [ ] Reverse drag (end up/left of start): region is normalised, label and bright area follow the cursor.
- [ ] Drag past the display edge: region is clamped to the display.
- [ ] `W × H` label shows pixel size (twice the point size on Retina) and stays on screen near edges and corners.
- [ ] The overlay covers the menu bar too, and also appears over a fullscreen app's Space.
- [ ] Press the hotkey while selecting: ignored, nothing breaks.
- [ ] Capture with the cursor parked at the very top row of a secondary display (move it up until it stops): that display is captured, not the main one.
- [ ] After a Copy (Ctrl+C) closes the editor, a SECOND capture shows the overlay immediately (the app unhides itself).

## Editor placement and tools

- [ ] Region in the middle of the screen: editor sits exactly over it, no gray flash, pixels 1:1 on Retina and non-Retina, toolbar 8 pt below.
- [ ] Region near the bottom edge: toolbar goes above; nearly the full screen: toolbar inside at the bottom; at left/right edges: toolbar clamped on screen.
- [ ] Selection ending just above (or at) the Dock: the toolbar is never under the Dock and every button is clickable.
- [ ] Selection that includes the menu bar strip: the editor is fully visible over the menu bar (no visual jump) and you can draw on that part.
- [ ] Full-screen selection on a Retina display: drag-drawing (pen, rectangle, moving a shape) feels smooth.
- [ ] Typing works immediately without clicking (press `r` and drag).
- [ ] Each tool via toolbar and via keys `a r e p h t b v`: Shift+drag makes a square/circle with Rect/Ellipse; Highlight is translucent; Blur pixelates only the base image.
- [ ] Active tool, color and stroke are highlighted in the toolbar, and update on key presses as well as clicks; tooltips show key letters.
- [ ] Each of the 6 colors and the 3 strokes (3/5/8) applies to the next shape.
- [ ] Select (V): click a shape for a dashed outline, drag to move it (original not drawn while dragging), Delete removes it, Cmd+Z / Cmd+Shift+Z and Undo/Redo buttons work.
- [ ] Degenerate input: click without drag, a single-point pen stroke, and empty text add no shape and no undo entry.
- [ ] Idle CPU is about 0 % with the editor open and the mouse still.

## Text and Vietnamese input

- [ ] Telex: type `Tiếng Việt ơ ư đ`: diacritics compose live and commit correctly; the candidate/underline UI shows near the text.
- [ ] VNI source: same text composes correctly.
- [ ] With Telex, type `Tiếng Việt` then immediately press Cmd+S, Ctrl+C, switch tools, click elsewhere, right-click, or Esc twice: committed text contains `Việt` exactly once.
- [ ] With Telex, click elsewhere while composing: the old word does not appear in the new text box.
- [ ] Backspace while typing plain text deletes the last character; with EVKey/OpenKey typing `tieengs` gives `tiếng`.
- [ ] Return adds a newline; first Esc commits text and keeps the editor open; second Esc closes it.
- [ ] While editing text, plain letters do not switch tools; Cmd+Z still works.
- [ ] An emoji in text renders (a placeholder box is acceptable) and never crashes.

## Copy, Save, Save As

- [ ] Ctrl+C and Cmd+C: editor closes; paste into Preview (File > New from Clipboard), Notes and Slack: image is annotated and full Retina resolution.
- [ ] Cmd+S: quick-saves to `save_dir` with name `snapr-YYYY-MM-DD-HH.MM.SS.png`, shows a notification, closes. Pressing Cmd+S twice quickly saves only once.
- [ ] Two quick saves within the same second (separate captures): the second file gets a `-1` suffix, nothing is overwritten.
- [ ] `save_dir = "~/Desktop"` (tilde) expands correctly.
- [ ] `save_dir` missing or unwritable (e.g. `/nonexistent`): a notification gives the reason and the editor stays open; Save As still works.
- [ ] Cmd+Shift+S in the editor opens the Save As panel (the default capture hotkey is forwarded to the editor), and the toolbar Save As button opens it too.
- [ ] Save As (Cmd+Shift+S in the editor, or toolbar button): panel appears above the editor, opens in `save_dir`, name prefilled; save as `.png` and as `.jpg` and verify with `file <path>`; a name without extension becomes `.png`.
- [ ] Cancel in the Save As panel leaves the editor open and usable (keys work).
- [ ] While the Save As panel is open, press the capture hotkey: nothing crashes.
- [ ] After any close, focus returns to the previous app and the hotkey works again, showing overlay and editor that receive keys.

## Displays

- [ ] Multi-monitor: a capture with the cursor on the secondary display freezes only that display; the editor appears over the right region on it.
- [ ] Secondary display with negative origin (left of or above the primary) and a different scale factor: frozen image is not shifted or flipped, colors look right, bright region tracks the drag, exported pixels match the selected area.
- [ ] Retina and non-Retina displays: exported image has native pixel dimensions (check with Preview Tools > Show Inspector) and looks identical to the editor.

## Launch at login

- [ ] `launch_at_login = true` then Reload Config: `~/Library/LaunchAgents/com.snapr.app.plist` exists; `plutil -lint` passes; `KeepAlive` is `SuccessfulExit = false`.
- [ ] Menu Quit does not respawn the app. Log out and in: snapr starts.
- [ ] `launch_at_login = false` then Reload Config: plist is removed.
- [ ] Broken config (unparseable TOML) then Reload Config: an existing plist is left unchanged and a notification says so.
- [ ] Startup with `launch_at_login = false` and no plist: no file is created.

## Memory

Measure with `ps -o rss= -p $(pgrep -x snapr)` (KB) and with `footprint $(pgrep -x snapr)` (`phys_footprint`, which is what Activity Monitor's Memory column shows; RSS alone also counts shared pages).

- [ ] Idle RSS after 30 s (the README records 47 MB measured without a capture; target in the spec was 10 to 20 MB): note the number.
- [ ] Do 5 full capture-then-Ctrl+C cycles, wait 10 s, run the `ps` command again: RSS returns to within about 5 MB of idle.
- [ ] Same after 5 capture-then-Esc cycles.
- [ ] `footprint $(pgrep -x snapr)`: note `phys_footprint` idle and again after one capture-then-Ctrl+C cycle.

## Known limitations / things to watch

These are known and deferred; note them but do not count them as new failures.

- Holding Space while dragging can push the region off the display edge, after which it shrinks as it is clamped.
- Notifications come from `osascript` (no app bundle), so they appear as coming from Script Editor.
- Permission guidance is a notification plus System Settings opening automatically, not an alert with a button (a documented deviation from spec §7).
- The first capture after granting Screen Recording may fail until snapr is restarted.
- Dragging a shape on a very large Retina region may feel heavy, since each mouse move re-renders the whole image at native resolution.
- Backspace removes one character, not a whole grapheme cluster. The text composition has no underline, and the IME candidate window anchors at the text origin, not at the caret.
- While the Save As panel is open the editor does not redraw, so it may show the screen behind it until the panel closes.
- Capture blocks for up to 5 s if the system is slow to return the screenshot. The snapr menu bar icon is also left out of screenshots.
- A wrong-typed config value (e.g. `default_stroke = "thick"`) makes the whole file fall back to defaults instead of just that key.
- A Reload Config pressed while a capture or editor is open may be dropped.
- A stale `$TMPDIR/snapr.sock` and `snapr.sock.lock` remain after quit; this is harmless.
- `launch_at_login = true` registers the path of whichever binary is running, even `target/debug/snapr`.

## Result

| Date | macOS version | Tester | Pass/Fail | Notes |
|---|---|---|---|---|
|  |  |  |  |  |

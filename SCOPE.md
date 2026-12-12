# Tetronome: Scope and Build Plan

Companion to `README.md`, which is the design spec. This file says what gets built, in what order, how each step is checked, and where the risk is.

## Product in one paragraph

A desktop metronome with no window chrome. It runs at whole-second intervals from 1 to 10 s and fires three cues together: an audible click, gamepad rumble, and a cos-eased needle. All three are driven by one sample counter in the audio callback. It targets Linux, Windows and macOS on Rust plus SDL3. It is meant for long unattended sessions (physical therapy, meditation, breathing, slow practice, game timing), so drift and robustness matter more than features.

## Workspace layout

| Crate | Role | Depends on SDL? |
|---|---|---|
| `crates/tetronome-core` | Clock math, click synthesis, tick-counter formatting. Pure and unit-tested. Later also needle/arc geometry and settings model. | No |
| `crates/tetronome` | SDL3 shell: audio engine, (later) window, rendering, rumble, hotkeys. Binaries `tetronome` (the app) and `tetronome-probe` (Phase 1 drift harness). | Yes |

Everything that can be expressed as arithmetic lives in `core`, where it is tested without hardware. The SDL crate stays thin.

## Phases, deliverables, and how each is verified

| Phase | Deliverable | Verification | Size |
|---|---|---|---|
| 0 Scaffolding | Cargo workspace, SDL3 linked, CI matrix for Linux/Windows/macOS (vendored SDL on CI) | `cargo build` + `cargo test` green locally; CI config present | S |
| 1 Headless clock | `Clock` (derived ticks, deferred interval change, rate rebase preserving tick and phase), SDL audio engine, `tetronome-probe` logging tick time vs monotonic clock to CSV with drift summary | Unit tests for clock math; **overnight run (8 h+) with flat residual**; unplug-headphones test shows counter and phase survive | M |
| 2 Audio cue | Enveloped pre-rendered click, alternating gain with identical attack, interval 1–10, start/stop, session counter | Listening test; counter formatter tests | S |
| 3 Haptics | Gamepad detect, test-rumble button, directional L/R strikes, per-motor gain, offset presets, calibration screen with jitter readout | Real pads: Xbox (ERM), DualSense (LRA), one cheap pad; BT vs USB | L |
| 4 Needle and arc | Window, AA subpixel needle, arccos-spaced graduations, interval-scaled arc, phase-sampled trail, cs readout, crossed-out controller icon | Visual check at 1 s and 10 s on 60/144 Hz; no stair-stepping at 10 s | L |
| 5 Window behaviour | Chromeless, context menu, hover X, hit-test drag, click/drag separation, lock, per-pixel alpha, click-through overlay, modifier gating, sleep inhibit | Manual matrix on KDE Wayland, X11, Windows, macOS | L |
| 6 Hotkeys | Configurable modifier, hold-Esc quit, per-platform global hooks, Wayland portal with explicit fallback, off by default | Per-platform manual tests; Wayland fallback message shown | M–L |
| 7 Accessibility | Luminance-first palette, greyscale check, contrast halos, reduced motion, cue toggles, keyboard reachability | Desaturated screenshot test; keyboard-only walkthrough | M |
| 8 First-run card | Shortcut docs, permission flow with live status, Enter-only Proceed, overrides, menu re-entry | Fresh-profile launch on each OS | M |
| 9 Packaging | AppImage/Flatpak (`--device=input`) + udev guidance, Windows installer, macOS sign + notarize | Install on clean machines | M |
| 10+ Steam Controller | hidraw pulse-train haptics | Deferred | L |

## Status (2026-10-21)

| Phase | State |
|---|---|
| 0 | Done. CI config written but not run yet. |
| 1 | Built. Short probe runs are flat (23 µs RMS residual, 5.5 ppm skew). **The overnight run and the unplug test are still pending.** |
| 2 | Done: click, alternating strikes, interval 1–10, start/stop, session counter. |
| 3 | Mostly done: detection, test rumble, directional strikes, motor gains, presets, scheduler, terminal calibration console with jitter readout. Rumble confirmed working on a Steam Controller. Left: the graphical calibration screen (needs Phase 5 UI), and testing ERM/LRA presets on real Xbox, DualSense and cheap pads. |
| 4 | Done: AA needle, arccos graduations, interval-scaled arc, phase trail, centisecond readout, counter, crossed-out controller. Subpixel motion is checked on the GPU renderer by `tetronome-snapshot`. Still to judge by eye: whether the trail earns its place (open question). |
| 5 | Built and running on KDE Wayland and X11 (via XWayland): no title bar; per-pixel alpha (0/20/40/60%, needle and chrome stay opaque); in-window context menu (right-click, Menu key, Shift+F10, full keyboard nav, Quit last); hover close X; top-strip drag grip via hit test; board click/drag separation (board drag moves the window off Wayland); lock; pointer/move cursors; screensaver and idle-sleep inhibit while running; settings persisted. **Overlay mode**: click-through on Linux via the platform input region, a grip handle stays interactive; always-on-top works on X11 but not Wayland (the app says so). **Not yet:** Windows/macOS click-through (they get always-on-top only, and say so); global modifier gating (moves to Phase 6, where global input lives). Clicking through and dragging have not been tested by hand yet. |
| 6 | Built: configurable modifier (Shift, Ctrl+Shift gaming preset, Ctrl, Alt), modifier+hold Esc 3 s quits with an on-board progress bar (release cancels), Global keys toggle, off by default with an anti-cheat explanation. Backends: X11 polls `XQueryKeymap`, Windows polls `GetAsyncKeyState`, macOS polls `CGEventSourceKeyState` behind Input Monitoring. All of these read keys and never grab them, so keys still reach the game. Wayland binds the quit shortcut through the desktop portal (GlobalShortcuts v2, press/release signals). The compositor owns that combo, and a held modifier can't be seen, so the overlay handle stays. Focused-only hold-to-quit works with global keys off. **Tested:** X11 backend starts and reports its mode. **Not tested:** the portal flow (it shows a KDE approval dialog, so it's left for the user), any real key hold, Windows/macOS (compile-checked only). |
| 7 | Built:<br>• **Contrast is a test.** WCAG ratios are checked for every meaningful pair: text 4.5:1 and graphics 3:1, running and stopped, on menu and notice panels, and with outlines over a white backdrop at maximum transparency. Contrast depends only on luminance, so passing is the automated form of the README's "desaturate and confirm it reads". `tetronome-snapshot` also writes a `-grey` copy of every render plus over-white composites.<br>• **Outlines.** Text and icons got them (needle and marks had them already).<br>• **Shape, not shade.** The haptics state is shape-coded (plain / × badge / slash) at full contrast, because dimming could not keep 3:1 when stopped. Menu focus is a bar as well as a lighter row.<br>• **Toggles.** Reduce motion turns off the trail. The needle has its own toggle, and the app warns when all cues are off.<br>• **Menu.** It now has a Settings page; a test walks it by keyboard alone and reaches every action exactly once.<br>**Not done:** following the desktop's own reduced-motion setting; screen-reader support (not in the README). |
| 8+ | Not started. |

Additional decisions made while building:

- **Rumble scheduling.** A haptics thread recomputes each deadline from the audio cursor, so it never keeps its own time. The cursor includes the strike just rendered, because with a short haptic offset the rumble fires after the audio hand-off.
- **Needle timing.** The needle is drawn at the audio position that will be heard when the frame is seen: now + visual offset − audio offset. Swing length, and with it the arc, comes from the strike positions, so an interval change visibly takes effect at the boundary.
- **Haptics toggle.** It's in the menu, on the `H` key, and saved. The corner icon shows the state by brightness: bright when on, dim when off, and crossed out when no pad is attached.
- **Click-through needs a real input region.** `SDL_SetWindowShape` multiplies visible alpha by the shape, so it cannot express "visible but click-through". Linux sets the region directly: on Wayland with `wl_surface_set_input_region` through a private event queue, on X11 with the Shape extension's `ShapeInput`. Both libraries are loaded at runtime.
- **Getting back from overlay mode.** Wayland exposes no global modifier state, so overlay mode keeps a small handle (bottom left) interactive: drag it to move, right-click it for the menu. This is the fallback everywhere; the README's held modifier comes in Phase 6 where it is possible.
- **Dragging.** On Wayland only the compositor can move a window, and only from a press the hit test marks draggable, which the app never sees. So the top strip is the grip and the board stays the start/stop target.
- **Visual offset seed.** It starts at 16 ms. Nudge it with `v+`/`v-` until the needle hits the extreme as you hear the click.

## Decisions taken while scoping (beyond the README)

1. **The clock owns run state.** `Clock` holds the sample position, interval, pending interval, and an optional *run anchor* (sample position plus tick index at which the current run or interval segment began). Tick indices and phase are always computed from position minus anchor, never incremented. A mid-run interval change re-anchors at the next boundary. A rate change re-anchors so the time until the next strike is preserved.
2. **The session tick index is monotonic across stop/start.** Stop records how many ticks have fired; start anchors a new run there. The displayed counter is `fired - reset_base`, so "reset counter" never touches the clock.
3. **Strike side is per-run parity.** The first strike after start is always the left (loud) strike.
4. **Rate changes are handled inside the audio callback.** Each callback checks the stream's device-side rate. When it changes (for example on a default-device migration), the callback switches the stream's input rate to match, re-renders the click, and rebases the clock. SDL would otherwise resample, which keeps time correct anyway, so this is about matching the README's "re-derive at native rate" rule, not about correctness.
5. **Sample position means frames supplied to SDL.** SDL3 does not expose a hardware sample position. Frames handed to the stream are the clock. If the device underruns, our timeline shifts against wall time but every cue shifts with it. That shift is exactly what the probe detects.

## Risks, ranked

1. **Haptic latency calibration (Phase 3).** The latency can't be measured, and the UX alone decides whether sync feels right. Mitigation: presets plus the feel-based calibration screen; prototype early on real pads.
2. **Global hotkeys on Wayland (Phase 6).** Portal support is uneven. Mitigation: explicit degraded mode, off by default.
3. **Click-through plus transparency on each compositor (Phase 5).** Mitigation: `SDL_SetWindowHitTest` plus per-pixel alpha; test KDE/GNOME/wlroots early.
4. **Audio buffer size default.** Open question; Phase 1 probe output on real hardware feeds this.
5. **macOS rumble coverage and notarization.** Accepted weak spot; crossed-out icon fallback.

## Environment notes

- The README names a CachyOS desktop as the dev machine. Work so far has happened on a SteamOS box inside an Arch **distrobox named `tetronome-dev`** (Rust stable, SDL3 from Arch repos). Run builds with `distrobox enter tetronome-dev -- cargo build`.
- Phase 3 rumble work should still move to the CachyOS desktop or run outside Steam: under Steam, Steam Input grabs the evdev node.
- Build and test: `distrobox enter tetronome-dev -- cargo test`. SDL loads its backends at runtime, so the container also needs `libpipewire libpulse` (audio) and `wayland libxkbcommon libdecor mesa vulkan-radeon libx11 libxcursor libxrandr libxi libxss` (window).
- Settings: `~/.config/tetronome/settings.conf` (XDG), `%APPDATA%\Tetronome`, `~/Library/Application Support/Tetronome`. Set `XDG_CONFIG_HOME` to test without touching yours.
- App: `cargo run --release -- [--headless] [INTERVAL]`. Use the window (click, Space, keys 1–0) or the terminal commands (`?` lists them). `--capture SECS PATH` saves the app's own frame.
- Board snapshots and the subpixel motion check: `cargo run --release --bin tetronome-snapshot -- OUT_DIR [SCALE]`.
- Phase 1 probe: `cargo run --release --bin tetronome-probe -- --interval 1 [--mute] [--duration S]`. It writes a CSV and exits 0 when the run is flat, 2 when it is not.
- CI (`.github/workflows/ci.yml`) builds SDL from source on Linux, Windows and macOS. It has not been run yet.
- Overnight probe runs: wrap them in `systemd-inhibit` so the machine does not suspend mid-run (sleep inhibition in the app itself is Phase 5).

## Open questions carried from the README

Project name; default audio buffer size; trail versus graduated arc; exact arc angle range; scroll-wheel interval binding. None of these block Phases 0 to 2.

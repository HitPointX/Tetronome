# Metronome (working title)

A precision multi-cue metronome. Three synchronized output channels (visual, audible, haptic) driven from a single sample-accurate clock, with fixed whole-second intervals from 1 to 10 seconds.

Built for general-purpose timing: physical therapy, meditation, breathing exercises, slow-tempo music practice, and tracking precise seconds in games that demand it.

Cross platform from day one. Windows, Linux, and macOS are all first-class targets. Linux is simply the first build environment.

---

## Table of Contents

1. [Design Principles](#design-principles)
2. [Core Architecture: The Clock](#core-architecture-the-clock)
3. [Cue 1: Audio](#cue-1-audio)
4. [Cue 2: Haptics](#cue-2-haptics)
5. [Cue 3: Visual](#cue-3-visual)
6. [Tick Counter](#tick-counter)
7. [Window and Interaction Model](#window-and-interaction-model)
8. [First Run Card](#first-run-card)
9. [Accessibility](#accessibility)
10. [Platform Matrix and Known Landmines](#platform-matrix-and-known-landmines)
11. [Tech Stack](#tech-stack)
12. [Roadmap](#roadmap)
13. [Non-Goals](#non-goals)
14. [Open Questions](#open-questions)

---

## Design Principles

These are the non-negotiables that everything else derives from.

**One clock, three consumers.** Audio, haptics, and video never keep their own time. All three derive from a single sample counter. Any cue that maintains its own timer will drift, and drift over a multi-hour session is the failure mode this project exists to avoid.

**Perceptual alignment, not zero latency.** Audio, display, and USB are three pipelines with three different fixed delays. Zero latency across all three is physically impossible. What is achievable is aligned *perception*, via per-path offset compensation.

**Integer seconds only, permanently.** Intervals are 1 through 10 whole seconds. No fractional values, no BPM mode, ever. This is an architectural decision, not a UI limitation, and it is what makes the clock exact.

**No chrome.** No title bar, no menu bar, no persistent buttons. Everything lives in a right-click context menu or on the board itself.

**Accessibility is not a later phase.** Redundant multi-modal cueing, luminance-first design, and reduced-motion support are built in from the start.

---

## Core Architecture: The Clock

### Exact integer scheduling

```
samples_per_tick = interval_seconds * device_sample_rate
```

Because intervals are restricted to whole seconds, this is always an exact integer at any sane device rate. 1 second at 48000 Hz is 48000 samples. 7 seconds at 44100 Hz is 308700 samples. There is no remainder, so there is nothing to accumulate, so there is no drift. The hard part of the problem is solved by arithmetic rather than by engineering.

For contrast, a BPM-based metronome at 130 BPM needs 22153.846 samples per beat, which requires an error accumulator and a permanent fight against rounding. We do not have that problem and will never have it.

### The audio callback is the master clock

Count samples, never milliseconds. Never use `sleep()` loops or GUI frame timers to drive scheduling. The audio device's sample position is the single source of truth.

### Derive the tick number, never increment it

```
tick = sample_position / samples_per_tick
```

Do not run `count++` inside the audio callback. A single dropped buffer or a device reset (headphone unplug, PipeWire reroute, Bluetooth reconnect) will permanently desync an incremented counter from the needle with no way to detect it. A derived value self-heals.

A u64 sample counter at 48 kHz overflows in roughly 12 million years, so overflow is a non-issue.

### Never hardcode the sample rate

Read the actual device rate at runtime. macOS devices commonly run 44100 Hz, and Bluetooth audio does stranger things. The integer math holds at any rate.

Handle a mid-run device change by re-deriving `samples_per_tick` from the new rate **without resetting the tick counter or the phase**. This is precisely the case where deriving the count from sample position instead of incrementing pays for itself.

### Crystal drift (known and accepted)

A sound card's crystal is not exactly 48000 Hz, typically within plus or minus 50 to 100 ppm. Over a million seconds that is one to two minutes of drift against wall clock time. This does not matter here, because all three cues derive from the same audio clock and therefore stay locked to each other. It would only matter if we ever synced to an external device or a wall clock timestamp, which we do not.

### Three compensation offsets

Each output path gets a tunable offset, exposed on a calibration screen:

| Path | Nature of delay | Typical range |
|------|-----------------|---------------|
| Audio | Device buffer latency, reported by SDL | 5 to 30 ms |
| Haptic | Motor spin-up plus transport latency, unmeasurable | 5 to 70 ms |
| Visual | Compositor and vsync latency | 8 to 25 ms |

Rumble is scheduled to fire *before* the audio click. The needle is drawn at *predicted* audio-time plus display latency.

---

## Cue 1: Audio

- Pre-render the click as a short enveloped burst. Do not synthesize per tick.
- Alternating decibel level distinguishes strikes (downbeat versus upbeat).
- **Attack time matters more than gain for perceived timing.** A 2 ms attack reads as arriving *earlier* than a 10 ms attack at identical dB. If the alternating cue varies only gain, keep attack identical between the two, or the quiet strike will feel late.
- Envelope the sample to avoid DC pop.
- Do gain in float.

---

## Cue 2: Haptics

### Detection

SDL3 abstracts every backend we need: evdev force feedback on Linux, XInput and DirectInput on Windows, GameController framework and hidapi on macOS. **XInput is Windows-only and is not something we call directly.**

`SDL_GetGamepadProperties` with `RUMBLE_BOOLEAN` **lies on some cheap pads**, reporting support that does nothing. Ship a manual "test rumble" button rather than trusting the flag.

When no rumble-capable controller is present, the needle board shows a crossed-out controller icon. The slash is the signal, not a color tint.

### Motor asymmetry

On most pads the left motor is a large weighted ERM (low frequency, heavy) and the right is a small ERM (high frequency, buzzy). They are **not symmetric**. Per-motor gain normalization is required, or the left-strike will land twice as hard as the right purely by accident.

### Directional strikes

Left motor fires on the left needle strike, right motor on the right strike. `SDL_RumbleGamepad(low_freq_left, high_freq_right)`.

### Latency reality

| Motor type | Spin-up to perceptible |
|------------|------------------------|
| ERM (Xbox, most third-party) | 20 to 40 ms |
| LRA (DualSense, Steam Deck) | around 5 ms |
| Bluetooth transport | add 10 to 30 ms |

There is no feedback channel. We can never measure actual motor onset, only estimate it. Ship per-device presets plus a user-facing calibration slider.

### Calibration UX

The offset slider is meaningless without a way to *feel* alignment. Design: user holds the pad, metronome runs, user adjusts until click and buzz land together. This is the screen that makes or breaks the entire sync story, so it deserves real design attention rather than a raw number input.

### Deferred: Steam Controller

Steam Controller and Steam Deck haptics are voice coils driven by pulse trains, which is why they are audible against a physical surface. This is a fundamentally different API (arbitrary waveforms via hidraw, `hid-steam` in-kernel on Linux), not a rumble call. Explicitly phase 2 work.

Note that Steam Input sits between the app and the pad when running under Steam, grabbing the evdev node and presenting a virtual Xbox 360 device. This is why development happens on Arch and not on SteamOS.

---

## Cue 3: Visual

### The needle

- Motion is `cos(pi * phase)`. Real pendulums tick at the **extremes** of travel, where the needle is slowest. A linear sweep reads as wrong immediately.
- Rest position when stopped is **one extreme**, not center. Starting then fires tick 1 immediately at t=0 and the needle begins its sweep from a natural rest position. This also keeps the clock math clean: tick 0 at sample 0, no half-phase offset.
- The needle is always drawn at 100 percent opacity regardless of the window transparency setting.

### Subpixel rendering is mandatory

At a 10 second interval across a roughly 60 degree arc at 144 Hz, the needle moves **0.04 degrees per frame**. Without float positioning and proper antialiasing, it renders identically for twenty or more frames and then jumps. That reads as a hung application with a stutter, which is strictly worse than smooth and slow. This is the single most likely visual bug and it only appears at long intervals.

### The graduated arc

This is the primary readability mechanism at long intervals, and it replaces what a trail alone cannot do.

- Place a mark at each second along the arc. At 10 seconds this converts one dead sweep into nine intermediate legible events. The user reads their position and anticipates the strike at a glance.
- Graduation **density scales with interval**. At 1 second, center and extremes only. At 10 seconds, all ten marks.
- **Spacing is nonlinear.** Because the needle is cos-eased (fast at center, slow at the extremes), evenly spaced marks would not be crossed one second apart. Space them via the inverse mapping: sparse at center, dense toward the extremes. This is the arccos distribution, and visually it reads like an analog VU meter scale, which is a feature.

### Interval scaling

Changing the interval scales the **arc angle and graduation density**, never the bounding box. A window that physically resizes causes layout reflow and eats screen space. A wider sweep in a fixed frame conveys "bigger, slower machine" without anything else moving, and buys a little subpixel headroom as a side effect.

### The trail

- Sample trail history by **phase delta, not frame delta**. A frame-based trail shrinks as motion slows, collapsing to nothing at exactly the interval where it was needed. Phase-based means it spans a fixed fraction of the swing (roughly 8 percent) at every interval, and is framerate independent across 60, 144, and 240 Hz panels.
- Subject to the reduced-motion toggle.

### Interval changes mid-run

Apply at the next tick boundary, never instantly, or the needle teleports mid-swing. Changing the interval does **not** reset the tick counter.

### Numeric readout

- Elapsed time within the current tick, capped at **centiseconds**. Milliseconds and microseconds are unreadable: the panel updates every 6.9 ms at 144 Hz, and human digit tracking tops out around 10 ms. A microsecond readout is six digits of smear.
- Tabular or monospace figures so digit width does not jitter.
- Small corner element, not a headline. Once graduations exist, the needle position *is* the readout.
- Microsecond precision does belong on the **calibration screen**: measured interval, per-tick jitter, and the three offset values. That is the diagnostic surface that proves sync holds over hours.

---

## Tick Counter

**Per-session only.** Not persisted across launches. Reset from the context menu.

Display rules:

- Below 1,000,000: plain integer with separators (`999,999`). This is what users will realistically see; a 24 hour session at 1 second tops out around 86,400.
- Above: three significant figures plus suffix (`1.01M`, `10.1M`, `101M`, `1.01B`).
- **Truncate, do not round.** Rounding displays `1,999,999` as `2.00M`, showing a milestone the user has not reached. Floor is honest.
- Always exactly three significant digits gives **fixed character width**, so the counter never causes layout jitter.
- K/M/B/T covers roughly 31,000 years at 1 second per tick.

The abbreviated path is effectively unreachable with a per-session counter (one million ticks is 11.6 days of continuous running). Keep the formatter as a cheap safety net, but do not build UI around it.

---

## Window and Interaction Model

### No chrome

No title bar, no menu bar, no persistent buttons. All controls live in a right-click context menu, with Quit at the bottom.

A hover-revealed X in the top right closes the app. Because hover reveal is invisible to keyboard and touch users, the context menu Quit is the guaranteed path, and the menu must open via the Menu key or Shift+F10 in addition to right-click.

### Start and stop

- The **entire needle board** is the start/stop target. No play glyph, no button furniture.
- Space also toggles, but **only while focused**. Space is jump in every game ever made and must never be bound globally.
- **Stopped must look different from broken.** Dim and desaturate the board when stopped, full contrast when running. This uses luminance to carry state, consistent with the accessibility palette rules. Add a pointer cursor on hover for discoverability.
- **Separate click from drag.** Only toggle on mouseup if the pointer moved less than a few pixels since mousedown. Without this, every window move stops the metronome.
- **Lock option** in the context menu disables board-click start/stop while leaving the menu live. This protects long unattended sessions (meditation, physical therapy) from an accidental trackpad brush.
- Stop resets the needle phase. The tick counter persists until explicitly reset.

### Transparency

- Up to 60 percent transparency. The needle stays at 100 percent opacity always.
- This requires **per-pixel alpha**, not window opacity. Window level transparency applies one alpha to the entire surface and cannot exempt the needle. Use `SDL_WINDOW_TRANSPARENT` (RGBA framebuffer, compositor composited), then control alpha per draw call.
- Supported everywhere: DWM layered windows on Windows, non-opaque NSWindow on macOS, natively on Wayland, and on X11 with any compositing window manager.

### Overlay and click-through

Click-through is all or nothing at the window level, which means it also passes right-click and mouse-enter events. Left unhandled, overlay mode leaves the user with no context menu and no visible close button. Two mitigations, both required:

1. **Shaped input region.** Only the needle board is hit-testable; transparent margins pass through. `SDL_SetWindowHitTest` handles this cross platform.
2. **Modifier to re-enable interaction.** Holding the modifier makes the window interactive for drag and right-click.

`SDL_SetWindowHitTest` also defines the draggable region, which we need anyway because there is no title bar. One API, both problems.

### Modifiers and hotkeys

- **Hold modifier** re-enables interaction in click-through mode. Default Shift, but **configurable**, because Shift is sprint in nearly every game: a player holding Shift with the cursor over the overlay would have their next click eaten. Offer Ctrl+Shift as a gaming preset.
- **Modifier + hold Esc for 3 seconds** quits, whether or not the app has focus. The hold duration prevents accidental quits.
- The hook **passes the keypress through** rather than swallowing it. Swallowing Esc would break Esc system wide for three seconds. Passing through means the user's game pause menu may flicker while quitting, which is the lesser evil.

### Global hotkey portability (the weakest link)

SDL only delivers input to focused windows. Global hotkeys require per-platform code:

| Platform | Mechanism | Notes |
|----------|-----------|-------|
| Windows | `RegisterHotKey`, or `WH_KEYBOARD_LL` for hold timing | Works |
| macOS | `CGEventTap` | Requires Accessibility permission granted manually |
| Linux (X11) | `XGrabKey` | Works |
| Linux (Wayland) | XDG desktop portal `GlobalShortcuts` | Uneven compositor support, may fail outright |

Core Wayland has no global hotkey protocol by design. **Degrade gracefully:** attempt the portal, fall back to focused-only, and explicitly tell the user which mode they got. A quit shortcut that silently does nothing is worse than no shortcut.

### Anti-cheat consideration

A global keyboard hook combined with an always-on-top overlay drawn over a game is a textbook cheat tool signature. Given that game timing is a stated use case, **ship global hotkeys off by default**, opt-in with a plain explanation. Focused-only mode carries no such risk.

### Sleep and screensaver inhibition

An application designed to run for hours will be DPMS'd or suspended out from under itself. Call `SDL_DisableScreenSaver` and register a systemd idle inhibit on Linux, with equivalents per platform. Decide this now, not after the confusing bug report.

---

## First Run Card

Appears **in place of** the metronome, not as an overlay on top of it. Inherits the window shape, needs no second window, and avoids layering conflicts with transparency.

Proceed reveals the metronome in a **stopped** state.

### Required overrides while showing

- **Force full opacity.** Settings persist, so a second launch at 60 percent transparency over a game would render the card unreadable.
- **Force interactive mode.** If click-through was saved from the previous session, the app would launch click-through and Proceed could not be clicked. This is a hard startup lock, trivially avoided.
- **Proceed is Enter-only, not Space.** If Space activated Proceed, the keyup or a slightly long press lands on the newly revealed metronome and starts it instantly. Require a fresh keydown before Space is armed.

### Not first-run-only

With no menu bar, this card is the only documentation of the interaction modifier and the quit shortcut, and people forget shortcuts they saw once. Add "Shortcuts" to the context menu, re-rendering the same component. One component, two entry points.

### Permission onboarding

This is where the card earns its existence. It is the natural home for:

- macOS Accessibility permission for the global quit hotkey
- Linux `input` group membership or udev rule check for rumble

Firing these blind at launch produces a scary unexplained system prompt before the user knows what the app is. On the card we explain why first, then request, then show live status ("rumble: ready", or "needs permission, here is the one-liner"). This converts the worst first-run experience into the best one.

The card, not the needle board, sets the minimum window dimensions.

---

## Accessibility

The three-cue design is already the strongest accessibility feature here. A colorblind user is served by audio and haptics, a blind user by audio and haptics, a deaf user by visual and haptics. **Make each cue independently toggleable** and this becomes a real accessibility story rather than a checkbox.

### Color vision

**Do not ship multiple palettes.** The common approach (a dropdown of protanopia, deuteranopia, and tritanopia presets) is four palettes to maintain forever, and most users do not know which type they have. Design one palette that survives all of them.

- **Luminance carries everything.** Any two elements differing in lightness are distinguishable under every form of color vision deficiency, including total achromatopsia. Build greyscale first, add hue as decoration.
- **The test:** screenshot, desaturate, confirm it still reads. Ten seconds, beats any simulation tooling.
- **Never let hue be the sole carrier.** Use shape, thickness, position, fill versus outline. The crossed-out controller icon already does this correctly.
- **Avoid red/green entirely.** Connected versus disconnected status is the most common red/green trap in software, and red/green is exactly the axis that protanopia and deuteranopia flatten (roughly 8 percent of men). Use **blue/orange** where a color axis is genuinely needed.

### Contrast over arbitrary backdrops

Transparency breaks the palette guarantee: at 60 percent over arbitrary game content, the needle could land on a backdrop of identical luminance and vanish. Give the needle and graduation marks a **contrast halo** (thin dark outline or drop shadow) so they read against anything.

### Reduced motion

A swinging pendulum plus a motion trail plus arc-widening animation is motion-heavy by nature, and exactly the kind of continuous motion that triggers vestibular sensitivity. Ship a reduced-motion toggle. Cheap now, annoying to retrofit.

### Keyboard

Every control reachable without a pointer. Context menu via Menu key or Shift+F10. Proceed via Enter. Start/stop via Space.

---

## Platform Matrix and Known Landmines

### Linux (first build target)

- Development happens on a **standard desktop Linux distro (CachyOS)**, not SteamOS. SteamOS has a read-only rootfs, and Steam Input grabs the evdev node and presents a virtual Xbox 360 pad, which is the exact layer we need raw access to. SteamOS becomes the deploy and validation target once it works.
- evdev force feedback requires a udev rule or membership in the `input` group, and **fails silently** otherwise.
- Flatpak builds need `--device=input`.
- Permission failure and genuine no-rumble-support look identical to the app. The test rumble button must distinguish them.
- Wayland global hotkeys are portal-dependent (see above).

### Windows

- Easiest platform for rumble. XInput works, SDL handles DirectInput and RawInput for the rest.
- WASAPI shared mode adds meaningful buffer latency. Do not expect Linux numbers.

### macOS

- **Rumble is the weak spot.** There is no general force feedback API for arbitrary pads. DualSense and Xbox controllers work through GameController framework, but many third-party pads will not rumble at all. The crossed-out controller fallback will earn its keep here.
- Notarization and code signing required for distribution without Gatekeeper warnings.
- Accessibility permission prompt for global hotkeys, Input Monitoring for hidapi access.
- Devices commonly run 44100 Hz. The runtime sample rate read matters most here.

---

## Tech Stack

**SDL3** is effectively mandatory. It is the only library providing window, audio callback, and gamepad rumble identically across all three platforms, which means all three cue channels come from one dependency.

**Rust** for the application layer, chosen primarily for the build and distribution story. Cargo gives a sane three-platform build where C++ gives CMake plus three toolchains plus a weekend. The u64 sample clock math also has fewer footguns.

**Immediate mode rendering.** The needle requires float-positioned antialiased drawing at 144 Hz and above, which retained-mode widget toolkits (GTK, Qt) actively fight. SDL's renderer with custom drawing, or an immediate-mode layer on top of it.

**Settings persistence** to platform-appropriate config paths: XDG on Linux, AppData on Windows, Application Support on macOS. Persist interval, transparency, overlay mode, modifier binding, cue toggles, calibration offsets, accessibility settings. Do **not** persist the tick counter.

---

## Roadmap

Each phase is only started once the one beneath it is proven, so any sync bug has exactly one place it can hide.

### Phase 0: Project scaffolding
Cargo workspace, SDL3 bindings wired, builds green on Linux. Windows and macOS build targets confirmed early even if untested, so cross-platform never becomes a retrofit.

### Phase 1: Headless clock (the proof)
Audio callback, sample counter, click output. No GUI, no rumble, no window.

**Exit criteria:** run overnight, log actual tick timestamps against a monotonic clock, confirm flat drift across eight or more hours. Test a mid-run device change (unplug headphones) and confirm the counter and phase survive. If drift is flat, the hard part of the project is finished and everything after is decoration on a proven foundation.

### Phase 2: Audio cue
Pre-rendered enveloped click, alternating decibel with matched attack times, interval selection 1 through 10, start and stop, session tick counter.

### Phase 3: Haptics
SDL3 gamepad detection, rumble capability test button, directional left/right strikes, per-motor gain normalization, per-device offset presets, calibration screen with measured jitter readout.

### Phase 4: Needle and arc
Window, cos-eased needle with subpixel float positioning and antialiasing, graduated arc with arccos-distributed marks, interval-scaled arc angle and graduation density, phase-sampled trail, centisecond readout, crossed-out controller icon.

**Exit criteria:** looks correct and alive at both 1 second and 10 seconds.

### Phase 5: Window behavior
Chrome-less window, right-click context menu, hover-revealed X, hit-test drag regions, board-as-toggle with click/drag separation, lock option, per-pixel alpha transparency, click-through overlay mode, modifier gating, sleep and screensaver inhibition.

### Phase 6: Hotkeys
Configurable interaction modifier, modifier plus hold-Esc quit, per-platform global hotkey implementations with graceful Wayland degradation, off by default with clear opt-in.

### Phase 7: Accessibility pass
Single luminance-first palette, greyscale verification, contrast halos, reduced-motion toggle, independent cue toggles, full keyboard reachability.

### Phase 8: First run card
Shortcuts documentation, permission explanation and request flow with live status, Proceed on Enter, opacity and interactivity overrides, context menu re-entry point.

### Phase 9: Packaging
Linux (AppImage and/or Flatpak with `--device=input`, plus udev rule guidance), Windows installer, macOS signing and notarization.

### Phase 10 and beyond: Steam Controller haptics
Direct hidraw pulse-train waveforms via `hid-steam`. Audible haptics against physical surfaces. Steam Deck support by extension.

---

## Non-Goals

- **BPM mode and sub-second intervals.** Ruled out permanently. Musicians work between 40 and 208 BPM (0.29 to 1.5 second intervals); our fastest setting of 1 second corresponds to 60 BPM. This app serves slow-tempo practice, not general musician use, and the description should say so plainly so nobody downloads it expecting 120 BPM.
- **Lifetime tick counter persistence.** Per-session only.
- **External clock sync.** No MIDI clock, no network sync, no wall-clock alignment. Crystal drift is accepted precisely because we never sync to anything external.
- **Mobile.** Desktop only.
- **Tap tempo, subdivisions, time signatures, accent patterns.** Out of scope.

---

## Open Questions

- Project name.
- Target audio buffer size. Smaller means lower latency but higher xrun risk. Needs measurement on real hardware across all three platforms before committing to a default.
- Whether the trail survives the graduated arc. Once per-second marks exist, the trail may be redundant. Evaluate at the end of Phase 4 and cut it if it adds nothing.
- Exact arc angle range across the 1 to 10 second interval sweep. Needs eyeballing on a prototype.
- Whether interval selection lives only in the context menu or also gets a scroll-wheel binding over the board.

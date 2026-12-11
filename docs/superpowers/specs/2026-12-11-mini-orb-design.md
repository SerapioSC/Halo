# Floating mini-orb (short design)

Status: implemented 2026-12-11 (approach 1, second deferred viewport; the mini orb draws with the
flat-glow fallback, and its interactive click/drag awaits the manual test in `docs/MANUAL_SMOKE.md`).

## Why

Aureola's orb screen is the at-rest face, but the window is big and takes the screen. A small orb
that floats over other apps — always visible, showing the same states (breathing, thinking,
working, amber when Aureola needs an answer, grey when the brain is off) — is the agreed next
feature (was #2 in `AGENTS.md` after conversation search, now done).

## Goals, non-goals, anti-goals

- Goals: a toggle (title-bar button) puts a small orb (~76 px, transparent, no frame) floating
  over other windows, and the main window steps aside (minimized). Clicking the orb brings the
  full window back, the way it was. Dragging the orb moves it, and the spot is remembered
  (`window.json`, next to the main window's own state). The orb's state follows the same
  `App::phase()` the full screen uses, including reduced motion. The global hotkey
  (Alt+Shift+Space) restores the full window from mini mode instead of toggling minimize blindly.
- Non-goals: captions or controls in the mini orb (too small to read; the click lands in the
  full orb screen, where they are); a second process; a tray icon (product rule).
- Anti-goals: stealing focus when it appears; losing the main window's size/position; an orb
  left on top of everything after Aureola closes (the viewport dies with the app); parking in the
  middle of the screen (default: bottom-right, just above the taskbar).

## Approaches

1. **A second, deferred viewport** (picked). `ctx.show_viewport_deferred` is already how the
   ghost-cursor overlay floats (`pointer.rs`): transparent, undecorated, always-on-top, no
   taskbar button, shown non-active. The main window keeps its geometry untouched; only the
   mini viewport is new. Open risk: that overlay is click-through, while the mini orb needs
   click/drag input — deferred viewports do take input in egui, but this is the first
   interactive one, so the manual test decides.
2. **Shrink the main window** to an 84 px square, always on top. State stays in one window,
   but the main window has a minimum size and custom resize edges built for full size; mini
   mode would fight both, and restoring geometry becomes the window's problem every toggle.
3. Tray icon + tooltip orb — rejected: Aureola has no tray icon by design.

If approach 1's input misbehaves on Windows in the manual test, fall back to 2 before
inventing a third way.

## The design

- State: `mini_on: bool` on `App`, and in the saved window state (`Saved`/`window.json`):
  `mini` (was it on) and `mini_pos` (physical px, top-left). Off at first start.
- Toggle: a small orb-glyph button in the title bar (next to the wake/mic buttons). Turning
  it on: `ViewportCommand::Minimized(true)` on the main window, mini viewport visible at the
  saved spot (or the default above the taskbar, right side). Turning it off / clicking the
  orb: main window restored and focused, mini hidden.
- The mini viewport (following `pointer.rs`): 76×76, transparent, no decorations, no shadow,
  no taskbar, always on top, shown deferred each frame only while `mini_on`. It paints the
  existing `Orb` painter centered, with `App::phase()` and time (0 when motion is reduced,
  like the full screen). While an approval/question is pending the phase is already amber.
- Interaction: the orb's rect takes `Sense::click_and_drag()`. A drag moves the viewport
  (`ViewportCommand::OuterPosition` on the mini viewport) and, on release, saves the spot.
  A click (no real drag) restores the main window. Hover shows the pointing-hand cursor.
- Hotkeys: the global bring-to-front path checks `mini_on` first and restores the full
  window (same as clicking the orb); Esc in the main window is untouched.
- Leaving mini mode on quit: nothing special — viewports close with the app, and the saved
  `mini` flag is what the next start reads (off again if Aureola closed from the mini orb's
  restored window... simply: next start restores whatever `mini` says, minimized if on).

## Steps when approved

1. Saved state (`mini`, `mini_pos`) + tests for its round-trip, next to `Saved`.
2. `mini_on` toggle action + title-bar button; hotkey path honours it.
3. Mini viewport painting the orb; click restores, drag moves and saves.
4. Tests: toggle transitions and saved-state round-trip (unit), then the manual smoke
   checklist gains a mini-orb item (toggle, drag, click back, approval amber, restart).
   The interactive click/drag is the manual test's verdict on approach 1 vs 2.

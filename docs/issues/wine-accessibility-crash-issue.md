# Issue: the Windows build crashes under Wine when accessibility events are raised

## Status: WORKAROUND IN PLACE

`ename_engine::wine` turns Bevy's accessibility tree updates off when the game runs under Wine
or Proton. The crash itself is not fixed: it is in Wine's UI Automation, and nothing has been
reported upstream. Real Windows is assumed fine but has not been tested.

Reopen this when one of these happens: a Wine or Proton release fixes its UI Automation; the same
crash shows up on real Windows; or a player under Wine needs a screen reader.

## Problem

The Windows build of a game (`cargo xtask ename_export windows`, [export.md](../export.md)) run
under Proton quits the moment the pause menu opens.

Repro (airshipgame, 2026-12-21):

1. Export the Windows release build and run it under Proton Experimental with `--new`.
2. Wait for the session to load, focus the window and press Escape.
3. The window closes. The process exits with code 101.

What the player sees is a silent exit. The game's log, when captured, ends with one panic and no
earlier error:

```text
thread 'main' panicked at winit-0.30.13/src/platform_impl/windows/event_loop/runner.rs:231:63:
either event handler is re-entrant (likely), or no event handler is registered (very unlikely)
```

- It happened on every try with Escape, and never while the game was left alone in the session
  or on the main menu.
- The same panic also appeared when the game was killed from outside while on the main menu.
  That case was not looked into.
- Disabling Proton's `xalia` helper (`PROTON_USE_XALIA=0`) did not prevent it.

Versions: Proton `experimental-11.0-20261209`, `winit` 0.30.13, `bevy_winit` and `bevy_a11y`
0.20.1, `accesskit` 0.24.1, `accesskit_windows` 0.34.0, `accesskit_winit` 0.33.2.

## Cause

The winit panic is the second failure. The first is an access violation that leaves no trace in
the game's own output.

1. On Windows, Bevy runs the app update inside winit's `RedrawRequested` handler, so inside the
   window procedure Wine dispatches `WM_PAINT` to.
2. The pause menu spawns UI nodes and takes focus. `bevy_winit::accessibility` pushes the change
   to AccessKit (`update_accessibility_nodes` → `adapter.update_if_active`), and
   `accesskit_windows::adapter::QueuedEvents::raise` calls into UI Automation.
3. Wine's `uiautomationcore.dll` jumps to an address that is not code:
   `EXCEPTION_ACCESS_VIOLATION`, an execute fault at `0x0ED988E8`, in no module, five frames deep
   in `uiautomationcore.dll`.
4. Wine catches the fault in the guard around the window procedure call (the unwind target is in
   `ntdll.dll`, below `user32.dll`) and carries on as if the procedure had returned.
5. That unwind passes through winit's `EventLoopRunner::call_event_handler`, which had taken the
   event handler out of its cell for the call. `catch_unwind` there only stops Rust panics, so
   the handler is dropped and never put back.
6. About 0.25 s later winit dispatches its next event from the top of the loop, finds no handler,
   and panics with the message above. The backtrace of that panic is shallow (`EventLoop::run`
   straight into the runner), which is what rules out real re-entrancy.

Evidence, from a run with `PROTON_LOG=1` (Wine's `+seh` trace) and `RUST_BACKTRACE=full`, with
the game's frames resolved against the release PDB with `llvm-symbolizer`:

```text
trace:seh:dispatch_exception code=c0000005 (EXCEPTION_ACCESS_VIOLATION) addr=000000000ED988E8
  info[0]=0000000000000008  info[1]=000000000ED988E8
backtrace: 000000000ED988E8: unknown module
           uiautomationcore.dll + 90BC, + 7A43, + 1DE4B, + 155E5, + 52E0
           airshipgame.exe: accesskit_windows::adapter::QueuedEvents::raise
           airshipgame.exe: bevy_winit::accessibility (AccessKitAdapters, thread local)
           airshipgame.exe: bevy_ecs schedule executor ... Main::run_main
           user32.dll (window procedure dispatch)
trace:seh:RtlUnwindEx code=c0000005 target_ip=00006FFFFFF40B77 (ntdll.dll)
  ... 0.25 s ...
trace:seh:dispatch_exception code=e06d7363 (the winit panic)
```

Not established:

- Which UI Automation call faults, and whether it is the focus event or a property change. The
  release PDB has public symbols only, and Wine's DLL frames were not resolved.
- What activates the accessibility tree. AccessKit builds it only once something asks for it;
  with `xalia` off the crash still happened, so Wine itself or another client asks.
- Whether real Windows is affected. AccessKit targets Windows UI Automation and Bevy games ship
  there with it, so it is assumed not.

## Workaround

`ename_engine/src/wine.rs`, `WinePlugin`, part of `EnginePlugins`:

- At startup it checks for Wine: `%SystemRoot%\System32\wineboot.exe` exists in every Wine
  prefix and never on Windows. Only Windows builds check; every other target compiles to `false`.
- Under Wine it inserts `ManageAccessibilityUpdates` set to `false`. `bevy_winit` then skips
  `update_accessibility_nodes`, so no tree update reaches AccessKit and no event is raised.
  `AccessibilityPlugin` only initializes that resource, so the value stands whichever plugin
  builds first.
- It logs `Wine detected: accessibility tree updates are off`.

Verified on the same setup: with the workaround, Escape opens the pause menu and the game keeps
running.

What it costs and what it leaves open:

- Under Wine the game exposes no accessibility tree beyond the root window, so a screen reader
  there reads nothing. Windows, Linux and macOS builds are unchanged.
- AccessKit's adapter still exists and still handles window focus changes. Those did not crash
  in testing (the window gained and lost focus many times).
- A game that sets `ManageAccessibilityUpdates` back to `true` gets the crash back.
- The detection is a file check, not Wine's own `wine_get_version` export from `ntdll.dll`. That
  avoids `unsafe` and a `windows-sys` dependency in `ename_engine`; a Wine build without
  `wineboot.exe` would go undetected.

## Possible fixes

- **Wine:** report the fault with a small AccessKit repro (an `accesskit_winit` example raising
  a focus event under Wine). Not done; write the repro before reporting.
- **winit:** `call_event_handler` could restore the handler with a drop guard, so a foreign
  unwind through it does not leave the loop without one. That would turn this crash into a
  skipped frame, and it would hide the fault rather than fix it.
- **Engine:** nothing better than the workaround without one of the above.

## Reproducing it again

Remove `.add(wine::WinePlugin)` from `EnginePlugins`, export, and run under Proton as
[export.md](../export.md) describes, with a batch file so the log is kept:

```bat
set RUST_BACKTRACE=full
mygame.exe --new > game.log 2>&1
```

Add `PROTON_LOG=1 PROTON_LOG_DIR=<dir>` for Wine's exception trace in `<dir>/steam-default.log`;
search it for `EXCEPTION_ACCESS_VIOLATION` on the main thread just before the
`e06d7363` exception.

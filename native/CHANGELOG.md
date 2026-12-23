# ilanaVisual: release notes

## 1.0.0-rc.1 (2026-12-23)

The candidate for 1.0: feature complete for a live show. What it still has to pass before it is
called 1.0 is under "Not verified yet".

### New for the show

- **Lock the controls** (the padlock at the bottom right, View > Lock Controls, `Ctrl+Shift+L`).
  The window keeps showing the running show and takes no click, drag, drop or shortcut. Blackout,
  Freeze, `Shift+B`, `Shift+H` and MIDI controllers keep working. `Esc` and `F11` on the stage and
  closing either window are refused too. Hold the strip for a second, or press the chord again, to
  unlock. Perform mode only hides panels, as before.
- **Test card** (OUTPUT > Test Card): borders on the outermost pixels, a square grid, a circle,
  colour bars, grey steps and the real resolution, instead of the show. Blackout wins over it, and
  locking the controls turns it off.
- **Start ready for the show** (Settings > Startup, off by default): opens the last show and puts
  the stage on the last display used other than the primary one. If that display is not connected,
  the stage opens when it is. It never opens over the controls.
- **MIDI ports are left to Live.** With the port on Auto the app opens an APC mini, and any other
  port only if the show has learned controls or one is being learned. It used to take the first
  port it found, and on Windows a port taken by one program can be missing in another.
  **If you sync by MIDI Clock, choose its port in Settings.**
- The version is in the Help menu and in the file's properties, and `scripts/package.ps1` makes a
  zip for another PC.

### Not verified yet

- The stage coming back after an HDMI cable is unplugged and plugged in again, on real hardware.
- A whole set: Live, the projector and the app together, for its full length.
- Whether the integrated GPU holds 60 fps on stage. With Power on Auto it is capped at 45.

# ilanaVisual: release notes

## Unreleased

- **Eight new scenes** in two groups of the picture library. Depth, in 3D: Gates, Monoliths, Liquid
  Metal, Gyroid. Light: Lasers, Rush, Ink, Op.
- **Scenes no longer jump on every beat late in a set.** Speed was multiplied by the time since the
  app was opened, so each kick threw the picture further the longer the app had been running.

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

### Fixed

- With Windows in light mode, text fields, lists and tooltips were drawn white in the dark window.
  They are now dark whatever Windows is set to.
- Stopping a layer, or Stop all, left its last picture on the stage, also under or over the other
  layers. A stopped layer now leaves the stage, and with everything stopped the stage is black.
  While Freeze is on, the frozen picture stays.
- A video, photo or camera clip zoomed, mirrored, turned 90 degrees and brightened on every beat,
  and stayed that way in silence, with every control at 0%. New ones are left as they are until a
  control, the Pulse or an audio modulation is turned up, and Auto-DJ no longer moves them. **A
  clip already saved keeps its Pulse: set it to 0% under Ranges, or add the file again.**
- Videos, photos and the camera came out paler than the file: on a test photo, by 44 of 255 on
  average, now 0.6. **In shows already saved these clips look darker than before**; if you had
  made up for it with Bright, opacity or an effect, set that back. Luma Key, Contrast and
  Posterize act at the same values as before.

### Checked without the real hardware

The Windows build was run with software Vulkan and two simulated displays (2026-12-23): the stage
goes to the second display, waits when that display is taken away and returns when it comes back,
with the test card still on; the lock refuses to close the window; and after a restart with that
display missing, the last show opens and the stage follows as soon as the display is connected.

### Not verified yet

- The stage coming back after an HDMI cable is unplugged and plugged in again, on real hardware.
- A whole set: Live, the projector and the app together, for its full length.
- Whether the integrated GPU holds 60 fps on stage. With Power on Auto it is capped at 45.

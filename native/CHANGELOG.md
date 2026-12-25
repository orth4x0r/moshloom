# ilanaVisual: release notes

## Unreleased

### Effects on the master

- **The Master tab has a device chain**, as Live's Master track does: effects on the whole picture,
  over every layer. Click one or drag it from the browser. They run from left to right, and the
  order is what is seen: mirroring a datamosh is not datamoshing a mirror.
- **Each device has its Mix, and what in the music moves it**: the beat, a band of the sound,
  loudness, brightness or the attacks, up or down, by as much as wanted. A line on the Mix shows
  where the music has it.
- **They play as set.** Autopilot turns a clip's datamosh down between drops; it leaves the
  master's alone. The Mix can be learned by a MIDI knob. "Datamosh effects: off" turns off the
  master's too.
- A Negative or a Strobe that follows the music starts to rise at most every 400 ms, the limit
  every flash in the app has.
- Shows saved before this open without devices and look the same.
- Fixed: on the Master tab, the crossfader, Blackout and Freeze only appeared while Master Opacity
  was being dragged.

### Effects land where they are dropped

- **Drag an effect onto a layer's header** and every clip of that layer gets it. On an empty layer
  it becomes an Adjustment layer with that effect in every scene, so one drop of Datamosh on the
  top layer moshes all the layers below it, starting with the scene that is playing.
- **An empty slot or lane of an Adjustment layer takes an effect too**: it makes a clip that is only
  that effect. Where an effect has no picture to work on, the status line says where to drop it.
- Dropping an effect a clip already has is no longer an error: one turned down to zero comes back up,
  and otherwise the status line says it is there.

### New icon and logo

- A V made of clips in the Session's grid; the lit one is the dot of the i. It is on the program,
  the windows and the taskbar, and beside the name in the top bar. Every small size has its pads on
  whole pixels, so they stay sharp. The originals are SVGs in `assets/brand`;
  `scripts/make_brand.py` makes the rest from them.

### The window works like Ableton Live

- **Start show**, at the right of the top bar, is the only button a show needs: Autopilot on, the
  stage lit and full screen on the projector (or waiting for one to be plugged in), controls locked.
- **Show view**: whether Autopilot, the sound and the projector are all right, readable from a step
  back, with one button for what the app can put right. The button works through the lock. It
  replaces Perform mode.
- **Live's layout and words**: tempo and launch quantization first, Session and Arrangement
  (were Deck and Timeline), the browser on the left, scenes in the Master column, the clip's
  devices along the bottom, and an Info View in the corner that explains what the pointer is on.
- **More of Live's keys**: arrows walk the Session, `Ctrl+T` new layer, `Ctrl+I` new scene, `Ctrl+D`
  also copies a Session clip, `Ctrl+Alt+B` and `Ctrl+Alt+L` show the browser and the detail view.
  `?` is now the Info View; the shortcuts are on `F1`.
- **Fixed: unplugging the projector could close the app**, if the cable came out in the instant the
  stage was opening on it or the displays were being read. Seen with simulated displays; unplugged
  12 times after the fix, the app stayed up and the stage came back each time.

### New scenes

- **Eight new scenes** in two groups of the picture library. Depth, in 3D: Gates, Monoliths, Liquid
  Metal, Gyroid. Light: Lasers, Rush, Ink, Op. The default show, which Autopilot plays, has them in
  its 24 rows; a show already saved keeps its own grid.
- **Scenes no longer jump on every beat late in a set.** Speed was multiplied by the time since the
  app was opened, so each kick threw the picture further the longer the app had been running.

### Autopilot carries a whole set

- **The next song has its drops.** After a drop at bar 64, starting the next song from bar 1 in Live
  played it without a single drop, without new sections and with the levels of the song before.
- **Silence rests.** After about six seconds with no sound Autopilot fades to a calm scene, with no
  beat pulse and no datamosh, and moves to another one every 45 seconds. Until now the last scene
  stayed frozen. The first sound starts the next song, marker or not.
- **Live or the plugin going away does not freeze the picture.** The bars go on at the last tempo
  until there is a beat again, and the level stays where it was instead of falling to 1. If the
  sound goes too, Autopilot rests until Live is back.
- **Sound with Live stopped** (a synth, a deck) is followed by its own beat, and sound with no beat
  at all still changes scenes.
- The first scene is on from the first frame, not from the first bar line. A drop keeps its scene
  for four bars instead of losing it to the level going up.
- A plugin that is loaded while Live's audio engine is off no longer takes the input from the
  loopback for two seconds every half minute.

### Less datamosh, more on the drops

- New scenes come with a light datamosh (0.15 to 0.40, was 0.35 to 0.95), so they can be told apart.
- **In Autopilot the Mosh amount of a scene is now a ceiling for everyday playing**, never above
  0.35, and a drop plays at least 0.85 on the lowest scene layer for two bars and lets go over the
  next four. This also applies to saved shows, except to videos, photos and the camera. A scene with Mosh at 0 stays
  clean. Session and Arrangement play the amount as it is set.
- Autopilot picks scenes by how energetic they are, not by how much datamosh they have.
- Of the scenes that fit the moment it takes the one that has been off the longest, so a set goes
  round all of them. Some never came up in two hours.

### Lighter, and no hitches

- **Changing the stage size no longer cuts the picture.** The scenes were
  all built again, about 0.4 s in the cloud test, and old images could be freed while the GPU was
  still using them, which could crash the app. Now it takes 1 to 3 ms and the picture goes on.
- **Switching the stage between a window and fullscreen no longer closes the app.** On AMD the
  driver refused a second surface on the same window, and the app then freed the failed stage
  twice. The surface now stays with its window and only its size changes.
- **Losing the plugin no longer holds a frame.** The sound card and the MIDI controller are opened
  and closed in the background.
- **Photos go to the GPU once,** not on every frame: with one 12 MP photo the render thread went
  from 48% to 5% of a core. Photos are kept at 3840 pixels at most.
- **Shows with many videos or photos no longer keep them all in memory.** Past 512 MB the ones not
  used for longest are let go, and opened again when they are needed.
- **The control window is not painted while another window, such as Live, hides all of it.**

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

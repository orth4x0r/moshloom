# ilanaVisual: the control window

The control window is Ableton Live's, for pictures: the same places, the same words, the same keys.
Building a show happens in it; during the set nobody has to touch it. This page is the design: what
is where, how a show is built with it, and why it is this way. The code is
`native/crates/mosh-app/src/editor/`.

The pictures here are not photographs of a window. `tests/ui.rs` builds the real views headless
and rasterises egui's triangles on the CPU (`cargo test -p mosh-app --test ui screenshots`), with
a made-up show and made-up thumbnails.

![Session](session-1280.png)

![Arrangement](arrangement-1280.png)

## Layout

    +---------------------------------------------------------------------------------------+
    | menu | tempo | launch | bar | stage follows | audio | song | energy | events           |
    |                                                    | view | output | START SHOW | ?     |
    +------+------------+------------------------------------------------+------------------+
    | rail | browser    |  SESSION (clip grid) or ARRANGEMENT            |  stage preview   |
    |      | (B)        |                               Tab toggles      |  blackout freeze |
    |      |            |  layer headers stay on top                     |  master, A - B   |
    |      |            |  slots, filled with a picture of the clip      |  transition      |
    | set- |            |                                                |  output          |
    | up   |            |  mixer stays at the bottom          | scenes   |                  |
    +------+-----+------+------------------------------------------------+------------------+
    | Info View  |  DETAIL VIEW: Clip | Layer | Master, sections side by side (Shift+Tab)      |
    +------------+--------------------------------------------------------------------------+
    | undo redo save power | last message               | MIDI  APC | Stage | Detail | lock   |
    +---------------------------------------------------------------------------------------+

Under 1020 points wide (the control window beside the stage on a laptop is 833) the stage's
controls become one strip, the detail view sits under the grid, and the Info View moves into the
bottom of the browser.

**The control bar** starts where Live's does: tempo, launch quantization, position. Then what
drives the stage, whether Live is heard, the song, and what the analysis sees. The menu button at
the left carries the show's name (with an amber dot while it has unsaved changes) and opens File,
Edit, View, Output and Help. A narrow window drops the least needed items and shortens labels
(`top_bar_plan`); it never overlaps.

**The browser** (left) is a rail of icons and a drawer: Visuals, FX, Songs, Presets, Show, and
Setup at the bottom. A click opens that drawer, a click on the lit one closes it (`B` does too),
and the grid takes the room. Visuals are pictures, grouped as `mosh_visuals::catalog` groups them,
so a scene another lane adds appears with no UI change. Drag one onto a slot or a lane to make a
clip.

**Two main views, `Tab` toggles**, as in Live.

- **Session** is the clip grid: columns are layers, rows are scenes, the scenes are in the Master
  column. The triangle at the left of a slot launches it, the rest of the slot selects it, and the
  arrow keys walk the grid. A layer's number, kind and delete button are its header; blend, opacity,
  mute, solo, A/B and stop are its mixer strip. Header and mixer stay put while the scenes scroll
  between them, and the rows grow to fill a tall window.
- **Arrangement** follows Live's playhead: a ruler in bars, song markers, one lane per layer, clips
  as strips of film of what they show. The lanes share the height. Blocks are dragged to move and
  dragged by an edge to resize, snapping to bar lines through the time-signature map (Alt places
  freely). A block dropped on another trims, splits or replaces it, as in Live. Nothing is edited
  while the mouse is down: the drag is a ghost, the edit is one command on release, and one undo
  step.

**The detail view** (bottom) is the selected clip's devices, side by side as Live shows them: the
clip, its controls, its effects, how it comes in and what follows it. *Layer* and *Master* are its
other two tabs. In a window too narrow for all of it, the clip's sections are pages.

**The Info View** (bottom left corner) says what the thing under the pointer does, so no tooltip
covers the work. `?` hides it, and tooltips come back.

## At the show

- **Start show** is the only button a show needs. It turns Autopilot on, ends a blackout, a freeze or
  a test card, brings the master up if it is down, puts the stage full screen on the projector (or
  waits for one to be plugged in), locks the controls and opens the show view. Above the browser, a
  strip says beforehand what is ready and what is not, each with the button that puts it right.
- **The show view** is for reading from a step back: is Autopilot on, is Live heard, is the projector
  lit. Green needs nothing. Red says what is wrong in one sentence and, where the app can fix it,
  has one button for it, which works through the lock. The answers are one pure function,
  `editor/readiness.rs`. *Back to editing* (`Tab`) leaves the stage as it is.
- **The lock** (padlock at the right end of the status bar, `Ctrl+Shift+L`): the window keeps drawing
  the show at full contrast and answers only Blackout, Freeze, the show view's fix buttons and an
  Unlock that is held for a second. Dropped files, `Esc` and `F11` on the stage and closing a window
  are refused with a note in the strip. MIDI controllers are not part of the window and keep
  working. The lock is never saved.
- **The test card** (in the Output list) takes the place of every layer, so it checks the real
  path to the projector. While it is on, the Output box is amber and says *Test*.
- **Start ready for the show** (Settings > Startup) is off by default, because a stage that opens by
  itself is a surprise at home. It never opens on the primary display, where the controls are.

![Show view, all well](show-1280.png)

![Show view, projector off](show-1474-trouble.png)

![Locked](session-1280-locked.png)

## Decisions, and why

- **View and show mode are two controls.** The view is what you look at (Session / Arrangement).
  The mode is what drives the stage, under the caption *Stage follows*: *Arrange*, *Manual* (clips
  launched by hand) or *Autopilot*.
- **The interface is grey, the show is in colour.** Surfaces are neutral greys, so the only
  colours on screen are the clips' pictures and the few that mean something.
- **One accent colour means "live".** Playing slots, the playhead, lit lamps, the level meter,
  the current song marker. A queued launch, of a clip or of a whole scene, blinks amber until its
  bar line, so what is on stage and what comes next are never the same colour; a queued stop
  blinks red. Clip colours are data: a hue per visualizer, the same in the browser, the grid and the
  Arrangement. Text is at least 7:1 on every surface, dim text and the accent at least 4.5:1
  (tested).
- **A slider of a clip that is on stage moves the stage at once.** The project still lands on
  the next bar (the rule that keeps a half-edit off the stage), but the parameter or the opacity
  being dragged is also sent as a live control event, so tweaking feels like the web version.
- **Undo is one step per gesture** (`Ctrl+Z` / `Ctrl+Y`): a whole slider drag, a block move.
  Launching, stopping and the show mode are the running show's state, not edits.
- **The keyboard is Live's where Live has one** (`Tab`, `Shift+Tab`, `Ctrl+D`, `Ctrl+T`, `Ctrl+I`,
  `Ctrl+Alt+B`, `Ctrl+Alt+L`, `Delete`), and
  the top row is the scene column. `F1` shows all of it.
- **The window never hides.** On one screen the stage is an ordinary window beside the controls,
  both wholly inside the monitor's work area (the taskbar is not covered): the controls take the
  left 58% from top to bottom, the stage the rest of the width with a 16:9 picture. Where the
  performer then puts the windows is remembered per monitor setup
  (`%APPDATA%\ilanaVisual\windows.txt`) and used again while it is still on a screen. `F11` in either window takes the stage fullscreen and back; `Esc` twice
  on the stage closes it and brings the controls to the front. With a second monitor the
  stage is fullscreen there and the controls are on the laptop. If that monitor is unplugged the
  output waits for it and returns when it is reconnected. `Esc` no longer quits: closing
  the control window does.
- **The pictures cost the stage nothing to speak of.** The preview and the clip thumbnails ride
  in frames the stage draws anyway: a blit and a copy inside the present submission, picked up
  two frames later with no wait (`mosh_render::AsyncReadback`). A preview picture costs the
  render thread about 0.03 ms (it was 5.5 ms with the blocking readback), so the preview is on
  whenever the control window is visible, at 10 fps, on one screen too; `P` or a click turns it
  off. Thumbnails are drawn one per stage frame, none in the renderer's first 30 frames, and add
  about 0.06 ms to the frame that carries one. Neither runs while the control window is
  minimised.
- **A layer's controls have their own rectangles** and stay in them (`column_layout` in the Session,
  `header_layout` in the Arrangement). The opacity is a bar with the percentage in it (drag sideways,
  double-click for 100%). In a narrow column the pickers show short names ("Adjust", "Luma") with
  the full ones in the list, and the delete button moves from the header to the opacity's row; a
  clip name that does not fit ends in an ellipsis and is one hover away.
- **Every layer is in view.** The layer columns share what the scene column leaves. On the
  reference laptop (the control window is 833 points wide, the browser open) four layers get
  about 108 points each: the scene column slims to 104 and the mixer stacks on three rows. Only
  below 104 points a column do the layers scroll sideways, beside a scene column that stays put.
- **The detail view never cuts a section off.** Its sections share the width of the window; where
  they do not fit it shows the clip column and one page beside it (Controls, Effects or Motion), and
  every page fits from the smallest window up.
- **Unplugging the projector can never close the app.** Everything about a display is read in one
  system call that may fail (`win::display`), and putting the stage on a display that vanishes at
  that instant counts as losing it: the stage waits and returns.
- **The browser's groups fold.** Each catalog group (Classic, Layers, each style pack) is a
  heading with its count; a click folds it away, and a filter looks inside folded groups too.
- **The budget lines are about a running show.** The 120 frames after the renderer is built
  are reported once, as a warm-up line with their mean and worst frame, and the budget's
  one-second window starts after them.

## Shortcuts

| key | does |
| --- | --- |
| `Tab` | Session / Arrangement; leaves the show view |
| `Shift+Tab` or `Ctrl+Alt+L` | detail view |
| `B` or `Ctrl+Alt+B` | browser |
| `P` | stage preview |
| `?` | Info View |
| `F1` | shortcuts overlay |
| arrow keys | move the selection in the Session |
| `1`-`9`, `0` | launch a scene, stop every layer |
| `Enter` | launch the selected slot |
| `M` | what drives the stage: Arrangement, Manual, Autopilot |
| `L` | lock automation |
| `F` | the Arrangement follows the playhead |
| `Ctrl+T`, `Ctrl+I` | new layer, new scene |
| `Ctrl+D`, `Delete` | duplicate / remove the clip or the block |
| `Ctrl+Z`, `Ctrl+Y` | undo, redo |
| `Ctrl+S` | save |
| `F11`, `Esc` twice (on the stage) | stage fullscreen on/off, close it and go back to the controls |
| `Ctrl+Shift+L` | lock / unlock the controls |
| `Shift+B`, `Shift+H` | blackout, hold: in the control window and on the stage |

## More pictures

The control window at the size it has on the reference laptop (58% of a 2560 px panel at 175%
is 833 points), four layers:

![833 points wide](session-833.png)

The same window with the detail view on its Effects page:

![Effects page](session-833-effects.png)

The browser with every group open, in a tall window:

![Browser groups](browser-packs.png)

Maximised on the laptop, with the detail view closed: the stage's controls get the whole column.

![Session, maximised on the laptop](session-1474-stage.png)

![Arrangement at 1920x1080](arrangement-1920.png)

![800x600, the smallest window](arrangement-800.png)

![Shortcuts overlay](help-1280.png)

# Moshloom / ilanaVisual

> **Active application: [ilanaVisual](#ilanavisual-rust--vulkan)** (`native/`, by Ilana Audio) — a native Windows Rust + Vulkan live visual instrument built to follow Ableton Live or external MIDI/audio sources automatically: 38 visualizers (16 Classic, 22 native Style scenes across 8 packs) plus Fluid, Particles, Camera, Text/Sigil, HAP/Video/Image overlays, Adjustment & Mask layers, web-faithful P-frame datamosh (with freeze/bloom), 15 single-pass GPU effects, 2D clip transforms & beat-reactive motion, built-in Song Player with Ableton `.asd` warp grids, VST3 Tap + Control plugins, external MIDI Clock (`0xF8`) + MIDI Learn, H.264/AAC MP4 recording, Spout2/SHM virtual output, Battery/iGPU power profiles, and sub-6 ms 1080p GPU frames.
>
> **Legacy web app (deprecated):** The root browser WebGPU/WASM web app (`index.html`, `index.src.html`, `gpu.js`, `engine.c`) is **deprecated** and kept frozen as a read-only reference implementation and test baseline — see [Legacy Web App (Deprecated Reference)](#legacy-web-app-deprecated-reference) below.

## ilanaVisual (Rust + Vulkan)

A native Windows rebuild for live shows: the performer presses play on backing tracks in Ableton
Live and sings; nothing is touched during the set, so the visuals follow Live by themselves.
Design: `docs/superpowers/specs/2026-11-17-native-port-design.md`. Plan, with every task's
interfaces and tests: `docs/superpowers/plans/2026-11-17-native-port.md`.

    Ableton master ------------> [ilanaVisual Tap VST3] ----shared memory---> ilanaVisual.exe
    Ableton MIDI track --------> [ilanaVisual Control VST3] -shared memory--> ilanaVisual.exe
    Song Player (.asd warp) -----------------------------------------------> ilanaVisual.exe
    MIDI Clock (0xF8) / APC mini / Learn ----MIDI--------------------------> ilanaVisual.exe
    (fallback) WASAPI loopback / Line-In / Mic ----------------------------> ilanaVisual.exe

    ilanaVisual.exe: input -> analysis (beat grid, intensity 1-4, build/drop/breakdown)
              -> show (Arrangement / Session / Autopilot) -> visuals (Vulkan)
              -> Output Monitor (Off) / Stage (Windowed | Fullscreen) / MP4 (H.264+AAC) / Spout2 + SHM

- **Show & live performance:** Three play modes — **Arrangement** (beat timeline following Live's
  playhead with meter changes and markers), **Session** (layer x scene clip grid with quantized
  launch and follow actions), and **Autopilot** (energy-tiered scene matching, 6-scene anti-repeat
  history, `BUILD_START` tension ramps into drops, intent-based transitions, and dynamic
  secondary-layer `accent_gain` swells); Resolume-style A/B crossfader, per-layer Bypass/Solo,
  Master Opacity, Blackout (`Shift+B`), Hold (`Shift+H`), global default transitions + per-clip
  overrides, and live in-place clip/layer edits without retriggering.
- **Visuals, layers & FX:** 38 scenes (**12 Classic** + **4 Legacy** folded + **22 native Style
  scenes** across 8 packs: *Sigil*, *Smear*, *Chrome*, *Glass*, *Aura*, *Fold*, *Hyper*, *Wave*),
  plus **Fluid**, **Particles**, **Camera**, **Text/Sigil**, **HAP / Video / WIC Image overlays**
  (Speed, Zoom, Fit, Luma Key, Mirror, Ping-Pong, Rotate, Bright), **Adjustment** & **Mask** layers,
  and hot-reloading custom `.wgsl` shaders (`250 ms` watcher). Six blend modes (`Normal`, `Add`,
  `Screen`, `Multiply`, `LumaKey`, `Replace`), universal 2D `ClipTransform` with an interactive
  Stage Preview gizmo, beat-reactive `TransformReact` (`Unipolar`, `Bipolar`, `Wiggle`),
  per-parameter audio modulation (`Low`, `Mid`, `High`, `Loudness`, `Brightness`, `Onset`, `Beat`),
  web-faithful P-frame datamosh (with freeze/bloom and global toggle), and 15 single-pass GPU
  effects (`Fold`, `Mirror`, `Streak`, `Crush`, `Zoom`, `Spin`, `Echo`, `Negative`, `Mosh`,
  `RgbSplit`, `Bloom`, `HueGrade`, `Strobe`, `Vhs`, `Ripple`) behind a non-bypassable 400 ms
  flash limiter.
- **Audio, sync & MIDI:** **ilanaVisual Tap** & **ilanaVisual Control** VST3 plugins (with
  one-click VST3 installer in Settings); built-in **Song Player** (`.mp3`, `.wav`, `.flac`, `.ogg`,
  `.m4a`, `.aac`, Up-Next queue, 96-bin waveform scrub, low-RAM streaming) with live Ableton
  `.asd` warp-grid hot-attach; WASAPI loopback, Line-In, or Mic capture with off-thread COM-safe
  device enumeration; Tap Tempo (`T`) & manual BPM override; APC mini mk1/mk2 LEDs, hot-plug
  generic MIDI, live **MIDI Learn** (`Ctrl+M`), and external 24-PPQN **MIDI Clock** (`0xF8` /
  Start / Continue / Stop / SPP) sync.
- **Control UI, output & power:** OpenGL/egui control window (`Tab` switches Arrangement/Session;
  Perform/Edit workspace toggle; Menu Bar; resizable persisted panels; UI Scale `100-145%`; Reduced
  Motion; full clip presets; 30 s autosave + crash recovery; undo/redo; drag-and-drop import; `?`
  shortcuts; a show lock (`Ctrl+Shift+L`) that leaves only Blackout, Freeze and MIDI; design notes and
  pictures in `docs/ui/README.md`). Starts in `Output: Off` (internal
  preview only) with explicit top-bar routing to Windowed (`1280x720`) or Fullscreen stage per
  display (`F11` / `Alt+Enter`, `Esc` back) and a test card for the projector; with Settings > Startup it starts
  with the last show and the stage on its last display instead. Live **H.264 + 192 kbps AAC MP4** recording, and
  **Spout2** D3D11 + named shared-memory (`Local\ilanaVisual_Output`) broadcast. **`PowerProfile`**
  (`Auto` / `Battery` / `Balanced` / `Performance`) adapts stage/preview FPS, layer scale, UI refresh
  cap, and status cadence to Windows battery status and integrated GPUs, slows silent stopped
  transport to 12 FPS idle, and releases redundant WASAPI loopback 2 s after stable Tap audio.
- **Budgets** (integrated AMD Radeon, on battery): plugin < 20 us per 256-sample block with no
  allocations; app < 2 ms CPU and < 6 ms GPU per frame at 1080p60 with 3 layers + overlay.

### Workspace

| crate | what |
| --- | --- |
| `mosh-core` | the shared contract: transport, shared-memory layout, analysis output, show model, 2D `ClipTransform` / `TransformReact`, `BlendMode::Replace`, 15 `EffectKind` variants, control events |
| `mosh-ipc` | shared-memory rings, per-slot seqlock |
| `mosh-tap` | the VST3 plugins **ilanaVisual Tap** (master, pass-through) and **ilanaVisual Control** (MIDI), vendor Ilana Audio, one bundle `ilanaVisual.vst3` |
| `mosh-capture` | WASAPI loopback, Line-In, and Mic capture + off-thread COM-safe device enumeration |
| `mosh-analysis` | causal features, beat grid, intensity model, tempo tracker, `mosh-analyze` CLI |
| `mosh-show` | Session, Arrangement, energy-tiered Autopilot (anti-repeat history, `BUILD_START` tension ramp, intent-based transitions, secondary-layer `accent_gain` swell), follow actions, seeded procedural looks, RON projects |
| `mosh-als` | Ableton `.asd` warp-grid parsing and companion audio transport interpolation |
| `mosh-midi` | APC mini mk1/mk2 LEDs, hot-plug MIDI, live MIDI Learn, Control-plugin notes, external 24-PPQN MIDI Clock (`0xF8` / Start / Continue / Stop / SPP) sync |
| `mosh-video` | Media Foundation overlay video decoding + HAP/HAP Alpha/HAP Q `.mov` BCn demuxing |
| `mosh-shaders` | 34 extracted web WGSL modules + native WGSL modules (`47` `.wgsl` files) compiled to SPIR-V; the layer uniform layout |
| `mosh-render` | Vulkan core (`ash`): GPU adapter preference, shared `VkPipelineCache`, targets, pipelines, compositor (6 blend modes + 2D transforms), swapchain, async readback, flash limiter |
| `mosh-visuals` | one layer = scene / fluid / particles / camera / text / overlay -> datamosh (freeze/bloom) -> 15 effects (one pass) -> transition; Adjustment & Mask stack; 22 Style scenes across 8 packs |
| `mosh-app` | the app, `ilanaVisual.exe` (UI in `docs/ui/README.md`): OpenGL/egui control window (monitor-rate paced `30..=240 Hz`, painted on change; Arrangement/Session, Perform/Edit, Browser/Detail/Output Monitor, live in-place edits, `PowerProfile` `Auto`/`Battery`/`Balanced`/`Performance`, `MIDI` clock sync indicator, Song Player, MP4+AAC recorder, Spout2/SHM output); starts in `Output: Off` with explicit Windowed/Fullscreen display routing; `mosh-feed` streams audio into shared memory as the Tap plugin would |

### Build, test, and run

```
cd native
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p mosh-app
cargo run --manifest-path crates/mosh-tap/xtask/Cargo.toml -- bundle mosh-tap --release
#   -> native/target/bundled/ilanaVisual.vst3; install via Settings -> Install Ableton Tap VST3 Plugin
#      or copy into C:\Program Files\Common Files\VST3 (Live lists ilanaVisual Tap and ilanaVisual Control
#      under Ilana Audio)
```

`scripts/package.ps1` builds the release and zips it with the plugin and the font licences for another
PC (`target/package/ilanaVisual-<version>.zip`). Release notes, and what is still unverified:
`native/CHANGELOG.md`.

Run it: `target/release/ilanaVisual.exe [project.ron | track.<audio> | track.asd] [--fps 60] [--gpu auto|discrete|integrated]`
(no argument: default Autopilot show over 16 scenes, or the last show with Settings > Startup on; starts in `Output: Off` internal monitor mode — choose
Windowed or a Display in the top-bar `Output` menu or press `F11` / `Alt+Enter`). `--fps` caps the stage's
frame rate (`0` = uncapped within Performance tier, default `60`): the stage presents in FIFO, so without a
cap a 120 Hz panel draws 120 frames a second, twice the rate the budget is written for. `--gpu` selects
the Vulkan adapter preference (`auto`, `discrete`, `integrated`). The wait uses a high-resolution waitable
timer, not `Sleep` (Windows quantises that to the 15.6 ms system tick: 12 waits of 10 ms take 123.3 ms with
the timer, 31 ms each without). Without Ableton, `target/release/mosh-feed.exe "<track>.wav" [--bpm 93] [--start-s 30]`
plays a track into shared memory with a beat-accurate transport, silently, so the app runs in plugin mode.

Needs Rust 1.99 (MSVC; `native/rust-toolchain.toml`) and, for GPU tests with validation, the
Vulkan SDK (1.4.363.0 on the reference machine). `cargo test --workspace` is the native gate;
`npm test` (`node scripts/gate.mjs --run`) stays the legacy web gate.

The whole frame can be measured without a window:
`cargo run --release -p mosh-visuals --bin mosh-budget` builds the stress project's layer stack and
the compositor exactly as the app does, drives 300 synthetic frames at 1920x1080 (and then at
2560x1600) and prints per-pass GPU milliseconds, the total's median and p95, render-thread CPU per
frame, and the GPU memory the stack holds. No window is opened, so it is not the on-battery
number — it is the same work minus presentation.

### Measured so far

| what | number |
| --- | --- |
| **native + web gate (`8eb0661`)** (`cargo clippy`, `cargo test --workspace`, `mosh-app` release, `node scripts/gate.mjs --run`) | `clippy`: 0 warnings/errors; `cargo test --workspace`: **701 passed, 0 failed, 8 ignored** (80 suites); release `ilanaVisual.exe` built; web gate: **13/13 goldens, 0 differing px, CPU 13.68 ms/frame, 0 page/validation errors, 0 skips** |
| **Ableton -> app** (Live 12, Tap on the master, by the performer) | works: the app switches to plugin mode and follows the set |
| control window frame (Fable's UI, release, 1280x800, browser + detail open) | 1.0-1.4 ms best of 5 (1.6-3.2 ms on a busy machine), only on change; idle: no repaint |
| **first windowed run of Fable's UI** (stress project, one screen) | works: both views, browser, detail panel, stage beside the controls; to fix (sent back): control window taller than the screen, opacity controls cut off with 4 layers, a 176 ms render-thread hitch at start (all thumbnails at once), preview readback 5-7 ms per capture |
| **second windowed run of Fable's UI** (#57, stress project, mosh-feed at 163 BPM, laptop panel) | windows inside the work area (controls 1485x1516, stage 1075x655 beside them); layer headers fit with opacity bars; renderer built once (2339 ms, logged, not counted as a frame); preview readback 0.026 ms of render-thread time instead of 11.4 ms (async, 160 px at 10 fps); thumbnails one per frame at +0.05-0.06 ms; 451 MB working set. Still to fix (sent back): the 4th layer column needs a sideways scroll at this width, the detail panel's effects column is cut off, and the first second still logs render thread 6.97 ms / GPU 7.57 ms |
| **third windowed run of Fable's UI** (#59, same setup) | all four layer columns in view at 1485x1516 (119.75-point columns); the detail panel pages between Parameters and Effects below 1052 points; browser groups fold (Legacy folded by default); the first 120 frames after a renderer build are one `warm-up:` line (render thread mean 1.69 ms, GPU mean 8.69 ms) instead of budget lines |
| **windowed run of the web-faithful datamosh** (stress project, Mosh 0.8/0.6 on two clips, mosh-feed at 163 BPM, stage 1075x655) | the stage shows block-structured smear (8x8 blocks carried along the motion, colour residuals painted onto the old picture) where the old pass showed a soft crossfade trail; warm-up GPU mean 7.27 ms, then one budget line at 6.25 ms (the known stress-project gap, not worse than before) |
| default show and new scene clips datamosh (as the web's Auto Arrange and `newBlock`) | every default clip carries Mosh 0.35 (kaleido) .. 0.95 (swarm), 26 of 32 enter on a Datamosh (1-4 beats, the rest Cut); a scene dragged in from the browser starts at Mosh 0.6 + Datamosh 2 beats (fluid 0.5); overlay, camera and text start clean. Autopilot driven for three bars puts the Mosh slot and a Datamosh transition on the layer. Reviewed by GLM-5.3 Flash; zeroing the amounts or cutting every entry fails 3 tests each |
| **windowed run of the default show** (no project, Autopilot, mosh-feed at 163 BPM, 22 s in) | the stage is wall-to-wall block mosh: 8x8 blocks carried and recoloured by the residual, the underlying scenes no longer readable; warm-up GPU mean 2.60 ms, no budget line. Heavy by design of the web's leak (0.004 a frame above m 0.67); whether the default amounts should be lower is a taste call left to the human |
| text layer #61 (continuous field, GPOS kerning, wrap) | one distance field per line from cached glyph tiles (no cell clipping); Unbounded / Grenze Gotisch / Space Grotesk; GPOS PairPos kerning (Space Grotesk AV -0.055 em, To -0.103, Ty -0.079); word wrap with a 7-line / 600-char cap, char-safe on multibyte text; typing 18..59 chars worst 1.0 ms (isolated), first use of a 20-char text 8-21 ms, repeat 0.0004 ms, GPU pass 0.14 ms at 960x540. Reviewed by DeepSeek then GLM-5.3 (kerning mutation-verified) |
| **windowed orientation run** (text over a test video: red top band, blue bottom band, yellow mark upper-left) | the word reads upright on the stage; the **overlay video is upside down** (blue on top, mark in the lower third), left-right correct. Cause: overlay, HAP and camera shaders assume two flips on the way to the screen, there is one (the compositor). |
| overlay, HAP and camera upright (O-orient, merged 61fb446) | the three shaders no longer flip v; `tests/orientation.rs` composites LayerTarget -> Compositor -> OutputImage for overlay BGRA, HAP1, camera and text (red top band at output row 0, blue at the bottom, marker upper-left), and fails on the old shaders (GLM-5.3 Flash reproduced). Windowed rerun: the test video plays upright (red top, mark upper-left) and the webcam is upright |
| scene & clip-thumbnail orientation (merged 23f03c7) | `wrap_stage_y` flips `@builtin(position).y` in place (preserving line numbers) for web, style, and custom scene shaders (skipping lookup tables), and `ReadbackSource.flip_y` flips target readback so clip thumbnails match the stage; `tests/orientation.rs` 7/7 pass (overlay, HAP, camera, text, scan, spectrum, custom scene, clip thumbnail), 0 validation messages |
| sigil text look (L-text-3 `3ab85d6`, L-text-4 `9b822e4`) | uppercase Grenze Gotisch, whip thorns 0.24-0.60 of a line's height with needle tips, S-curves and barbs (up to 20, kept clear of other words, spaces, and flanking marks), a mirrored bramble mark either side, seeded by the text; GPOS kerning sums across lookups; path-length reach bound instead of chord length; single words up to 18 advances stay on one line ("ilanaVisual" no longer hard-breaks); uniform reflection test pins every member offset; mirrored-mark GPU draw test passes. Sigil pass 0.96 ms vs clean 0.68 ms at 1080p |
| Vulkan enumeration retry & uniform cap (N-render-incomplete `f33d04d`) | retries `VK_INCOMPLETE` across 6 Vulkan enumeration calls (instance/device extensions, devices, queues, surface formats, present modes, swapchain images) and raises `MAX_UNIFORM_BYTES` from 1024 to 4096 |
| **app wiring** (#60: camera, text, HAP, Adjustment/Mask, stem taps; windowed, stage 1075x655, 163 BPM feed) | camera clip shows the live webcam; a Mask layer lights the text only where the sigil halo is bright; an Adjustment (Negative + Mirror) inverts and mirrors the whole stack below it. Steady state over 20 one-second windows (`ILANAVISUAL_BUDGET_LOG=1`): camera + mask + text + adjustment 0.32-0.66 ms render thread, 8.3-10.7 ms GPU (stack waits included) vs the stress project's 0.56-0.95 / 7.4-9.3 ms in the same window. Text draws upside down (fixed in L-text-2); HAP and stem taps not yet run with a real HAP file or Tap instances in Live |
| **stress project**, `mosh-budget`, offscreen release, **1920x1080 output, 960x540 layers**, 300 frames (`4e1bff5`, `--warmup 120`, AC 100%, sustained boost clock) | **GPU median 3.78 ms, p95 5.20 ms, max 5.81 ms** (steady frames: median 3.72, p95 4.69; 2-beat 4-layer crossfade frames: median 5.05, max 5.81 — all 300 frames under the 6 ms budget; vs 4.93 / 6.40 ms on `080a140` and 7.55 / 9.16 ms before optimization); `mosh feedback` 0.57 ms, `numogram` 0.53 ms, `mosh motion` 0.48 ms, `fx_effects` 0.48 ms, `composite` 0.46 ms, `tr_mix` 0.88 ms/crossfade; render-thread CPU median 1.06 ms; 148.0 MB of targets and textures |
| **stress project**, same bench at **2560x1600** (the laptop panel, 1280x800 layers, `4e1bff5`, `--warmup 120`) | **GPU median 7.10 ms, p95 10.48 ms** (steady 6.95 / 8.58; crossfade 9.84, max 13.04; vs 9.02 / 11.52 ms on `080a140` and 11.54 / 14.11 ms before optimization); CPU median 1.02 ms; 263.7 MB |
| **stress project windowed on the laptop panel after V-budget** (2560x1600, 60 fps cap, release, on AC at 100%, display on) | GPU 7.2-8.5 ms per frame (one 11.8 ms sample), render thread 0.34-0.74 ms, process 8.7% of one core, 460-463 MB working set |
| stress project on the laptop panel, windowed at 120 Hz, before the frame cap and the profile (release, 2.6 Mpx panels, FIFO) | GPU 20-24 ms per frame, render thread 1.0-1.7 ms, process 18% of one core, 593 MB — twice the pixels and twice the frame rate of the budget's case |
| **clips without an early keyframe** (H.264 files that skip a timestamp and flag their first keyframe 8-10 s in) | froze for 7.8-10.3 s at the start and after each loop wrap, because a frame slightly ahead of the playhead looked like a jump backwards; four real files now show the right picture throughout at 45 and 60 calls/s. The reverse and its cost on the render thread are the next row |
| **overlay video on its own thread, decoded on the GPU** (`mosh_video::VideoPlayer`) | the render thread only picks up the picture that is due: 0.01-0.03 ms p95 per call with three clips at once, worst 1.2 ms (a reverse cost it 200-450 ms). Ping-pong keeps the clip's own rate both ways, on a 1080p30 clip and two 960x540 clips. 1080p H.264 decode + RGB32 3.7-5.4 ms per frame instead of 19.7 (Direct3D 11, software fallback). Memory: up to about 380 MB of decoded pictures while a 1080p clip ping-pongs, given back 2 s after it stops. Clips tagged full-range now get the right black and white levels; in software they do not |
| **show lock** (`tests/ui.rs`) | locked, a press, drag and release every 61x23 points over both views at 800x600, 1280x800 and 1920x1080, and 14 shortcuts, produce 0 commands and 0 requests |
| **log file** (`%APPDATA%\ilanaVisual\logs`, Help > Open log folder) | every note, error and panic with a backtrace; six runs kept, 2 MB per run at most; a file without its closing line is a run that died or was killed |
| **first app run**, loopback, nothing playing (release, integrated GPU, laptop screen only) | GPU 0.70-0.75 ms, render thread 0.05-0.11 ms per frame; process about 5.5% of one core; 322 MB |
| **app + mosh-feed**, "reza pedia" (93 BPM) from 0:30 for 54 s | plugin mode, 93.0 BPM, bars advancing, Autopilot changed scenes; GPU 0.77-1.53 ms, render thread 0.08-0.19 ms; process about 5.6% of one core; 285 MB |
| `IpcWriter::push_block`, 256 stereo frames | median 200 ns, p99 500 ns, 0 allocations / 10 000 |
| Tap + Control callback without the shared-memory write (release) | median 400 ns per 256-frame block, 0 allocations / 10 000 |
| plugin -> shared memory -> app reader | one block + transport + MIDI note round-trip exact (test) |
| `Analyzer::push`, 256 frames (release) | median 25.4 us, p95 33.1 us, 0 allocations after warm-up |
| loopback tempo tracker, click tracks 93/120/140 BPM | locked within 8 s to +-0.5 BPM; worst beat 5.1 ms off (18.7 ms through the analyzer) |
| loopback tempo tracker, tuning tracks (90 s each) | 93.01 (93), 139.98 (140), 136.90 (137), 174.06 (87: locked at double) |
| `Analyzer::push` with the tracker on (release) | median 15.7 us, p95 23.2 us; max 2.1 ms once per 0.5 s (the tempo search) |
| Vulkan device | "AMD Radeon(TM) Graphics" picked by default; 0 validation messages in every GPU test |
| loopback capture | 185-187 blocks/s at 48 kHz, within one block of wall time |
| overlay decode (160x90 fixture, debug) | 0.18 ms/frame |
| 16 web scenes at 960x540 (debug, integrated GPU) | all lit at 3 levels x 3 seeds (144/144 draws), 0 validation messages; 0.10-0.32 ms each; Numogram 0.63 ms (was 3.48, pixel-identical) and Swarm 0.24 ms per frame (was 2.04, 0.11/255 worst difference) since V-perf |
| datamosh refresh (I-frame) | the web's `decide()` rules: first frame, a playback jump, a Cut or Strobe clip entry, Mosh at 0; a Crossfade entry is a plain P-frame and a Datamosh or Melt entry carries the old picture (skip the residual, Mosh forced to 0.9 for the transition); no bar or drop resets. Through `draw_layer`: Datamosh/Melt entry keeps the old picture (new bar 0/255), Cut gives the new one exactly (255/255, 0 off) |
| datamosh P-frame vs the web (CPU oracle of `WG_ME`/`WG_FB`/`decide()`, `tests/mosh_oracle.rs`, 320x180) | residual + leak (1-m)^5 floored at 0.004, gain 1+2.2m, per-block nearest vectors, coarse above 0.85. GPU/oracle: smear 0.0490/0.0458, inside the moving square 0.4895/0.4776, carry +1/+4/+8 0.2945/0.2903/0.2904 vs 0.2954/0.2916/0.2919, leak floor 75/72 frames to converge, 1-px matcher case 0.0120/0.0135; the oracle catches 7 of 8 deliberate mutations (not per-pixel linear vectors). Before: smear 0.0043, carry 0.0000 at +1, Mosh 1.0 froze |
| datamosh, one layer (release, integrated GPU) | 0.640 ms at 960x540 (motion 0.068, feedback 0.351, last-source copy 0.221), 1.079 ms at 1280x720; a static picture stays exact (0/255), a moving bar is carried ahead by the gain; a slot rebuild (window resize) forgets the buffer (26.9 -> 0.0/255) |
| datamosh motion estimate, 4x4 block subsample vs the full 8x8 search (V-budget) | 236 of 240 vectors identical over 6 frames of a moving bar; the pass went 1.56 -> 0.36 ms per layer per frame at 1080p |
| fluid visualizer, one layer at 1280x720 internal (debug) | 0.80-1.12 ms (17 passes, 8 pressure iterations); 10 000 noisy frames with no NaN |
| effects lane, all 8 effects in one pass at 960x540 (debug, integrated GPU) | 0.91-1.01 ms; amount 0 is the exact identity (0 of 9216 pixels change) |
| Strobe at 16 requests/s for 1 s | 3 flash starts (limiter) and 3 luminance jumps (read back) |
| overlay video, 1080p (debug, integrated GPU) | recorded inside the frame (1 submission per frame): 0.12-0.22 ms CPU per frame (was 1.7-2.6 ms of waiting); 0 new GPU allocations over 600 frames |
| compositor, 4 layers, 1920x1080 (V-budget) | one pass instead of one per layer: 1.02 -> 0.69 ms, and it writes the swapchain image directly, so the 16F copy of the frame and its blit are gone (1.2 ms and 16 MB at 1080p) |
| Adjustment and Mask layers (L-stack, 1080p, offscreen) | plain stack 1.02 ms (unchanged: same pass, 0/6144 pixels differ); a Mask adds 0.009 ms; an Adjustment adds 2.7 ms (composite below, then its mosh and effects; 63 MB of intermediates, allocated on the first adjustment only). Negative 1.0 over two layers inverts both (worst error 0) |
| overlay CPU per 1080p video frame (release) | recording 0.058 ms; the `set_frame` memcpy of the decoded BGRA frame 0.76-1.0 ms, the larger cost with full-HD H.264/HEVC video; HAP avoids it (next row) |
| camera layer (L-camera, the laptop's "USB2.0 HD UVC WebCam", 1280x720) | 30.3 frames/s captured on its own thread, newest frame wins; render-thread recording 0.08-0.35 ms median; draw pass 0.16 ms at 1080p (same as the video overlay); first picture 4.8-6.4 s after the camera is chosen (Windows format negotiation; the layer stays black meanwhile, never blocks) |
| **HAP overlay video** (O-hap: HAP, HAP Alpha, HAP Q, HAP Q Alpha in .mov; BC1/BC3/BC4 uploaded compressed, no CPU decode) | 1080p frame read + Snappy 0.54 ms (release); 0.99 MB uploaded per frame instead of 8.3 MB; GPU memory per layer 2.97 MB instead of 23.7 MB; straight alpha in, premultiplied out (50% red over blue reads back [128,0,127]). Tested with generated files only, not yet a file from a real HAP encoder |
| particle layer (L-particles, 960x540) | 0.83 ms release at the default count (~270 particles; 1.2-2.0 ms at the maximum count); a kick lifts the light +262%; 5 000 noisy frames stay finite; particles are texels drawn by gathering (the renderer has no compute or instancing) |
| datamosh freeze/bloom (`MoshPass::set_freeze`, `bloom_freeze`) | matches web `gpu.js` / `engine.c:349`: while frozen (`TransitionKind::Melt` or `EffectKind::Mosh` `param` bloom with `bar_phase > 1.0 - bloom * 0.5`), skips `mosh motion`, multiplies `mvScale *= 1.02` per frame (capped at `64.0`), and forces `skipres`, resetting `mvScale = 1.0` on unfreeze/I-frame. GPU integration tests (`tests/mosh.rs`): 10 frozen frames reach `mvScale 1.2190`, `51.2/255` drift, motion pass skipped during freeze and resumed on unfreeze, 0 validation messages |
| style packs (S-abstract #58: 16 abstract scenes in 6 packs) | worst median 0.25-0.26 ms at 960x540 (release); no scene clips more than 2% of its pixels to white; every control of the Sigil and Smear scenes moves its picture (tested). The synthwave horizon, holo globe, aqua hills, broken CRT and ASCII raster are gone; sigils are thick chrome rods, the glitch scenes are luminous smears, and Aura Mesh, Contour Field, Glass Refract, Foil Fold and Silk Ribbon are new |
| novel style packs (Hyper + Wave: 6 scenes in 2 packs, `styles/novel/`) | `Poincare Tessellation` (0.114 ms), `Hopf Fibration` (0.218 ms), `Kleinian Apollyon` (0.232 ms), `Chladni Cymatics` (0.220 ms), `Quasicrystal Lattice` (0.222 ms), `Tensor Streamlines` (0.221 ms) at 960x540 release (empty pass 0.046 ms; worst 0.232 ms < 0.500 ms budget); 0.00% clipped white across all 6 previews; all `p0..p7` controls active and beat-reactive without strobing (`tests/styles_novel.rs`, 5/5 pass, 0 validation messages). Stress `mosh-budget --warmup 120` at 1080p: median 3.001 ms, p95 3.881 ms, max 4.732 ms, CPU record 0.729 ms, 148.01 MB |
| retro web scenes (Grid, Glyph rain, Scan, Punch cards) | moved to a Legacy browser group, last and folded; still load in old projects; the default project's Autopilot grid uses Aura Mesh, Contour Field, Glass Refract and Silk Ribbon in their place |
| stage frame rate cap | `--fps` (default 60): at most 60 frames a second on a 120 Hz panel, one high-resolution wait per frame, no spin; a stale deadline resyncs instead of bursting |

Intensity (since #46): levels now follow the music. "reza pedia" from 0:00: level 2 through the
intro (bars 1-8, about -27 dB), 3 then 4 when the beat comes in, 4 through the loud part, down
to 1 in the breakdown at bar 41; on all 16 tracks, 15 use at least 3 levels and every level change
is at most one step per bar. The app also starts a fresh analyzer when the input switches
(loopback before Live plays -> plugin), which otherwise pushed that intro to level 4 in four bars.
Sections and drops (since #56, no hand labels): the analyzer finds section boundaries causally
(mel novelty against the last 4 bars plus a level step, snapped to 4-bar phrase lines, confirmed
within 1-2 bars) and ranks each section's energy against the sections heard so far; a drop needs
a >= 4.5 dB rise on the downbeat half of the bar after a build or a low-end gap. On the 16 tuning
tracks: sections more than 3 dB apart are ordered correctly 92% of the time (was 80%), the loudest
section reaches level 4 on 10 of 16 tracks (was 0), drops land on one of the biggest energy rises
in 9 of 12 cases (was 2 of 10). "reza pedia": bars 9-23 now average level 3.0 and bars 24-39 level
4.0 (both were ~3.9). `Analyzer::push` stays at 32-37 us per 256-sample block (release), 54-90 us
with drum and bass stems fed through `push_stem` (budget 200 us).

Budget status (`4e1bff5`): after `080a140` (ring-outward motion search + zero-copy ping-pong
`prev_src`) and `4e1bff5` (`LOAD_OP_DONT_CARE` + `UNDEFINED` transitions for full-screen
overwrite passes, fast-path `mirror` in `mosh_feedback.wgsl`, symmetry-folded `numogram.wgsl`,
and exact `textureLoad` paths in `fx_effects.wgsl` and `tr_mix.wgsl`), the 1080p stress project
meets the 6 ms GPU budget on AC sustained boost clock (`--warmup 120`: median 3.78 ms, p95 5.20 ms,
max 5.81 ms across all 300 frames including the 60 four-layer 2-beat crossfade frames at median
5.05 ms). Per-pass breakdown at 1080p: `mosh feedback` (0.57 ms), `numogram` (0.53 ms),
`mosh motion` (0.48 ms), `fx_effects` (0.48 ms), `composite` (0.46 ms), `overlay.upload`
(0.42 ms), fluid solver + present (0.37 ms), `overlay.video` (0.20 ms), `tr_mix` (0.88 ms on
crossfade frames). Note: short bursts (`--warmup 30`) can still catch AMD iGPU DVFS P-state dips
(~14 ms spikes for ~30 frames); on-battery clock behaviour is not yet measured. `mosh-budget`
prints that table; `mosh-stress-project out.ron <video>` writes the project.
Memory: `mosh-budget` reports 148.0 MB of targets and textures at 1080p (110.7 MB across 4 layers
with ping-pong `scene`, `mosh`, and `effects` targets plus single-image `transition` and saved
transition frames, 23.7 MB overlay texture + staging, 7.9 MB output, 5.6 MB visuals) and 263.7 MB
at 2560x1600, plus the driver's swapchain (~25 MB at 1080p, ~49 MB at 2560x1600) and the app's own
heap; the windowed process working set was 593 MB at 2560x1600 before V-budget and 460-463 MB after
(under the 500 MB budget, with one video).

Not measured yet: live on-battery GPU/power timings, a multi-monitor stage run, a full Ableton
Live + stem taps session, latency from audio to picture, playback of a real externally encoded HAP
`.mov` file, and hand-marked drop tuning on the local tracks folder.

### Tuning audio

The intensity rules are tuned on 16 of the performer's tracks, kept outside the repo in
`C:\Users\ilanf\moshloom-tracks` (never committed). Tempos come from Ableton's `.asd` files:
each holds the warp markers as (seconds, beat) pairs, and every track starts on beat 1 at 0:00;
the two tracks with a tempo in the file name match exactly (140 and 87). They are listed in
`tempos.toml` in that folder. `mosh-analyze <file> --bpm <n> --propose` writes proposed marks;
the first run on four tracks proposed too many drops (6-8 per track, some on consecutive bars), so
the rules are not tuned yet: that waits for hand-placed marks.

---

## Legacy Web App (Deprecated Reference)

Audio-reactive datamosh visualizer with a block timeline (legacy browser build — no new features are added here).

- **wasm (C)** is the brain: audio analysis, tempo, the timeline, and every per-frame decision
  (which block, I-frame or not, freeze, strobe, glitch ops). `plan(f)` returns that as floats.
- **WebGPU (WGSL)** draws the pixels: 16 scene shaders, block-matching motion estimation,
  a stable-fluids solver that can stir the mosh, the mosh feedback pass, and the output pass.
- If WebGPU is missing or the device is lost, the app falls back to the CPU renderer in the
  same wasm (`render(f)`), which has the first 8 visuals only.

Files
- `engine.c`        engine (freestanding C, no libc); `build.sh` / `build.bat` build `engine.wasm`
- `gpu.js`          WGSL shaders and the WebGPU frame loop
- `index.src.html`  UI; `pack.py` inlines gpu.js and the base64 wasm into `index.html`
- `test.mjs`        CPU harness: synthetic features, full render, determinism replay
- `gpu_test.mjs`    headless-Chromium harness: renders through WebGPU to an offscreen texture
- `scripts/make-fixtures.mjs`  regenerates the committed test fixtures (not part of `npm test`)
- `scripts/gate.mjs`  reduces an `npm test` log to the gate line

## Setup

```
npm install
npx playwright install chromium
```

`npm install` brings the two muxers that `pack.py` inlines plus Playwright. Building
`engine.wasm` needs `clang` and `wasm-ld` (LLVM): on Windows `winget install LLVM.LLVM`,
then use `build.bat`; on a POSIX shell use `./build.sh`. A prebuilt `engine.wasm` is
committed, so the app and the tests run before the toolchain is installed.

Build and pack: `npm run build` (finds `clang` on PATH, in `%ProgramFiles%\LLVM\bin`, or
via `LLVM_BIN`; then runs `pack.py` with `python`). `build.sh` and `build.bat` are the same
command by hand. Use `python`, not `python3` — on Windows `python3` may be a Store stub.

## Tests

```
npm test
node scripts/gate.mjs --run      # npm test, logged to out/gate.log (UTF-8), reduced to one line
```

There is no hosted CI: GitHub Actions is off and every gate runs on the self-hosted machine.
`gate.mjs --run` prints the line AGENTS.md rule 3 asks for and exits 0 PASS, 1 FAIL, 2 truncated:

    gate: PASS · goldens 13/13, 0 differing px · CPU 13.73 ms/frame · page errors 0 · validation errors 0 · skips: none

It FAILs on any differing pixel, page or validation error, `FAIL` line, non-zero `npm test`
exit, any skip at all, and on a committed `index.html` that
`pack.py` would not reproduce (pretest re-packs, so a working-tree diff afterwards is a stale or
hand-edited file). `node scripts/gate.mjs <log>` gates a saved log; PowerShell-redirected logs are
UTF-16 and are decoded. `node scripts/gate.test.mjs` pins the parser to eight real logs in
`scripts/testdata/`.

**One GPU run at a time, enforced.** `gpu_test.mjs` takes a lock in `~/.moshloom` (shared by every
checkout and worktree of the user) before it launches a browser: `--hardware` takes the exclusive
`gpu.lock`, every other run its own `sw.<pid>.lock`. A run that would overlap prints
`gpu lock: refused ...` and exits 3 without starting Chromium; a lock whose pid is dead is removed.
`node gpu_test.mjs --lock-self-test` checks this without a browser (10 cases).

**No wait is unbounded.** Every `page.evaluate`, `waitForFunction` and `goto` in `gpu_test.mjs`
has a budget (60 s to boot or evaluate, 120 s to render or export, about 5 times the measured
duration with a 60 s floor). A timeout names the section and what it waited for, closes that page,
and fails the run: it never hangs and never becomes a skip. The run ends with a `bounded waits:`
line listing the slowest wait of each kind against its budget.

The suite also checks the timing grid right after the first feature load, on a fresh main page and
a fresh worker page, against constants (`grid order, main, f30 scene A clock 1.638, ...`), because
a main-vs-worker comparison cannot see a fault both sides share. It checks the stats overlay in
both modes (`stats main: ...`, `stats worker: ...`, including 0 worker messages after the panel
closes).

- `pretest` re-packs `index.html` so the tests always run against the current sources.
- `test.mjs` renders 3,840 frames of the CPU path at 640x360, reports ms/frame, then replays
  from a reset and fails on any frame that changed between runs, or on a mostly black run.
- `gpu_test.mjs` launches Chromium with SwiftShader WebGPU, renders through the
  `window.__MOSH_OFFSCREEN` hook (headless loses the device when presenting to a canvas),
  and exercises media clips, a custom shader (good and deliberately broken), all nine
  effects, the fluid solver (including a seek-replay determinism check) and thumbnails. It
  exits non-zero on any WebGPU validation error, page error or blank frame. Output lands in
  `out/`, and the scene/effect frames are compared against `fixtures/golden/` at tolerance 2
  and 0.2% of pixels (`--no-golden` skips that, `node scripts/imgtest.mjs` runs it alone).
  The fluid frame is deliberately not a golden: a chaotic solver diverges across engine
  rebuilds, so its determinism is covered by the in-page replay instead.
  The suite also exports 45 frames in main mode and decodes the result, failing if the frames
  are black. Export renders into the offscreen texture and reads every frame back, never the
  presented canvas, so it runs on SwiftShader too (`export: 1.02 MB video/mp4 640x360 1.5s,
  decoded luminance 0.273`). A lost device during export is a skip, and an encoder that produces no chunks must fail
  instead of reporting `export done · 0.0 MB`.
  A second part opens a fresh main page and a fresh worker page, runs a worker smoke test
  (init, frames, readback) and compares one readback hash and plan against main. Where the
  machine cannot run worker + GPU it prints a skip with the reason. The same section switches
  modes through the header control, boots `#cpu`, and checks that `rwCall` rejects clearly
  when there is no worker. In worker mode it also exports 45 frames, exports a video clip
  twice and requires the same decoded clip-frame hash, checks worker thumbnails, and resizes
  the worker through the Size control. Thumbnail checks wait for the real condition (every
  block has one, 60 s budget) instead of a fixed sleep: about 0.5-0.8 s instead of 14 s. Two
  fresh worker pages deliver the worker's `device-lost` message and its `onerror` through the
  page's own handlers and require `worker+gpu -> main+gpu`, a new canvas and a lit frame.
  Every long-lived-page section starts by pinning 120 BPM
  and a known project, so a tempo or arrangement left by an earlier section cannot change a
  later result.

### Real-GPU export check

`npm test` uses SwiftShader. Before a milestone, also run the suite on the real adapter:

```
npm run test:gpu:hw
```

That launches **headed Chrome with the real adapter** (no SwiftShader flags) and runs the same
suite. Export is not allowed to skip in this mode. Leave the machine alone while it runs: the
window is headed, and while the machine was in use the results changed between runs with no code
change (see T1c below).

**One live WebGPU window at a time.** On the reference machine (AMD RDNA-2, Chrome 157), a page in
worker mode stops getting GPU readbacks while *another window* shows a live WebGPU page and the
display is on: `queue.onSubmittedWorkDone()` and `mapAsync()` never resolve. Measured with a
45-frame 1280x720 worker export: alone 2.0-6.1 s; a second moshloom window (worker or main mode)
open: never finishes; that window on about:blank: 2.0 s; a non-GPU page in the other window: 4.0 s;
the two pages as tabs of one window: 6.0 s. With the display off or the machine in standby every
case passes, which is how the dd5a5ec gate below came out green. Since H9 (#24) the harness keeps
one moshloom window live: before a section does GPU work it minimizes every other app window over
CDP and prints `windows: N solo switches, max live GPU windows 1`. Pages keep their own contexts,
because the app autosaves to `localStorage` and a shared context would leak state into the
fresh-page sections. Hold the display on during a hardware run (`SetThreadExecutionState` with
`ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED`) so standby cannot freeze it, and quote the
display state with the idle state.

**A stalled readback fails the export.** Since A3 (#23) `gpuCapFrame` gives each readback wait
15 s (`capStallMs`, more than 100x a normal 17-90 ms capture) and then rejects with
`the GPU did not answer a frame readback for 15 s (stage: work done)` (or `stage: map`), so the
status line says `Export failed: ...` instead of `frame 0/45` forever. A test can shrink the budget
with `window.__capStallMs`; an export request carries the page's value to the worker.

The committed goldens were recorded on SwiftShader and are adapter-specific, so the hardware
run skips the golden comparison by default. Pass `--hardware-golden` only if you have baselines
from that adapter and want to compare against them.

Record sizes are not hardcoded: `block_floats()` and `fx_floats()` are exported by the
engine and read by JS and both harnesses, so a change to `Blk` or `Fx` can't silently
desync the writers.

Fixtures (`fixtures/clip.png`, `fixtures/clip.mp4`) are committed. Regenerate with
`node scripts/make-fixtures.mjs`; it must load a `file://` page because WebCodecs needs a
secure context.

## Worker probe (P1)

`node lab/probe/run.mjs` asks three questions in two contexts and asserts the answers rather than
trusting "no error": did a blob worker start, did `navigator.gpu` exist inside it, and did a frame
reach the transferred OffscreenCanvas (checked by reading pixels back).

| context | blob worker | navigator.gpu in worker | frame on the transferred canvas |
| --- | --- | --- | --- |
| `http://127.0.0.1` | yes | yes | yes (readback luminance 0.112) |
| `file://` | yes | yes | yes (0.112) |
| published sandboxed page (Chrome, Windows, AMD RDNA-2) | yes | yes | yes (0.112) |

All three contexts pass, including the published sandboxed page: blob workers, `navigator.gpu`
in a worker and a frame on the transferred canvas all work there, so **worker + GPU is confirmed**
and T1 targets mode 1. The falling-back modes stay in the plan as the recovery path, not as the
expected default.

To re-run the sandbox half, publish `lab/probe/index.html` and read the four values it prints
(`blobWorker`, `gpu`, `drew`, `lum`).

### Render-mode probe (T1b2)

The app can ask whether a worker can present a WebGPU canvas, on a **throwaway canvas**:
`transferControlToOffscreen()` is one-shot, so the real canvas is never spent on a capability
test. That probe is lazy: it runs only when worker mode is requested (`?mode=worker`, `#worker`
or the header control) or when recovery has to decide whether a worker mode is available. Main
mode never starts it at boot, because a cosmetic label must not create a second GPU device or be
able to destroy the main one. The header shows no worker suffix until the probe starts, then
`worker: checking` (and `worker: checking (retry)`), and only an answer gives `WebGPU · worker
ready` or `WebGPU · no worker`.

A timeout is not an answer (P1). The probe worker reports each step it reaches (start, adapter,
device, submit, readback), and progress re-arms its stall timer. An attempt that goes 5 s without
a message is retried once on a fresh worker with 10 s, both under a 15 s cap. Idle, the probe takes
40-190 ms. If both attempts stall, the header says `worker: no answer yet`, `window.__workerGpu`
stays null, and the next Engine-control choice or recovery probes again. Before P1, one slow probe
was cached as `no: probe timed out` and disabled worker mode for the session. Real failures (no
`navigator.gpu` in the worker, worker or transfer refused, an unlit readback, a worker error) are
still cached as `no: <reason>`. `window.__workerProbe` holds `{state, attempt, ms, why}`.

The probe clears a small texture and reads it back, so "no worker" means the worker really failed
rather than a copy being silently dropped. Two lessons are baked into it: `bytesPerRow` must be a
multiple of 256 (an 8-pixel copy at 32 bytes per row is a validation error that leaves the buffer
zeroed), and it installs `uncapturederror` and reports the first message.

The two blockers for dispatching frames are now gone: the renderer takes its wasm instance as a
parameter (`gpuWasm(X)`, so a worker can pass its own) and it owns the project writer
(`gpuSetProject`, which keeps `project` messages non-resetting and is covered by a record-level
test). Moving the writer changed no pixels: all 13 goldens stayed identical.

`?mode=worker` runs the renderer in a worker: its own wasm instance, its own GPU device, a
transferred OffscreenCanvas and the same protocol as the analysis worker. `gpu_test.mjs` opens
the app twice — once main, once worker — runs a worker smoke test, renders the same project at
the same frame indices and compares the readback and the plan:

    main   ?mode=main                     1280x720  hash 2576632446  lum 0.3203
    worker ?mode=worker&offscreen=1       1280x720  hash 2576632446  lum 0.3203   IDENTICAL

Two bugs only appear across that boundary, and both were caught by the comparison rather than by a
missing-error check: the worker never called `X.init()`, so the palette and CA tables were zeros and
every `lut()` returned black (the plan matched bit for bit, which is what localised it to the GPU
side), and `gpuMel` read the page's `nf` global, now `WASM.get_nf()`.

All four run modes can be requested and each renders:

| request | run mode | evidence |
| --- | --- | --- |
| `?mode=main`, header `main`, `#main` (default) | main + GPU | readback luminance 0.325 |
| `?mode=cpu`, header `CPU`, `#cpu` | main + CPU | 2D canvas luminance 0.104 |
| `?mode=worker`, header `worker`, `#worker` | worker + GPU | 0.325, hash identical to main |
| `?mode=worker-cpu` (test hook) | worker + CPU | 0.329 from the worker's own frame buffer |

The published page gets no query string, so the header **Engine** control (`main` / `worker` /
`CPU`) restarts the renderer through the recovery path. A plain fragment also works:
`index.html#worker` or `index.html#cpu`. `?mode=` stays for the automated tests.

`window.__runMode` reports the active one. The worker+CPU mode renders in the worker's wasm and
writes through a 2D OffscreenCanvas, so the CPU fallback keeps working after the split.

### Recovery

`window.__recover(why[, target])` replaces the canvas — a transfer cannot be undone, so recovery
always starts with a **new element** — replays `features`, `project`, `seek` and the current
`frame`, then re-renders. With no target it steps down the mode list; with a target (the header
Engine control) it restarts into that mode. If the target is worker + GPU and the probe has not
answered yet, this is where the probe runs:

    before: worker+gpu
    after : main+gpu  canvas swapped, G.ok, frame rendered, no page errors

The worker's own `device-lost` message and the worker `onerror` call the same function. A silent
`terminate()` cannot be made to look like a crash, so `npm test` delivers both triggers through the
handlers the page installs on `rw`, each on a fresh worker page:

    recovery device-lost: worker+gpu -> main+gpu, new canvas, lum 0.6111 (G.off texture), page errors 0, validation errors 0, recovered in 434 ms (budget 120000 ms)
    recovery onerror: worker+gpu -> main+gpu, new canvas, lum 0.6696 (G.off texture), page errors 0, validation errors 0, recovered in 443 ms (budget 120000 ms)

The wait for recovery uses the 120 s render budget. A recovery that does not finish in time
fails as `recovery <trigger>: __runMode is still worker+gpu after 120000 ms`, not as a wrong
step-down. Before H8 a 45 s wait was swallowed, and a slow recovery on a busy machine was reported
as `stepped down to worker+gpu`. No wait a later assertion depends on swallows its timeout (H8).
A real device loss or a real worker crash is not simulated.

### T1c: export, thumbnails and media in the worker

In worker mode, export runs **in the render worker**. The worker switches to an offscreen
texture, reads each frame back, and encodes it; it owns the muxers, so the main thread only
supplies audio PCM and video frames. Thumbnails also render in the worker (`thumb` message),
and the Size control sends a `resize` to the worker instead of touching the transferred canvas.

Video clips are requested per export frame. The worker computes the clip time from the same
grid the plan uses, quantizes it to the export frame rate, and asks the main thread for that
frame. The main thread seeks the video, draws it to its 2D canvas and transfers an `ImageBitmap`.
Two exports of the same clip project decode to the same frame hash. The worker wasm, muxers and
OffscreenCanvas are all in the worker body; `pack.py` inlines the muxers once and the worker
source includes that text.

On SwiftShader (`npm test`, main at 6bcd8dd): worker export 1.94 MB 1280x720, decoded luminance
0.111; the clip export lands on hash 1500507020 twice; worker thumbnails 39/39.

**Hardware gate: green at b0eb768 (A3 + H9), display held on, two back-to-back runs.**

| line | run 1 (19:59-20:00, 68 s) | run 2 (20:00-20:01, 69 s) |
| --- | --- | --- |
| main export | 1.02 MB 640x360, decoded luminance 0.273 | same |
| worker export | 1.96 MB 1280x720, decoded luminance 0.11 | same |
| worker clip export | hash 195076583 twice, luminance 0.022 | same |
| main vs worker | hash 3336782791, lum 0.3203, IDENTICAL | same |
| recovery device-lost / onerror | recovered in 320 / 417 ms | 317 / 316 ms |
| stats frame, main / worker | 5.29 / 8.04 ms (gpu timestamps) | 6.47 / 5.45 ms |
| windows | 4 solo switches, max live GPU windows 1 | same |
| result | `ok: 13 frames rendered, no validation errors`, gpu errors none | same |

Idle state: the display was held on; idle 16 s at 19:57, 136 s at 19:59, 94-124 s at 20:01 (input
about 19:59:30). Before H9, every hardware run of main at ccdd626 failed (6 of 6: 3 with the
display known to be on, 1 frozen by standby) - worker export and device-lost recovery readback timed
out at 120 s - and dd5a5ec hung at worker export in 2 of 2 runs with the display held on (killed at a
1200 s cap). With the display off, dd5a5ec and every merge up to 80b9096 passed (7 of 7 runs). So
the dd5a5ec result below was the display state, not that code.

**Earlier: green at dd5a5ec, two back-to-back runs, identical numbers (display state not recorded;
see above).**

| line | run 1 (19:49-20:02) | run 2 (20:02-20:11) |
| --- | --- | --- |
| main export | 1.02 MB 640x360, decoded luminance 0.273 | same |
| worker export | 1.96 MB 1280x720, decoded luminance 0.11 | same |
| worker clip export | hash 195076583 twice, luminance 0.022 | same |
| main vs worker | hash 3336782791, lum 0.3203, IDENTICAL | same |
| recovery device-lost / onerror | worker+gpu -> main+gpu, lum 0.5665 / 0.6217 | 0.5593 / 0.6166 |
| profile | 4.23 ms total, fluid 0.21 | 4.93 ms, fluid 0.27 |
| gate | `PASS · goldens skipped (hardware) · page errors 0 · validation errors 0 · skips: none` | same |

Idle state: no input from 19:52:30 to 20:03:30 (run 1's last 10 minutes); run 2 saw input at about
20:03 and 20:08. The clip hash differs from SwiftShader's 1500507020 because the real adapter
renders the clip differently; it is repeatable within and across runs. Goldens are SwiftShader
references and are not compared on hardware.

History. `npm run test:gpu:hw` on the T1c merge (f4517c3) failed:
the main-mode export (visible canvas) decoded black, luminance 0, and the worker clip export was
not repeatable (3606441599 vs 3996078533); worker export itself was lit (1.96 MB, 0.11). Main-mode
export has decoded black in every hardware run since T1c work began; the last lit one was 0.101.
The same suite on a candidate fix (PR #4) also failed, including a worker export that had been
lit, so on this machine the hardware result currently changes between runs without a code change.
Two changes removed the dependence on the window: since X2 (#7) every export, main and worker,
renders into the offscreen texture and reads it back, and since H4 (#10) the harness decodes
exported files in a separate headless Chromium (`--use-angle=swiftshader`, so the decoded numbers
match the SwiftShader run) instead of inside the headed window.

### Builds, goldens and what "same pixels" means

`engine.wasm` is committed and is the reference for every golden image. `npm test` does not
rebuild it (`pretest` only packs), and `scripts/build.mjs` writes `engine.build.json` with the
hash and the compiler that produced it.

The goldens in `fixtures/golden/` belong to that binary **and to the SwiftShader adapter**
that `npm test` uses. Given the same `engine.wasm` under SwiftShader, renders are bit-identical
across machines and Chrome versions (checked on two machines). A real GPU adapter has its own
precision and colour path and does not match these images, which is why `npm run test:gpu:hw`
skips the golden comparison unless a hardware baseline is supplied. Given the same `engine.c`
rebuilt by a different clang, the mosh frames differ substantially - up to 19% of pixels -
because the feedback amplifies rounding differences into different block matches.
"A different compiler gives the same picture" is false for anything with Mosh above 0.

`gpu_test.mjs` checks the hash first. If `engine.wasm` is not the binary the goldens were recorded
with, it stops with `FAIL: engine.wasm is not the build these goldens were recorded with.` and
prints no image table, because the table would be misleading. To accept a new build, re-record
deliberately with `npm run golden:record` (it prints which images changed and by how much) and
say why in the commit. A missing baseline is a failure; nothing is skipped silently.

The committed binary was built with clang 23.1.5 and the flags in `build.sh` / `build.bat`.

## Stats overlay

Press `` ` `` while playing to toggle a panel with: the run mode and canvas size, frame time, per-pass
milliseconds, the last `analyze()` time, and an estimate of live memory (wasm linear memory, the
decoded audio buffer, the feature arrays, and GPU textures by size and format).

Per-pass numbers come from GPU timestamp queries. They need `timestamp-query`, and in current
Chrome writing a stamp inside a render pass additionally needs
`chromium-experimental-timestamp-query-inside-passes`, which the app requests when the adapter
offers it. Where either is refused — including some Chromium builds — the overlay falls back to
wall-clock time around `onSubmittedWorkDone()` and shows the frame total only. Timestamps are only
recorded while the panel is open.

The numbers always come from the renderer that is drawing. In worker mode the page's own `G` draws
nothing, so the page sends `stats-on` / `stats-off` to the render worker, which sets its own
`G.prof` and, while the panel is open, posts `stats` about 4 times a second (timings, texture bytes,
fluid, error count, size). Closing the panel stops both the recording and the messages. Texture
memory is one formula, `Renderer.texBytes(G)` in gpu.js, used on both sides. The first line names
the run mode (`worker+gpu 1280x720`, `main+gpu ...`). `window.__statsSnapshot()` returns the panel's
numbers for tests. Measured on SwiftShader in worker mode: before, `frame -` and ~70.3 MB (no
textures); after, `frame 145.76 ms (gpu timestamps)` with per-pass lines and ~126.8 MB, the same
texture total as main mode.

The frame time is GPU timestamps whenever the device has `timestamp-query` (A2). Timestamps are
resolved into two readback slots, so a frame never falls back to a wall clock just because the
previous frame's readback is still mapping. Before A2 that fallback timed the whole queue
draining: 200-56,000 ms in worker mode on a real GPU. A device without timestamps gets a per-frame
wall clock and says why (`frame 12.34 ms (wall clock: <reason>)`). If the experimental
inside-passes feature is refused, device creation asks for plain `timestamp-query` alone.
`__statsSnapshot()` carries `tsQ`, `tsWhy`, `frameMsSource` and `frameMsWhy`.

## Adding a visual

Append a fragment shader to `WG_SCENES` in gpu.js (uniforms in `SU`: T, hue, bass,
mid, high, pulse, vari, dens, beat, mel[24], line colours l0..l2; helpers `lut()`,
`mel()`, `melh()`, `ca()`), add its name/colour to `SCENES` in index.src.html, and a
default palette to `DEFPAL` in engine.c (raise the scene limit there and in `pack_scene`).

## Added in this version

- Offline export (`exportVideo` in index.src.html): renders frame by frame, encodes with
  WebCodecs, muxes with mp4-muxer / webm-muxer.
- Undo/redo, named projects in localStorage, tap tempo.
- Downbeat phase and section detection, used by Auto-arrange.
- Block thumbnails.
- Modulation: 3 slots per block, applied in wasm (`eff()` in engine.c). Bloom = periodic
  P-frame freeze.
- Effects lane: Fold, Mirror, Streak, Crush, Zoom, Spin, Echo, Negative, Fluid. Types are
  `0..15`: plan amounts at `PL[480..495]`, their parameters at `PL[496..511]`, and `fxa..fxd`
  / `fpa..fpd` in `FU`.
- Fluid (type 8) is a stable-fluids solver on a fixed 256x144 grid: advect, forces, curl,
  vorticity confinement, divergence, 20 Jacobi iterations, gradient subtract — 27 small
  passes, all inside the frame's single command encoder, so it is still one submit. Its
  velocity field is added to the feedback displacement, so it needs Mosh above 0. Measured
  cost at 1280x720 on an AMD RDNA-2 GPU: **+0.17 ms/frame** (6.52 -> 6.69 ms).
- Custom WGSL visuals (scene ids 17+) and Media blocks for images/video (scene id 16).
- Portable test suite, engine-driven record sizes, `build.bat` for Windows.
- Stats overlay (`` ` ``): frame and per-pass GPU timings, last `analyze()` time, and a memory
  estimate (wasm + audio + features + textures). Falls back to wall clock where the browser
  will not write timestamp queries.
- Strobe rate limit in the engine (12 frames between flashes; `strobe` 3 opts out).
- Export: falls back to WebM/VP9+Opus when the browser has no AAC encoder, and throws on an
  empty result (zero chunks or zero bytes) instead of reporting `export done · 0.0 MB`.
- Fixed: export captured the canvas in the same task as its submit, so every exported frame
  was black on a real GPU. The capture now happens after `onSubmittedWorkDone()`; verified on
  hardware (2.28 MB MP4 at 1280x720, decoded frame luminance 0.13 and 0.29).
- Fixed: the schema constant had been swallowed by a comment, which took out project save, load
  and the Project dialog. Restored, and covered by a new "projects" test section (round trip,
  both stores, migrate, dialog).
- Strobe: a flash is invert then tint again; flash starts are at least 12 frames apart; the
  Strobe transition alternates on the beat (every beat above 75 BPM) unless the incoming block's
  Strobe is set to Fast. Existing projects with a Strobe transition look different above 75 BPM,
  by design.
- Golden images are hash-pinned to `engine.wasm` (`fixtures/golden/meta.json`), recorded with
  `npm run golden:record`, and `fx_fluid` now has a baseline.
- T1b1: analysis runs in a worker with its own wasm instance. The protocol is defined once, in a
  `<script id="proto">` block that is executed by the page and injected verbatim into the worker;
  the worker body lives in `<script type="text/plain" id="analysis-worker">`. Features cross back as
  transferred arrays and are loaded with `load_features(nf)`, then `set_grid(bpm, offs)` derives
  `fPulse`/`fTT`/`fHue` — in that order, or `U.T` stays zero and the picture freezes. If workers are
  refused the app falls back to analysing locally and says so in a toast.
- T1c: export, thumbnails and video clips in the worker. Worker export encodes from an offscreen
  texture with the muxers inside the worker; clip frames are requested per export frame, quantized
  to the export rate, and two exports of the same clip project land on the same decoded frame.
  Worker thumbnails and worker-mode resize are covered by `npm test`. Main-mode export later moved
  to offscreen readback as well (X2, #7).
- T1b2: the render worker (its own wasm, GPU device and OffscreenCanvas) with the same protocol as
  the analysis worker. Worker mode is chosen by `?mode=`, `#worker` or the header Engine control and
  restarts through recovery. The worker probe is lazy (never in main mode at boot), a worker smoke
  test and a main-vs-worker hash/plan comparison are part of `npm test`, and `rwCall` rejects
  clearly when no worker is running.
- T1a: `gpu.js` touches no `document` or `window`. `gpuAttach({doc, offscreen})` supplies both, and
  the renderer's surface is exposed as `Renderer` (init, frame, resize, thumb, addMedia,
  compileShader, probe, reset, dispose). `setProject` and `loadFeatures` were added in R1: the
  feature-loading sequence (arrays, mel, then `set_grid`) exists once, in `gpuLoadFeatures`, used by the
  page and the render worker. The 13 goldens were unchanged by the T1a refactor and by R1.
- Not built in the web app: live audio input, MIDI, desktop packaging. ilanaVisual (above) is
  where those are being built.

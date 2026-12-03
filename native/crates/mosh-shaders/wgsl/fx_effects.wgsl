// fx_effects: the 14-effect post-processing lane in ONE fragment pass.
//
// Bind group 0, mosh-render's fixed fullscreen layout:
//   0 uniform EU (160 B) | 1 inT | 2 sampler (immutable) | 3 histT | 4 sampler (immutable)
//
// `histT` is the effects target itself: the previous frame's effects output, which is what makes
// Echo a trail rather than a second copy of the current picture.
//
// Uniform field order matches `EffectUniforms` in mosh-visuals/src/effects.rs (160 bytes, asserted
// by mosh_shaders::uniform_bytes("fx_effects") in that crate's tests):
//   res, echo_decay, t
//   audio = low, onset, beat_phase, intensity
//   fxa   = fold, mirror, zoom, spin              fpa = fold wedges, mirror mode, zoom dir, spin speed
//   fxb   = streak, crush, echo, negative         fpb = streak bands, crush block, echo decay, inv/tint
//   fxc   = rgb_split, bloom, hue_grade, strobe   fpc = rgb angle/spread, bloom thresh, hue shift, subdiv
//   fxd   = vhs, ripple, strobe_phase, pad0       fpd = vhs density, ripple freq, strobe_hz, pad1
//
// Every amount is 0..1 and 0 is the exact identity: each branch skips or multiplies its own
// contribution by its amount, so an inactive slot cannot move a pixel. Source premultiplied alpha
// is preserved throughout (transparent backgrounds stay alpha = 0).

struct EU {
  res: vec2f,
  echo_decay: f32,
  t: f32,
  audio: vec4f,
  fxa: vec4f,
  fxb: vec4f,
  fxc: vec4f,
  fxd: vec4f,
  fpa: vec4f,
  fpb: vec4f,
  fpc: vec4f,
  fpd: vec4f,
};

@group(0) @binding(0) var<uniform> E: EU;
@group(0) @binding(1) var inT: texture_2d<f32>;
@group(0) @binding(2) var smp: sampler;
@group(0) @binding(3) var histT: texture_2d<f32>;
@group(0) @binding(4) var smp2: sampler;

const PI: f32 = 3.14159265;
const TAU: f32 = 6.28318530;

fn tx4(uv: vec2f) -> vec4f { return textureSampleLevel(inT, smp, uv, 0.); }
fn lum(c: vec3f) -> f32 { return dot(c, vec3f(0.299, 0.587, 0.114)); }

fn hash12(p: vec2f) -> f32 {
  var p3 = fract(vec3f(p.xyx) * 0.1031);
  p3 = p3 + vec3f(dot(p3, p3.yzx + vec3f(33.33)));
  return fract((p3.x + p3.y) * p3.z);
}

fn rotate_hue(col: vec3f, theta: f32) -> vec3f {
  let k = vec3f(0.57735027);
  let cs = cos(theta);
  let sn = sin(theta);
  return col * cs + cross(k, col) * sn + k * dot(k, col) * (1. - cs);
}

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let inv_res = 1. / E.res;
  let uv0 = pos.xy * inv_res;
  let px = vec2i(pos.xy);
  let asp = vec2f(E.res.x / max(E.res.y, 1.), 1.);

  // --- Stage 1: Sequential UV-space warps (compose cleanly without wiping each other out) ---
  var uv = uv0;
  var warped = false;

  // Zoom: continuous radial zoom in/out pulsed by beat_phase and onset.
  if (E.fxa.z > 0.) {
    let beat_env = pow(1. - clamp(E.audio.z, 0., 1.), 2.2);
    let pulse = 0.35 * beat_env + 0.30 * E.audio.y;
    let raw_dir = mix(-0.45, 0.55, E.fpa.z);
    let zoom = max(0.2, 1. + E.fxa.z * (raw_dir - pulse * (1. - 0.5 * E.fpa.z)));
    uv = (uv - 0.5) * zoom + 0.5;
    warped = true;
  }

  // Spin: continuous time-animated aspect-corrected rotation about centre.
  if (E.fxa.w > 0.) {
    let speed = (E.fpa.w - 0.35) * 4.0;
    let angle = E.fxa.w * (0.55 + E.t * speed);
    let cs = cos(angle);
    let sn = sin(angle);
    let q = (uv - 0.5) * asp;
    uv = vec2f(q.x * cs - q.y * sn, q.x * sn + q.y * cs) / asp + 0.5;
    warped = true;
  }

  // Ripple: liquid sine-wave distortion pulsed by bass (low) and onset.
  if (E.fxd.y > 0.) {
    let freq = mix(4., 28., E.fpd.y);
    let phase = E.t * 3.5;
    let q = (uv - 0.5) * asp;
    let r = length(q);
    let audio_amp = 1. + 1.1 * E.audio.x + 0.9 * E.audio.y;
    let amp = E.fxd.y * 0.032 * audio_amp;
    let radial = sin(r * freq - phase) * (q / max(r, 0.001));
    let wave = vec2f(
      sin(uv.y * freq + phase) * 0.65,
      cos(uv.x * freq - phase * 0.85) * 0.65
    );
    uv = uv + (radial * 0.55 + wave * 0.45) * amp / asp;
    warped = true;
  }

  // Mirror: operates on composed `uv` (< 0.33 horizontal, 0.33..0.66 quad, >= 0.66 2x2 tile).
  if (E.fxa.y > 0.) {
    var muv: vec2f;
    if (E.fpa.y < 0.33) {
      muv = vec2f(0.5 - abs(uv.x - 0.5), uv.y);
    } else if (E.fpa.y < 0.66) {
      muv = vec2f(0.5 - abs(uv.x - 0.5), 0.5 - abs(uv.y - 0.5));
    } else {
      muv = vec2f(1.) - abs(fract(uv * 2.) * 2. - 1.);
    }
    uv = mix(uv, muv, E.fxa.y);
    warped = true;
  }

  // Fold: kaleidoscope with `round(2 + 10 * param)` wedges, smooth blend with no 0.5 cliff.
  if (E.fxa.x > 0.) {
    let n = round(2. + E.fpa.x * 10.);
    let sg = TAU / n;
    let q = (uv - 0.5) * asp;
    let r = length(q);
    var a_ang = atan2(q.y, q.x) + PI * 0.5;
    a_ang = abs((a_ang - sg * floor(a_ang / sg)) - sg * 0.5);
    let uf = r * vec2f(sin(a_ang), -cos(a_ang)) / asp + 0.5;
    uv = mix(uv, uf, E.fxa.x);
    warped = true;
  }

  // VHS horizontal tracking tear & per-scanline jitter driven by `t` + `low`.
  if (E.fxd.x > 0.) {
    let wear = E.fpd.x;
    let band_y = fract(uv.y - E.t * 0.18);
    let tear_env = smoothstep(0.0, 0.04, band_y) * (1. - smoothstep(0.04, 0.14, band_y));
    let line_id = floor(uv.y * mix(90., 260., wear));
    let line_jit = (hash12(vec2f(line_id, floor(E.t * 24.))) - 0.5) * 2.;
    let bass_boost = 1. + 1.8 * E.audio.x;
    let track_shift = E.fxd.x * (0.004 + 0.012 * wear) * bass_boost
      * (line_jit * 0.45 + tear_env * sin(uv.y * 80. + E.t * 30.) * 1.4);
    uv.x = clamp(uv.x + track_shift, 0., 1.);
    warped = true;
  }

  // --- Stage 2: Sample source at composed UV (skip filtering when unwarped) ---
  var base: vec4f;
  if (warped) {
    base = tx4(uv);
  } else {
    base = textureLoad(inT, px, 0);
  }
  var c = base.rgb;
  var a = clamp(base.a, 0., 1.);
  var sample_uv = uv;

  // Crush: pixel-block quantize + smooth dry/wet posterization (no unconditional cliff at > 0).
  if (E.fxb.y > 0.) {
    let bs = max(mix(2., 36., E.fpb.y) * E.res.y / 360., 1.);
    let q_uv = (floor(uv * E.res / bs) + 0.5) * bs * inv_res;
    let qb = tx4(q_uv);
    c = mix(c, qb.rgb, E.fxb.y);
    a = clamp(mix(a, clamp(qb.a, 0., 1.), E.fxb.y), 0., 1.);
    sample_uv = mix(uv, q_uv, E.fxb.y);
    if (a > 1e-4) {
      let straight = clamp(c / a, vec3f(0.), vec3f(1.));
      let levels = mix(64., 2.5, E.fxb.y);
      let post = floor(straight * levels + 0.5) / levels;
      let wet = smoothstep(0., 0.25, E.fxb.y);
      c = mix(straight, post, wet) * a;
    }
  }

  // RgbSplit: onset-boosted chromatic aberration (directional angle blending into radial spread).
  if (E.fxc.x > 0.) {
    let spread = E.fxc.x * (0.018 + 0.032 * E.audio.y);
    let ang = E.fpc.x * TAU;
    let dir_ang = vec2f(cos(ang), sin(ang));
    let dir_rad = (uv0 - 0.5) * 2.2;
    let radial_blend = smoothstep(0.55, 0.95, E.fpc.x);
    let off = mix(dir_ang, dir_rad, radial_blend) * spread;
    let sr = tx4(sample_uv + off);
    let sb = tx4(sample_uv - off);
    c = mix(c, vec3f(sr.r, c.g, sb.b), E.fxc.x);
    let split_a = (clamp(sr.a, 0., 1.) + a + clamp(sb.a, 0., 1.)) / 3.0;
    a = clamp(mix(a, split_a, E.fxc.x), 0., 1.);
  }

  // Streak: smear the brightest row within each quantized horizontal band across that band.
  if (E.fxb.x > 0.) {
    let bands = mix(3., 16., E.fpb.x);
    let band_idx = floor(sample_uv.y * bands);
    let s0 = tx4(vec2f(sample_uv.x, clamp((band_idx + 0.12) / bands, 0., 1.)));
    let s1 = tx4(vec2f(sample_uv.x, clamp((band_idx + 0.50) / bands, 0., 1.)));
    let s2 = tx4(vec2f(sample_uv.x, clamp((band_idx + 0.88) / bands, 0., 1.)));
    var best = s0;
    if (lum(s1.rgb) > lum(best.rgb)) { best = s1; }
    if (lum(s2.rgb) > lum(best.rgb)) { best = s2; }
    let thresh = 1. - E.fxb.x * 0.85;
    let w = smoothstep(thresh - 0.08, thresh + 0.08, lum(best.rgb)) * E.fxb.x;
    c = mix(c, best.rgb, w);
    a = clamp(mix(a, max(a, clamp(best.a, 0., 1.)), w), 0., 1.);
  }

  // Bloom: thresholded multi-tap soft glow (transparent pixels contribute zero glow).
  if (E.fxc.y > 0.) {
    let thresh = mix(0.15, 0.85, E.fpc.y);
    let lo = thresh - 0.12;
    let hi = thresh + 0.22;
    let r1 = inv_res * 2.5;
    let r2 = inv_res * 6.0;
    let t0 = tx4(sample_uv);
    let t1 = tx4(sample_uv + vec2f(r1.x, 0.));
    let t2 = tx4(sample_uv - vec2f(r1.x, 0.));
    let t3 = tx4(sample_uv + vec2f(0., r1.y));
    let t4 = tx4(sample_uv - vec2f(0., r1.y));
    let d1 = vec2f(r2.x, r2.y) * 0.7071;
    let d2 = vec2f(-r2.x, r2.y) * 0.7071;
    let t5 = tx4(sample_uv + d1);
    let t6 = tx4(sample_uv - d1);
    let t7 = tx4(sample_uv + d2);
    let t8 = tx4(sample_uv - d2);
    let glow =
      t0.rgb * smoothstep(lo, hi, lum(t0.rgb)) * clamp(t0.a, 0., 1.) * 1.5
      + t1.rgb * smoothstep(lo, hi, lum(t1.rgb)) * clamp(t1.a, 0., 1.)
      + t2.rgb * smoothstep(lo, hi, lum(t2.rgb)) * clamp(t2.a, 0., 1.)
      + t3.rgb * smoothstep(lo, hi, lum(t3.rgb)) * clamp(t3.a, 0., 1.)
      + t4.rgb * smoothstep(lo, hi, lum(t4.rgb)) * clamp(t4.a, 0., 1.)
      + t5.rgb * smoothstep(lo, hi, lum(t5.rgb)) * clamp(t5.a, 0., 1.) * 0.75
      + t6.rgb * smoothstep(lo, hi, lum(t6.rgb)) * clamp(t6.a, 0., 1.) * 0.75
      + t7.rgb * smoothstep(lo, hi, lum(t7.rgb)) * clamp(t7.a, 0., 1.) * 0.75
      + t8.rgb * smoothstep(lo, hi, lum(t8.rgb)) * clamp(t8.a, 0., 1.) * 0.75;
    let avg_glow = glow / 8.5;
    c = min(c + avg_glow * E.fxc.y * (1.25 + 0.35 * E.audio.w), vec3f(1.));
  }

  // Echo: trail from previous output frame, bounds-masked so left edge never smears via clamp-to-edge.
  if (E.fxb.z > 0.) {
    let h_uv = uv0 - vec2f(0.012, 0.);
    let in_bounds = select(0., 1., h_uv.x >= 0. && h_uv.x <= 1. && h_uv.y >= 0. && h_uv.y <= 1.);
    let h = textureSampleLevel(histT, smp2, clamp(h_uv, vec2f(0.), vec2f(1.)), 0.) * in_bounds;
    c = mix(c, max(c, h.rgb * E.echo_decay), E.fxb.z);
    a = clamp(mix(a, max(a, clamp(h.a, 0., 1.) * E.echo_decay), E.fxb.z), 0., 1.);
  }

  // HueGrade: full 0..360 deg hue rotation + saturation & contrast grade in straight-alpha space.
  if (E.fxc.z > 0. && a > 1e-4) {
    let straight = clamp(c / a, vec3f(0.), vec3f(1.));
    var graded = rotate_hue(straight, E.fpc.z * TAU);
    let l = lum(graded);
    graded = mix(vec3f(l), graded, 1. + 0.65 * E.fxc.z);
    graded = (graded - 0.5) * (1. + 0.28 * E.fxc.z) + 0.5;
    graded = clamp(graded, vec3f(0.), vec3f(1.)) * a;
    c = mix(c, graded, E.fxc.z);
  }

  // VHS colour pass: CRT scanlines + subtle analog noise scaled by alpha.
  if (E.fxd.x > 0.) {
    let wear = E.fpd.x;
    let density = mix(120., 360., wear);
    let scan = 0.5 + 0.5 * sin(uv0.y * density * PI);
    let scan_mul = mix(1., 0.62 + 0.38 * scan, E.fxd.x);
    let grain = (hash12(pos.xy + vec2f(E.t * 97.3, E.t * 43.1)) - 0.5) * (0.10 + 0.14 * wear);
    c = clamp(c * scan_mul + vec3f(grain * E.fxd.x * a), vec3f(0.), vec3f(1.));
  }

  // Negative: smooth premultiplied invert + crimson solarize blend.
  if (E.fxb.w > 0.) {
    let inv_base = max(vec3f(a) - c, vec3f(0.));
    let solar = max(vec3f(a) - abs(inv_base * 2. - vec3f(a)), vec3f(0.));
    let crimson = clamp(mix(inv_base, solar, 0.35) * vec3f(1.45, 0.30, 0.22), vec3f(0.), vec3f(a));
    let neg_col = mix(inv_base, crimson, E.fpb.w);
    c = mix(c, neg_col, E.fxb.w);
  }

  // Strobe: beat-synced flash-safe shutter/gate (safe frequency capped on CPU to <= 2.5 Hz).
  if (E.fxc.w > 0.) {
    let phase = E.fxd.z;
    let beat_hit = exp(-phase * 14.);
    let gate_close = smoothstep(0.42, 0.50, phase) * (1. - smoothstep(0.92, 0.99, phase));
    let gated = c * (1. - 0.88 * E.fxc.w * gate_close);
    c = mix(gated, min(gated * 1.45 + vec3f(0.25 * a), vec3f(a)), E.fxc.w * beat_hit);
  }

  return vec4f(clamp(c, vec3f(0.), vec3f(1.)), clamp(a, 0., 1.));
}

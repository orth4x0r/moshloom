// Depth · Monoliths: a dark city of square columns that rise and fall with the spectrum.
//
// A height field on a square lattice, walked cell by cell (an exact DDA, 22 cells at most), so the
// columns are hard-edged at any size and nothing is approximated. A column's height is its own mel
// band over a resting height; its top carries the light, its sides only the reflection.
//
// p0 Speed, p1 Lens, p2 Hue, p3 Height, p4 Camera height, p5 Edge light, p6 Fog, p7 Grain.

fn column(c: vec2f) -> f32 {
  let h = cell_hash(c);
  // An avenue down the middle keeps the camera clear.
  let avenue = smoothstep(0.4, 3.2, abs(c.x + 0.5));
  let rest = 0.10 + 1.35 * h * h;
  let live = mel(i32(h * 24.0));
  return (rest + (0.45 + 2.3 * P(3)) * live * (0.35 + h)) * (0.10 + 0.90 * avenue);
}

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q = up(pos);
  let sway = sin(U.T * 0.17);
  let eye = vec3f(0.5 * sway, 1.15 + 1.35 * P(4), U.T * 1.6);
  // Look a little down, and lean into the sway.
  let bank = turn(q, spin(0.10 * sway));
  let dir = normalize(vec3f(bank.x + 0.16 * sway, bank.y - 0.30 - 0.24 * P(4), mix(0.85, 1.95, P(1))));

  let o = vec2f(eye.x, eye.z);
  let d = vec2f(select(dir.x, 1e-4, abs(dir.x) < 1e-4), dir.z);
  let inv = 1.0 / abs(d);
  let stp = sign(d);
  var cell = floor(o);
  var side = select(o - cell, cell + 1.0 - o, d > vec2f(0.0)) * inv;
  var t_in = 0.0;
  var axis = 0.0;
  var hit = 0.0;
  var t_hit = 0.0;
  var top = 0.0;
  var tall = 0.0;
  for (var i = 0; i < 22; i = i + 1) {
    let t_out = min(side.x, side.y);
    let h = column(cell);
    let y_in = eye.y + dir.y * t_in;
    let y_out = eye.y + dir.y * t_out;
    if (y_in <= h) {
      hit = 1.0; t_hit = t_in; tall = h;
      break;
    }
    if (y_out <= h) {
      hit = 1.0; top = 1.0; tall = h;
      t_hit = (h - eye.y) / dir.y;
      break;
    }
    t_in = t_out;
    if (side.x < side.y) { side.x = side.x + inv.x; cell.x = cell.x + stp.x; axis = 0.0; }
    else { side.y = side.y + inv.y; cell.y = cell.y + stp.y; axis = 1.0; }
  }

  // The sky: a low glow on the horizon, wider with the bass.
  let horizon = tone(0.62);
  let sky = horizon * (0.05 + (0.20 + 0.30 * U.bass) * glow(dir.y, 1.9))
    + tone(0.30) * 0.22 * glow(length(q - vec2f(0.25 * sway, 0.42)), 1.5);
  var col = sky;
  if (hit > 0.5) {
    let p = eye + dir * t_hit;
    let local = vec2f(p.x, p.z) - cell;
    let h = cell_hash(cell);
    let tint = tone(0.10 + 0.32 * h);
    let band = mel(i32(h * 24.0));
    let px = 0.004 * t_hit;
    let edge = min(min(local.x, 1.0 - local.x), min(local.y, 1.0 - local.y));
    // A ring of light running away from the camera, one per bar.
    let ring = glow(fract(U.beat * 0.25 - t_hit * 0.042) - 0.5, 7.0);
    if (top > 0.5) {
      let rim = 1.0 - smoothstep(0.035, 0.05 + px, edge);
      col = tint * (0.07 + 0.55 * band * band + 0.35 * ring * (0.4 + 0.6 * h));
      col = col + mix(tint, vec3f(1.0), 0.35) * rim * (0.25 + 0.75 * P(5)) * (0.45 + 0.75 * band);
    } else {
      let across = select(local.x, local.y, axis < 0.5);
      let e = min(across, 1.0 - across);
      let drop = tall - p.y;
      let rim = max(1.0 - smoothstep(0.02, 0.035 + px, e) * 1.0, 0.0) * glow(drop, 0.8);
      let lip = 1.0 - smoothstep(0.03, 0.045 + px, drop);
      let face = select(0.05, 0.11, axis > 0.5);
      col = horizon * face + tint * (0.10 + 0.42 * band) * glow(drop, 0.55);
      col = col + mix(tint, vec3f(1.0), 0.35) * (rim * 0.45 + lip) * (0.25 + 0.75 * P(5)) * (0.40 + 0.75 * band);
    }
    let fog = clamp(t_hit * t_hit * mix(0.0012, 0.0075, P(6)), 0.0, 1.0);
    col = mix(col, sky, fog);
  }
  col = col * (0.92 + 0.16 * U.pulse);
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

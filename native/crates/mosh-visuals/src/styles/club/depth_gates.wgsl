// Depth · Gates: flying through an endless line of light frames, one per beat.
//
// Eleven frames are projected analytically (`q * z`), so there is no marching. Travel follows the
// beat position itself (`U.beat`): a frame crosses the camera on every beat at any tempo, and the
// slow clock only rolls the corridor. Each frame keeps its own mel band and colour for its whole
// life, so the spectrum runs down the corridor.
//
// p0 Speed (roll), p1 Spacing, p2 Hue, p3 Roundness, p4 Twist, p5 Glow, p6 Beams, p7 Grain.

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q0 = up(pos);
  let sway = spin(U.T * 0.31);
  let q = q0 - vec2f(0.20, 0.12) * sway;
  let travel = U.beat + U.T * 0.12;
  let base = floor(travel);
  let part = travel - base;
  let gap = mix(0.95, 0.42, P(1));
  let twist = (P(4) - 0.5) * 0.44 + 0.05 * sway.y;
  let step_r = spin(twist);
  var r = spin(U.T * 0.21 - twist * part);
  let halo = 0.004 + 0.012 * P(5);

  // Three palette colours in turn: a fetch per frame would cost more than the frame.
  var ink = array<vec3f, 3>(tone(0.06), tone(0.38), tone(0.70));

  var col = vec3f(0.0);
  for (var i = 0; i < 11; i = i + 1) {
    let fi = f32(i);
    let z = (fi + 1.0 - part) * gap + 0.03;
    let id = base + fi;
    let p = turn(q * z, r);
    r = vec2f(r.x * step_r.x - r.y * step_r.y, r.x * step_r.y + r.y * step_r.x);
    let a = abs(p);
    let square = max(a.x * 0.62, a.y);
    let d = abs(mix(square, length(p) * 0.86, P(3)) - 0.56);
    // Distance on screen: the frame's own units shrink with depth.
    let ds = d / z;
    let band = mel(i32(id) * 5);
    // Every fourth frame is the downbeat: wider, and white hot.
    let down = select(0.0, 1.0, fract(id * 0.25) < 0.1);
    let w = (0.0045 + 0.0045 * down) / (0.35 + z);
    let core = 1.0 - smoothstep(w, w + 0.006, ds);
    let bloom = halo / (ds + 0.02) - halo * 0.7;
    let fade = smoothstep(0.03, 0.40, z) * (1.0 - fi / 11.0);
    // The beams: the frame's corners dragged towards the viewer.
    let corner = glow(a.x * 0.62 - a.y, 9.0) * smoothstep(0.56, 0.95, square) * smoothstep(1.7, 0.9, square);
    let tint = ink[(i32(id) / 4) % 3];
    let lit = 0.50 + 1.05 * band + 0.55 * down * U.pulse;
    col = col + (mix(tint, vec3f(1.0), 0.30 + 0.35 * down) * core * 0.85
      + tint * max(bloom, 0.0) * 1.5
      + tint * corner * 0.20 * P(6)) * lit * fade;
  }
  // The far end of the corridor: a small light that opens with the low end.
  let far = length(q);
  col = col + ink[1] * (0.018 + 0.030 * U.bass) / (far + 0.09);
  col = col + ink[0] * 0.030;
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

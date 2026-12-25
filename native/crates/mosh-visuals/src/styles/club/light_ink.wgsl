// Light · Ink: luminous ink unrolling in dark water, the quiet scene.
//
// Five rounds of sine advection fold the plane into curls (each round bends the next one's
// coordinates), and the length of the last bend is the ink's density. No noise lattice, no hash.
// The bass opens the plume; the beat only lifts its light.
//
// p0 Speed, p1 Scale, p2 Hue, p3 Folding, p4 Contrast, p5 Colour spread, p6 Veil, p7 Grain.

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q = up(pos);
  let t = U.T * 0.42;
  var p = q * mix(0.75, 1.9, P(1)) + vec2f(0.0, -t * 0.35);
  let fold = 0.55 + 0.75 * P(3) + 0.10 * U.bass;
  var freq = 1.3;
  var bend = vec2f(0.0);
  for (var i = 0; i < 5; i = i + 1) {
    let fi = f32(i);
    let was = p;
    // The axes turn by a fixed 37 degrees each round, so the curls do not line up with the frame.
    p = vec2f(0.7986 * p.x - 0.6018 * p.y, 0.6018 * p.x + 0.7986 * p.y);
    p = p + fold * sin(p.yx * freq + vec2f(t * (1.0 + 0.23 * fi), 1.7 * fi - t * 0.8)) / freq;
    bend = p - was;
    freq = freq * 1.55;
  }
  let wave = 0.5 + 0.5 * sin(p.x * 1.9 + p.y * 1.3);
  let ridge = 1.0 - abs(2.0 * fract(p.y * 0.42 + 0.17 * p.x) - 1.0);
  let body = smoothstep(mix(0.05, 0.42, P(4)), 1.0, wave);
  let thread = ridge * ridge * ridge * ridge;

  let spread = 0.10 + 0.45 * P(5);
  let shift = length(bend) * 0.16;
  var col = tone(0.05 + spread * wave + shift) * body * body * (0.50 + 0.45 * U.bass);
  col = col + tone(0.35 + spread * ridge) * thread * (0.22 + 0.50 * U.mid + 0.20 * U.pulse) * (0.3 + 0.7 * body);
  col = col + mix(tone(0.6), vec3f(1.0), 0.6) * thread * thread * body * 0.45 * (0.4 + U.high);
  // The veil: the water around the ink, faintly lit.
  col = col + tone(0.65) * (0.015 + 0.13 * P(6)) * (0.35 + 0.65 * ridge) * (1.0 - body);
  col = col * (1.0 - 0.28 * smoothstep(0.7, 1.9, length(q)));
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

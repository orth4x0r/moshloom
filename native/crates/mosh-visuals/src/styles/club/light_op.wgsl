// Light · Op: hard black and white stripes swelling over three moving lenses.
//
// The only scene that is nearly without colour, so it cuts against all the others. The lenses bend
// the stripes' phase and the edge width is the phase's own screen gradient, so the lines stay sharp
// and never alias into noise. Stripes drift; they do not flash: the beat swells the lenses.
//
// p0 Speed, p1 Stripes, p2 Hue, p3 Rings, p4 Bulge, p5 Weight, p6 Colour, p7 Grain.

fn lens(q: vec2f, c: vec2f, r: f32) -> f32 {
  let d = (q - c) / r;
  let k = max(0.0, 1.0 - dot(d, d));
  return k * k;
}

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q = up(pos);
  let a = spin(U.T * 0.43);
  let b = spin(U.T * 0.31 + 2.1);
  let swell = 0.80 + 0.35 * U.bass + 0.12 * U.pulse;
  let l1 = lens(q, vec2f(0.95 * a.x, 0.45 * b.y), 0.85 * swell);
  let l2 = lens(q, vec2f(-0.85 * b.x, 0.50 * a.y), 0.70 * swell);
  let l3 = lens(q, vec2f(0.55 * b.y, -0.55 * a.x), 0.55 * swell);
  let height = l1 + l2 - 0.9 * l3;

  let count = mix(5.0, 10.5, P(1));
  let lean = turn(q, spin(0.35 * b.x));
  let line = lean.y + 0.10 * sin(q.x * 2.2 + U.T * 0.5);
  let rings = length(q - vec2f(0.25 * a.x, 0.15 * b.x));
  let bulge = (0.15 + 0.60 * P(4)) * height;
  let phase = (mix(line, rings, smoothstep(0.05, 0.95, P(3))) + bulge) * count - U.T * 0.35;
  let edge = clamp(fwidth(phase) * 1.1, 0.004, 0.5);
  let tri = abs(fract(phase) - 0.5) * 2.0;
  let cut = mix(0.34, 0.66, P(5));
  // Where stripes get thinner than a pixel, fall to their average instead of aliasing.
  let ink = mix(smoothstep(cut - edge, cut + edge, tri), 1.0 - cut, smoothstep(0.35, 0.5, edge));

  // Light over the relief: the lenses' upper side, and a colour only on their slopes.
  let relief = clamp(abs(height), 0.0, 1.0);
  let slope = relief * (1.0 - relief) * 4.0;
  let tint = tone(0.10 + 0.35 * relief);
  let paper = mix(vec3f(0.86, 0.87, 0.88), tint, clamp((0.10 + 0.90 * P(6)) * slope, 0.0, 1.0));
  var col = paper * ink * (0.66 + 0.28 * relief + 0.06 * U.pulse);
  col = col + tint * (1.0 - ink) * slope * (0.04 + 0.26 * P(6)) + vec3f(0.012);
  col = col * (1.0 - 0.30 * smoothstep(0.8, 2.0, length(q)));
  col = col * grain(pos.xy, 0.04 + 0.12 * P(7));
  return fin(shoulder(col));
}

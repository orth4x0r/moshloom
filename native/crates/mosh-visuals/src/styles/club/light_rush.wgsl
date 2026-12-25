// Light · Rush: threads of light streaming out of a point, the peak-time scene.
//
// Polar cells: each angular slot of three shells holds one thread whose head runs outwards on
// `1 / radius`, which is what a straight flight looks like. One `atan2` for all three shells. The
// kick stretches the threads; it never changes how far they have travelled, so nothing jumps back.
// Threads fades slots in, over a fixed count, so a moving control never reshuffles them.
//
// p0 Speed, p1 Threads, p2 Hue, p3 Length, p4 Swirl, p5 Core, p6 Split, p7 Grain.

fn threads(turns: f32, r: f32, n: f32, seed: f32, flow: f32, len: f32) -> vec2f {
  let u = turns * n;
  let id = floor(u);
  let wrapped = id - n * floor(id / n);
  let h = cell_hash(vec2f(wrapped + 3.0, seed));
  let h2_ = fract(h * 57.31);
  // Depth along the thread, and where its head is.
  let z = 0.42 / (r + 0.03);
  let cycle = fract(z * (0.35 + 0.35 * h2_) + flow * (0.6 + 0.8 * h) + h2_);
  let body = smoothstep(1.0 - len, 1.0, cycle) * smoothstep(1.0, 0.985, cycle);
  let across = abs(fract(u) - 0.5) * 2.0;
  // Pointed at the tail, round at the head.
  let thin = smoothstep(0.62 * sqrt(body), 0.12 * body, across);
  let band = mel(i32(h * 24.0));
  return vec2f(body * thin * (0.22 + 1.05 * band) * smoothstep(0.0, 0.12, P(1) * 0.85 + 0.22 - h2_), h);
}

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let drift = spin(U.T * 0.33);
  let q = up(pos) - vec2f(0.22, 0.10) * drift;
  let r = length(q);
  let curl = (P(4) - 0.5) * 0.32;
  let turns = atan2(q.y, q.x) / TAU + curl * r + U.T * 0.012;
  let n = 84.0;
  let flow = U.T * 1.05;
  let len = clamp(0.22 + 0.50 * P(3) + 0.18 * U.pulse, 0.05, 0.9);

  let a = threads(turns, r, n, 1.0, flow, len);
  let b = threads(turns + 0.31, r, 52.0, 5.0, flow * 0.72, len);
  let c = threads(turns + 0.67, r, 29.0, 9.0, flow * 0.50, len * 0.8);

  let grow = smoothstep(0.02, 0.65, r) * (0.55 + 0.75 * r);
  var col = tone(0.10 + 0.22 * a.y) * a.x * 0.95;
  col = col + tone(0.45 + 0.20 * b.y) * b.x * 0.85;
  col = col + mix(tone(0.75), vec3f(1.0), 0.55) * c.x * 0.75;
  // Split: the edges of the frame pull towards the second colour.
  col = mix(col, col.zxy, clamp(P(6) * (r - 0.25) * 0.85, 0.0, 0.85));
  col = col * grow;

  // The source: a hot core with a ring that leaves on each beat.
  let core = (0.020 + 0.050 * P(5)) * (0.7 + 0.8 * U.bass) / (r * r * 3.0 + 0.045);
  col = col + mix(tone(0.45), vec3f(1.0), 0.30) * core;
  let front = 1.7 * (1.0 - sqrt(clamp(U.pulse, 0.0, 1.0)));
  col = col + tone(0.10) * glow(r - front, 6.0) * 0.40 * U.pulse;
  col = col + tone(0.45) * 0.035;
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

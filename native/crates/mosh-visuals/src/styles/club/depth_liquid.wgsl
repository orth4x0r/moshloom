// Depth · Liquid Metal: five drops of chrome that merge, stretch and pull apart.
//
// Spheres joined by a smooth minimum and marched for at most 16 steps inside their own bounding
// sphere. The join carries the blended normal with the distance, so shading costs no extra field
// samples. The metal has no colour of its own: it reflects a studio of soft boxes lit from the
// clip's palette.
//
// p0 Speed, p1 Drop size, p2 Hue, p3 Spread, p4 Merge, p5 Ripple, p6 Colour, p7 Grain.

struct Drops { a: vec4f, b: vec4f, c: vec4f, d: vec4f, e: vec4f, k: f32 };

fn join(x: vec4f, s: vec4f, p: vec3f, k: f32) -> vec4f {
  let v = p - s.xyz;
  let l = length(v);
  let y = vec4f(v / max(l, 1e-4), l - s.w);
  let h = clamp(0.5 + 0.5 * (x.w - y.w) / k, 0.0, 1.0);
  let m = mix(x, y, h);
  return vec4f(m.xyz, m.w - k * h * (1.0 - h));
}

fn field(p: vec3f, s: Drops) -> vec4f {
  let v = p - s.a.xyz;
  let l = length(v);
  var r = vec4f(v / max(l, 1e-4), l - s.a.w);
  r = join(r, s.b, p, s.k);
  r = join(r, s.c, p, s.k);
  r = join(r, s.d, p, s.k);
  return join(r, s.e, p, s.k);
}

fn studio(d: vec3f, t: f32) -> vec3f {
  // Two strips, a floor bounce and a ceiling box: bright shapes on black are what reads as chrome.
  let strip = smoothstep(0.10, 0.04, abs(d.x - 0.52 + 0.22 * d.y)) * smoothstep(-0.55, 0.1, d.y);
  let strip2 = smoothstep(0.16, 0.05, abs(d.x + 0.62 - 0.30 * d.y)) * smoothstep(0.7, 0.0, d.y);
  let box = smoothstep(0.58, 0.80, d.y);
  let floor_light = smoothstep(-0.15, -0.95, d.y);
  let sweep = glow(fract(d.y * 0.55 + d.x * 0.25 - t * 0.10) - 0.5, 6.0);
  let k = 0.35 + 0.65 * P(6);
  var c = vec3f(0.95, 0.97, 1.0) * strip * 0.95;
  c = c + mix(vec3f(0.8), tone(0.10), k) * strip2 * 0.85;
  c = c + mix(vec3f(0.75), tone(0.42), k) * box * 0.80;
  c = c + mix(vec3f(0.25), tone(0.70), k) * floor_light * 0.75;
  return c + mix(vec3f(0.30), tone(0.25 + 0.3 * d.x), k) * sweep * 0.42;
}

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q = up(pos);
  let t = U.T * 0.62;
  let r1 = spin(t);
  let r2 = spin(t * 0.73 + 1.9);
  let reach = 0.40 + 0.50 * P(3) + 0.16 * U.bass;
  let size = 0.24 + 0.20 * P(1);
  var s: Drops;
  s.a = vec4f(0.16 * r2.x, 0.12 * r1.y, 0.0, size * (1.25 + 0.22 * U.pulse));
  s.b = vec4f(reach * 1.35 * r1.x, reach * 0.55 * r2.y, reach * 0.5 * r1.y, size * (0.80 + 0.45 * mel(2)));
  s.c = vec4f(-reach * 1.20 * r2.x, reach * 0.75 * r1.x, reach * 0.5 * r2.y, size * (0.68 + 0.45 * mel(8)));
  s.d = vec4f(reach * 0.80 * r2.y, -reach * 0.85 * r1.y, -reach * 0.4 * r1.x, size * (0.56 + 0.45 * mel(14)));
  s.e = vec4f(-reach * 1.55 * r1.y, -reach * 0.45 * r2.x, reach * 0.3 * r2.x, size * (0.46 + 0.45 * mel(20)));
  s.k = 0.10 + 0.42 * P(4);

  let eye = vec3f(0.0, 0.0, -3.1);
  let dir = normalize(vec3f(q, 2.75));
  // The room: a dim gradient, lit behind the drops.
  let back = tone(0.42) * 0.20 * glow(length(q * vec2f(0.55, 0.9)), 0.95) * (0.75 + 0.5 * U.bass)
    + tone(0.70) * 0.07 * smoothstep(0.2, -1.1, q.y) + vec3f(0.012);
  var col = back;

  let bound = reach * 1.65 + size * 1.5;
  let b = dot(eye, dir);
  let disc = b * b - dot(eye, eye) + bound * bound;
  if (disc > 0.0) {
    let half_chord = sqrt(disc);
    var z = max(-b - half_chord, 0.0);
    let z_end = -b + half_chord;
    var f = vec4f(0.0, 0.0, 0.0, 1.0);
    var near = 1.0;
    for (var i = 0; i < 16; i = i + 1) {
      f = field(eye + dir * z, s);
      near = min(near, f.w);
      if (f.w < 0.003 || z > z_end) { break; }
      z = z + f.w;
    }
    if (f.w < 0.02) {
      let p = eye + dir * z;
      // Ripples on the skin, driven by the high end.
      let wave = psin3(p.yzx * 1.7 + p * 0.9 + vec3f(t * 0.35));
      let n = normalize(f.xyz + wave * (0.02 + 0.20 * P(5)) * (0.45 + 0.75 * U.high));
      let facing = clamp(-dot(n, dir), 0.0, 1.0);
      let fres = (1.0 - facing) * (1.0 - facing);
      let r = reflect(dir, n);
      let metal = studio(r, t) * (0.62 + 0.50 * fres) + tone(0.42) * fres * fres * 0.45 + vec3f(0.015);
      col = mix(metal, back, smoothstep(0.004, 0.02, f.w));
    } else {
      col = col + tone(0.25) * 0.10 * glow(near, 3.5) * (0.5 + U.pulse);
    }
  }
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

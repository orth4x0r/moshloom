// Depth · Gyroid: gliding through the inside of a gyroid, a surface that never closes.
//
// The gyroid is evaluated with a parabolic sine (no transcendental per step) and marched for at
// most 22 steps; its gradient gives the normal in closed form. A tube is carved along the camera's
// path so the flight never hits a wall. Rings of light run down the tube on the beat.
//
// p0 Speed, p1 Scale, p2 Hue, p3 Opening, p4 Roll, p5 Light rings, p6 Veins, p7 Grain.

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q = turn(up(pos), spin(U.T * 0.13 + (P(4) - 0.5) * 3.0));
  let scale = mix(0.20, 0.40, P(1));
  let lean = spin(U.T * 0.23);
  // The camera travels in the gyroid's own turns, so Scale zooms around it and never moves it.
  let eye = vec3f(0.05 * lean, U.T * 0.20);
  let dir = normalize(vec3f(q + 0.12 * lean.yx, 1.05));
  let open = mix(0.85, -0.55, P(3)) - 0.22 * U.bass;

  var z = 0.25;
  var g = 0.0;
  var s = vec3f(0.0);
  var c = vec3f(0.0);
  var near = 1.0;
  for (var i = 0; i < 22; i = i + 1) {
    let ray = dir * z;
    let v = eye + ray * scale;
    s = psin3(v);
    c = psin3(v + 0.25);
    g = dot(s, c.yzx) + open;
    let tube = 0.55 - length(ray.xy);
    let d = max(g * 0.17 / scale, tube);
    near = min(near, abs(d) + 0.02 * z);
    if (d < 0.004 * z || z > 13.0) { break; }
    z = z + d * 0.92;
  }
  let along = eye.z * 5.0 + dir.z * z;
  let grad = vec3f(c.x * c.y - s.z * s.x, c.y * c.z - s.x * s.y, c.z * c.x - s.y * s.z);
  // Where the ray met the carved tube instead of the surface, the face is a cut through the solid:
  // its normal points at the camera's path.
  let radial = dir.xy * z;
  let cut = smoothstep(0.02, 0.10, -g);
  let n = normalize(mix(normalize(grad + vec3f(1e-4)), vec3f(-radial / max(length(radial), 1e-3), 0.0), cut));
  let facing = clamp(-dot(n, dir), 0.0, 1.0);
  let rim = (1.0 - facing) * (1.0 - facing);
  let fog = clamp(1.0 - z / 13.0, 0.0, 1.0);

  let skin = tone(0.10 + 0.030 * along + 0.06 * n.y);
  let under = tone(0.55 + 0.08 * n.x);
  // Lit from the camera and from above; the walls that turn away take the second colour.
  var col = skin * (0.015 + 0.30 * facing * facing * facing) / (1.0 + 0.05 * z * z) * 1.6
    + under * rim * rim * (0.75 + 0.70 * U.mid);
  col = col + mix(under, vec3f(1.0), 0.4) * 0.22 * smoothstep(0.86, 1.0, dot(n, normalize(vec3f(0.3, 0.7, -0.6))));
  // A cut face stays dark, with a bright lip where it meets the surface.
  col = mix(col, skin * 0.05 + under * 0.85 * glow(g, 5.0), cut);
  // Veins: contour lines of the surface's own second field.
  let vein = abs(fract((s.x + s.y + s.z) * 2.2 + 0.05 * U.T) - 0.5);
  col = col + skin * smoothstep(0.10 + 0.02 * z, 0.0, vein) * (0.10 + 0.70 * P(6)) * (0.5 + 0.8 * U.high + 0.3 * U.pulse);
  // Rings: one leaves the camera on every beat.
  let ring = fract(z * 0.125 - U.beat * 0.5);
  let wave = smoothstep(0.80, 0.97, ring) * smoothstep(1.0, 0.97, ring);
  col = col + tone(0.80) * wave * (0.20 + 0.95 * P(5)) * (0.35 + 0.65 * facing) * (0.5 + 0.7 * U.pulse);
  col = col * fog * fog + tone(0.55) * (1.0 - fog) * (0.16 + 0.40 * U.bass);
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

// Shared by the Depth and Light scenes, after `paint.wgsl`.

// A colour of the clip's palette at full strength: the palette's keys run from near black to near
// white, and these scenes need its hue as light. `v` in turns, offset by the clip's hue at
// less than half: the beat rides on Hue too, and a full turn swapped every colour on each kick. One
// fetch.
fn tone(v: f32) -> vec3f {
  let c = lut(v + 0.4 * P(2)) + 0.03;
  return c / max(c.x, max(c.y, c.z));
}

// Sine of `v` turns as a parabola: within 6% of `sin(TAU * v)`, with no transcendental, so a ray
// marcher can call it at every step.
fn psin3(v: vec3f) -> vec3f {
  let f = fract(v) * 2.0 - 1.0;
  return -4.0 * f * (1.0 - abs(f));
}

// A hash of a lattice cell without a sine.
fn cell_hash(c: vec2f) -> f32 {
  var p = fract(c * vec2f(0.1031, 0.1130));
  p = p + dot(p, p.yx + 33.33);
  return fract((p.x + p.y) * p.x);
}

fn spin(a: f32) -> vec2f {
  return vec2f(cos(a), sin(a));
}

fn turn(p: vec2f, r: vec2f) -> vec2f {
  return vec2f(p.x * r.x - p.y * r.y, p.x * r.y + p.y * r.x);
}

// Screen position with y up, -1..1 over the height.
fn up(pos: vec4f) -> vec2f {
  let q = XY(pos);
  return vec2f(q.x, -q.y);
}

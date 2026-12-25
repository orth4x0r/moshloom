// Light · Lasers: three fans of beams crossing in haze.
//
// Each fan is one `atan2` folded into beams, so thirty beams cost the same as one. A beam belongs to
// a mel band and goes dark when its band is quiet: the fan draws the spectrum. The fans open and
// close over four beats and swing with the slow clock. Each fan always has fifteen places; Beams
// lights more of them one by one, so a moving control never reshuffles the fan.
//
// p0 Speed, p1 Beams, p2 Hue, p3 Fan width, p4 Haze, p5 Beam width, p6 Floor, p7 Grain.

fn fan(q: vec2f, src: vec2f, aim: f32, width: f32, fill: f32, seed: f32, haze: f32) -> vec2f {
  let v = q - src;
  let r = length(v);
  let a = atan2(v.x, v.y * sign(-src.y)) - aim;
  let u = a / width * 14.0;
  let id = clamp(floor(u + 0.5), -7.0, 7.0);
  let off = abs(u - id) * width / 14.0 * r;
  // The order the places light up in: 0, 7, 14, 6, 13, ... of fifteen.
  let order = fract((id + 7.0) * 7.0 / 15.0);
  let on = smoothstep(order - 0.08, order + 0.02, fill);
  let band = mel(i32(abs(id) * 3.0 + seed));
  let lit = on * (0.22 + 1.45 * band * band + 0.45 * U.pulse * band);
  let w = 0.0035 + 0.0085 * P(5);
  let core = 1.0 - smoothstep(w * 0.35, w * (1.0 + 0.5 * r), off);
  let air = w * 1.3 / (off + w * 1.8) * haze;
  // Light dies along the beam, and burns at the source.
  let reach = 1.0 / (0.55 + 0.75 * r);
  return vec2f(core * reach * lit, (air * 0.55 * lit + 0.012 / (r + 0.03)) * reach);
}

@fragment fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
  let q = up(pos);
  let swing = spin(U.T * 0.55);
  let swing2 = spin(U.T * 0.37 + 2.0);
  // A breath every four beats: 0..1..0, with no corner.
  let four = fract(U.beat * 0.25);
  let breath = four * (1.0 - four) * 4.0;
  let width = (0.35 + 1.35 * P(3)) * (0.55 + 0.55 * breath);
  let beams = 0.34 + 0.70 * P(1);

  // Haze: slow smoke the beams catch on.
  let smoke = clouds(q * 1.5 + vec2f(U.T * 0.22, 0.0), U.T * 2.0);
  let haze = mix(0.25, 1.15, P(4)) * (0.35 + 0.9 * smoke);

  let l = fan(q, vec2f(-1.25, -1.08), 0.42 + 0.30 * swing.x, width, beams, 1.0, haze);
  let r = fan(q, vec2f(1.25, -1.08), -0.42 - 0.30 * swing.x, width, beams, 2.0, haze);
  let c = fan(q, vec2f(0.0, 1.10), 0.42 * swing2.y, width * 1.25, beams, 4.0, haze);

  let ta = tone(0.08);
  let tb = tone(0.42);
  let white = vec3f(1.0);
  var col = (mix(ta, white, 0.45) * l.x + ta * l.y) + (mix(ta, white, 0.45) * r.x + ta * r.y);
  col = col + mix(tb, white, 0.45) * c.x + tb * c.y;
  // The floor: where the light lands, brighter with the kick.
  let ground = smoothstep(-0.35, -1.05, q.y);
  col = col + mix(ta, tb, 0.5 + 0.35 * q.x) * ground * (0.09 + 0.40 * P(6)) * (0.45 + 0.65 * U.bass);
  col = col + tb * 0.075 * (haze + 0.15);
  col = col * grain(pos.xy, 0.05 + 0.14 * P(7));
  return fin(shoulder(col));
}

// Overlay video: draw a decoded BGRA frame into a layer target with cover/contain scaling,
// zoom, mirror, rotation, luma key, and brightness. Owner: V-overlay (Task 2.8).
//
// Uniform block (48 bytes, std140):
//   dst: vec2<f32>
//   src: vec2<f32>
//   transform: vec4<f32>  (x=zoom, y=fit [0=cover..1=contain], z=luma_key [0=off..1], w=mirror [0..3])
//   extra: vec4<f32>      (x=rotation_rad, y=brightness, z=0, w=0)

struct Cover {
    dst: vec2<f32>,
    src: vec2<f32>,
    transform: vec4<f32>,
    extra: vec4<f32>,
};

@group(0) @binding(0) var<uniform> cover: Cover;
@group(0) @binding(1) var video: texture_2d<f32>;
@group(0) @binding(2) var video_sampler: sampler;

/// A picture file's sRGB values as light, which is what a layer holds: the output encodes it again.
/// Last, so every control above works on the values people see.
fn to_light(c: vec3<f32>) -> vec3<f32> {
    let v = max(c, vec3<f32>(0.0));
    return select(pow((v + 0.055) / 1.055, vec3<f32>(2.4)), v / 12.92, v <= vec3<f32>(0.04045));
}

@fragment
fn fs_main(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    var p = uv - vec2<f32>(0.5, 0.5);

    // Mirror modes: 0=off, 1=horizontal, 2=vertical, 3=quad.
    let mirror = u32(cover.transform.w + 0.5);
    if (mirror == 1u || mirror == 3u) {
        p.x = -abs(p.x);
    }
    if (mirror == 2u || mirror == 3u) {
        p.y = -abs(p.y);
    }

    // Aspect-corrected rotation around centre.
    let rot = cover.extra.x;
    if (abs(rot) > 1e-4) {
        let aspect = cover.dst.x / max(cover.dst.y, 1.0);
        let c = cos(rot);
        let s = sin(rot);
        let q = vec2<f32>(p.x * aspect, p.y);
        let r = vec2<f32>(q.x * c - q.y * s, q.x * s + q.y * c);
        p = vec2<f32>(r.x / aspect, r.y);
    }

    // Cover vs Contain scale, modulated by zoom (>0).
    let cover_scale = max(cover.dst.x / cover.src.x, cover.dst.y / cover.src.y);
    let contain_scale = min(cover.dst.x / cover.src.x, cover.dst.y / cover.src.y);
    let base_scale = mix(cover_scale, contain_scale, clamp(cover.transform.y, 0.0, 1.0));
    let zoom = max(cover.transform.x, 0.05);
    let visible = cover.dst / (cover.src * base_scale * zoom);
    let source_uv = vec2<f32>(
        0.5 + p.x * visible.x,
        0.5 + p.y * visible.y,
    );

    let in_bounds = source_uv.x >= 0.0 && source_uv.x <= 1.0 && source_uv.y >= 0.0 && source_uv.y <= 1.0;
    let clamped_uv = clamp(source_uv, vec2<f32>(0.0), vec2<f32>(1.0));
    let sample = textureSample(video, video_sampler, clamped_uv);
    let raw = sample.rgb;
    let bright = max(cover.extra.y, 0.0);
    let rgb = raw * bright;

    var alpha = select(0.0, sample.a, in_bounds);
    let luma_key = clamp(cover.transform.z, 0.0, 1.0);
    if (luma_key > 0.001) {
        let luma = dot(raw, vec3<f32>(0.2126, 0.7152, 0.0722));
        alpha = alpha * smoothstep(luma_key * 0.85, luma_key + 0.12, luma);
    }

    // Premultiplied output for compositor's BlendMode::Normal.
    return vec4<f32>(to_light(rgb) * alpha, alpha);
}

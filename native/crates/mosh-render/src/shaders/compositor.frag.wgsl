// One layer of the compositor: sample the layer's current image, apply opacity, luma-key it
// away when asked, and let the fixed-function blend unit do `Normal`/`Add`/`Screen`/`Multiply`.
//
// Uniform layout (`COMPOSITOR_UNIFORM_SIZE` = 32 bytes, std140):
//   0: opacity (f32)
//   4: luma_threshold (f32)
//   8: flags (u32)  bit 0 = luma key enabled, bit 1 = flip V, bit 2 = replace (no blend)
//  12: aspect (f32) output width / height
//  16: xform (vec4<f32>) (x, y, scale, rotation_rad)

struct Params {
    opacity: f32,
    luma_threshold: f32,
    flags: u32,
    aspect: f32,
    xform: vec4<f32>,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var source: texture_2d<f32>;
@group(0) @binding(2) var source_sampler: sampler;

fn transform_uv(uv: vec2<f32>, aspect: f32, xf: vec4<f32>) -> vec3<f32> {
    if (abs(xf.x) < 1e-5 && abs(xf.y) < 1e-5 && abs(xf.z - 1.0) < 1e-5 && abs(xf.w) < 1e-5) {
        return vec3<f32>(uv, 1.0);
    }
    let scale = max(xf.z, 0.05);
    let safe_aspect = max(aspect, 0.01);
    let dx = (uv.x - 0.5) - xf.x;
    let dy = (0.5 - uv.y) - xf.y;
    let ax = dx * safe_aspect;
    let ay = dy;
    let c = cos(xf.w);
    let s = sin(xf.w);
    let ux = ax * c + ay * s;
    let uy = -ax * s + ay * c;
    let px = (ux / safe_aspect) / scale;
    let py = uy / scale;
    let src_uv = vec2<f32>(px + 0.5, 0.5 - py);
    let in_b = src_uv.x >= 0.0 && src_uv.x <= 1.0 && src_uv.y >= 0.0 && src_uv.y <= 1.0;
    return vec3<f32>(clamp(src_uv, vec2<f32>(0.0), vec2<f32>(1.0)), select(0.0, 1.0, in_b));
}

@fragment
fn fs_main(@location(0) uv_in: vec2<f32>) -> @location(0) vec4<f32> {
    var uv = uv_in;
    if ((params.flags & 2u) != 0u) {
        uv = vec2<f32>(uv.x, 1.0 - uv.y);
    }
    let t = transform_uv(uv, params.aspect, params.xform);
    let texel = textureSampleLevel(source, source_sampler, t.xy, 0.0);
    let replace = (params.flags & 4u) != 0u;
    if (t.z < 0.5) {
        if (replace) {
            return vec4<f32>(0.0, 0.0, 0.0, params.opacity);
        }
        discard;
    }
    if ((params.flags & 1u) != 0u) {
        let luma = dot(texel.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        if (luma < params.luma_threshold) {
            discard;
        }
    }
    if (replace) {
        return vec4<f32>(texel.rgb * params.opacity, params.opacity);
    }
    return vec4<f32>(texel.rgb * params.opacity, texel.a * params.opacity);
}

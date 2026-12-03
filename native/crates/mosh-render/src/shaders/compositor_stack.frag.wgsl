// The whole layer stack in one fragment pass.
//
// The per-layer version of the compositor (`compositor.frag.wgsl`) draws every layer as its own
// full-screen pass and lets the fixed-function blend unit combine it with what is already in the
// output image, which means one full-output-size read-modify-write *per layer*. Four layers is
// four passes and three redundant reads and writes of a 1920x1080 RGBA16F image; the frame budget
// measured 2.6 ms for exactly that at 1080p.
//
// This shader does the same arithmetic, in the same order, in registers: start from transparent
// black, sample each layer once and apply its blend mode and opacity, then write the result with
// blending disabled. The maths is the fixed-function one, premultiplied, written out:
//
//   normal    rgb = src + acc * (1 - src.a)      a = src.a + acc.a * (1 - src.a)
//   add       rgb = src + acc                    a = src.a + acc.a
//   screen    rgb = src + acc * (1 - src)        a = src.a + acc.a * (1 - src.a)
//   multiply  rgb = acc * src + acc * (1 - src.a) a = src.a + acc.a * (1 - src.a)
//   lumakey   normal, but a texel dimmer than the threshold contributes nothing (the old pass
//             discarded it, which is the same thing when nothing is behind it in the pass)
//
// `src` is the layer's texel times its opacity, exactly what the old fragment shader returned.
//
// Uniform layout (`COMPOSITOR_STACK_UNIFORM_SIZE` = 272 bytes):
//   0:   count (u32), 4: aspect (f32), 8: pad, 12: pad
//   16:  eight `vec4<f32>` layers: (opacity, mode, luma threshold, flip V flag)
//        mode: 0 normal, 1 add, 2 screen, 3 multiply, 4 luma key, 5 replace
//   144: eight `vec4<f32>` xforms: (x, y, scale, rotation_rad)
//
// Bindings follow `mosh-render`'s fixed fullscreen layout: uniform at 0, then (image, sampler)
// pairs. Eight inputs is the show's ceiling (three visualizer layers plus an overlay); the
// renderer falls back to the per-layer passes above that.

struct Stack {
    count: u32,
    aspect: f32,
    pad1: u32,
    pad2: u32,
    layers: array<vec4<f32>, 8>,
    xforms: array<vec4<f32>, 8>,
};

@group(0) @binding(0) var<uniform> stack: Stack;
@group(0) @binding(1) var layer0: texture_2d<f32>;
@group(0) @binding(2) var sampler0: sampler;
@group(0) @binding(3) var layer1: texture_2d<f32>;
@group(0) @binding(4) var sampler1: sampler;
@group(0) @binding(5) var layer2: texture_2d<f32>;
@group(0) @binding(6) var sampler2: sampler;
@group(0) @binding(7) var layer3: texture_2d<f32>;
@group(0) @binding(8) var sampler3: sampler;
@group(0) @binding(9) var layer4: texture_2d<f32>;
@group(0) @binding(10) var sampler4: sampler;
@group(0) @binding(11) var layer5: texture_2d<f32>;
@group(0) @binding(12) var sampler5: sampler;
@group(0) @binding(13) var layer6: texture_2d<f32>;
@group(0) @binding(14) var sampler6: sampler;
@group(0) @binding(15) var layer7: texture_2d<f32>;
@group(0) @binding(16) var sampler7: sampler;

const NORMAL: f32 = 0.0;
const ADD: f32 = 1.0;
const SCREEN: f32 = 2.0;
const MULTIPLY: f32 = 3.0;
const LUMAKEY: f32 = 4.0;
const REPLACE: f32 = 5.0;

fn take(acc: vec4<f32>, texel: vec4<f32>, params: vec4<f32>) -> vec4<f32> {
    let opacity = params.x;
    let mode = params.y;
    if (mode == REPLACE) {
        return vec4<f32>(texel.rgb * opacity, opacity);
    }
    if (mode == LUMAKEY) {
        let luma = dot(texel.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
        if (luma < params.z) {
            return acc;
        }
    }
    let src = vec4<f32>(texel.rgb * opacity, texel.a * opacity);
    if (mode == ADD) {
        return vec4<f32>(src.rgb + acc.rgb, src.a + acc.a);
    }
    if (mode == SCREEN) {
        return vec4<f32>(src.rgb + acc.rgb * (vec3<f32>(1.0) - src.rgb),
                         src.a + acc.a * (1.0 - src.a));
    }
    if (mode == MULTIPLY) {
        return vec4<f32>(acc.rgb * src.rgb + acc.rgb * (1.0 - src.a),
                         src.a + acc.a * (1.0 - src.a));
    }
    return vec4<f32>(src.rgb + acc.rgb * (1.0 - src.a), src.a + acc.a * (1.0 - src.a));
}

fn flip(uv: vec2<f32>, params: vec4<f32>) -> vec2<f32> {
    if (params.w > 0.5) {
        return vec2<f32>(uv.x, 1.0 - uv.y);
    }
    return uv;
}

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
    var acc = vec4<f32>(0.0);
    if (stack.count > 0u) {
        let t0 = transform_uv(flip(uv_in, stack.layers[0]), stack.aspect, stack.xforms[0]);
        acc = take(acc, textureSampleLevel(layer0, sampler0, t0.xy, 0.0) * t0.z, stack.layers[0]);
    }
    if (stack.count > 1u) {
        let t1 = transform_uv(flip(uv_in, stack.layers[1]), stack.aspect, stack.xforms[1]);
        acc = take(acc, textureSampleLevel(layer1, sampler1, t1.xy, 0.0) * t1.z, stack.layers[1]);
    }
    if (stack.count > 2u) {
        let t2 = transform_uv(flip(uv_in, stack.layers[2]), stack.aspect, stack.xforms[2]);
        acc = take(acc, textureSampleLevel(layer2, sampler2, t2.xy, 0.0) * t2.z, stack.layers[2]);
    }
    if (stack.count > 3u) {
        let t3 = transform_uv(flip(uv_in, stack.layers[3]), stack.aspect, stack.xforms[3]);
        acc = take(acc, textureSampleLevel(layer3, sampler3, t3.xy, 0.0) * t3.z, stack.layers[3]);
    }
    if (stack.count > 4u) {
        let t4 = transform_uv(flip(uv_in, stack.layers[4]), stack.aspect, stack.xforms[4]);
        acc = take(acc, textureSampleLevel(layer4, sampler4, t4.xy, 0.0) * t4.z, stack.layers[4]);
    }
    if (stack.count > 5u) {
        let t5 = transform_uv(flip(uv_in, stack.layers[5]), stack.aspect, stack.xforms[5]);
        acc = take(acc, textureSampleLevel(layer5, sampler5, t5.xy, 0.0) * t5.z, stack.layers[5]);
    }
    if (stack.count > 6u) {
        let t6 = transform_uv(flip(uv_in, stack.layers[6]), stack.aspect, stack.xforms[6]);
        acc = take(acc, textureSampleLevel(layer6, sampler6, t6.xy, 0.0) * t6.z, stack.layers[6]);
    }
    if (stack.count > 7u) {
        let t7 = transform_uv(flip(uv_in, stack.layers[7]), stack.aspect, stack.xforms[7]);
        acc = take(acc, textureSampleLevel(layer7, sampler7, t7.xy, 0.0) * t7.z, stack.layers[7]);
    }
    return acc;
}

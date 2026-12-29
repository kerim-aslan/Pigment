struct CompositeParams {
    canvas_width: u32,
    canvas_height: u32,
    origin_x: u32,
    origin_y: u32,
    rect_width: u32,
    rect_height: u32,
    opacity: f32,
    // 0 = Normal, 1 = Multiply, 2 = Screen, 3 = Overlay, 4 = Add
    blend_mode: u32,
    clip_enabled: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

@group(0) @binding(0) var<uniform> params: CompositeParams;
@group(0) @binding(1) var<storage, read> src_layer: array<u32>;
@group(0) @binding(2) var<storage, read_write> dst_composite: array<u32>;
@group(0) @binding(3) var<storage, read> clip_base: array<u32>;

fn unpack_rgba8(p: u32) -> vec4<f32> {
    let r = f32(p & 0xFFu) / 255.0;
    let g = f32((p >> 8u) & 0xFFu) / 255.0;
    let b = f32((p >> 16u) & 0xFFu) / 255.0;
    let a = f32((p >> 24u) & 0xFFu) / 255.0;
    return vec4<f32>(r, g, b, a);
}

fn pack_rgba8(c: vec4<f32>) -> u32 {
    let clamped = clamp(c, vec4<f32>(0.0), vec4<f32>(1.0));
    let r = u32(round(clamped.r * 255.0));
    let g = u32(round(clamped.g * 255.0));
    let b = u32(round(clamped.b * 255.0));
    let a = u32(round(clamped.a * 255.0));
    return r | (g << 8u) | (b << 16u) | (a << 24u);
}

fn blend_channel_overlay(cb: f32, cs: f32) -> f32 {
    if (cb <= 0.5) {
        return 2.0 * cb * cs;
    }
    return 1.0 - 2.0 * (1.0 - cb) * (1.0 - cs);
}

fn blend_rgb(cb: vec3<f32>, cs: vec3<f32>, mode: u32) -> vec3<f32> {
    if (mode == 1u) {
        // Multiply
        return cb * cs;
    } else if (mode == 2u) {
        // Screen
        return 1.0 - (1.0 - cb) * (1.0 - cs);
    } else if (mode == 3u) {
        // Overlay
        return vec3<f32>(
            blend_channel_overlay(cb.r, cs.r),
            blend_channel_overlay(cb.g, cs.g),
            blend_channel_overlay(cb.b, cs.b),
        );
    } else if (mode == 4u) {
        // Add (Linear Dodge)
        return min(cb + cs, vec3<f32>(1.0));
    }
    // Normal
    return cs;
}

@compute @workgroup_size(8, 8, 1)
fn main(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.rect_width || gid.y >= params.rect_height) {
        return;
    }

    let x = params.origin_x + gid.x;
    let y = params.origin_y + gid.y;
    if (x >= params.canvas_width || y >= params.canvas_height) {
        return;
    }

    let idx = y * params.canvas_width + x;
    var factor = clamp(params.opacity, 0.0, 1.0);
    if (params.clip_enabled != 0u) {
        let base_a = f32((clip_base[idx] >> 24u) & 0xFFu) / 255.0;
        factor = factor * base_a;
    }
    let src_premul = unpack_rgba8(src_layer[idx]) * factor;
    if (src_premul.a <= 0.0) {
        return;
    }

    let dst_premul = unpack_rgba8(dst_composite[idx]);
    let sa = src_premul.a;
    let da = dst_premul.a;

    if (params.blend_mode == 0u || da <= 0.0001) {
        // Fast path for Normal blend or empty destination.
        let out_a = sa + da * (1.0 - sa);
        let out_rgb = src_premul.rgb + dst_premul.rgb * (1.0 - sa);
        dst_composite[idx] = pack_rgba8(vec4<f32>(out_rgb, out_a));
        return;
    }

    // Separable W3C/SVG compositing in premultiplied space.
    let cs = clamp(src_premul.rgb / max(sa, 0.0001), vec3<f32>(0.0), vec3<f32>(1.0));
    let cb = clamp(dst_premul.rgb / max(da, 0.0001), vec3<f32>(0.0), vec3<f32>(1.0));
    let blended = blend_rgb(cb, cs, params.blend_mode);

    let out_rgb =
        sa * da * blended
        + sa * (1.0 - da) * cs
        + da * (1.0 - sa) * cb;
    let out_a = sa + da - sa * da;

    dst_composite[idx] = pack_rgba8(vec4<f32>(out_rgb, out_a));
}

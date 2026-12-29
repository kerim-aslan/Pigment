struct MaskParams {
    canvas_width: u32,
    canvas_height: u32,
    origin_x: u32,
    origin_y: u32,
    rect_width: u32,
    rect_height: u32,
    dab_count: u32,
    alpha_lock: u32,
    stroke_color: vec4<f32>, // straight RGB + stroke Opacity ceiling in .a
    mode: u32,               // 0 = normal, 1 = erase
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

struct Dab {
    pos: vec2<f32>,
    radius: f32,
    hardness: f32,
    color: vec4<f32>, // .a holds per-dab FLOW
    mode: u32,
    angle: f32,
    tip_width: u32,
    tip_height: u32,
};

@group(0) @binding(0) var<uniform> params: MaskParams;
@group(0) @binding(1) var<storage, read> dabs: array<Dab>;
@group(0) @binding(2) var<storage, read_write> stroke_mask: array<f32>;
@group(0) @binding(3) var<storage, read> tip_mask: array<f32>;
@group(0) @binding(4) var<storage, read> base_pixels: array<u32>;
@group(0) @binding(5) var<storage, read_write> dst_pixels: array<u32>;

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

fn sample_tip_bilinear(u: f32, v: f32, w: u32, h: u32) -> f32 {
    if (u < 0.0 || u > 1.0 || v < 0.0 || v > 1.0) {
        return 0.0;
    }
    let fx = u * f32(w - 1u);
    let fy = v * f32(h - 1u);
    let x0 = u32(floor(fx));
    let y0 = u32(floor(fy));
    let x1 = min(x0 + 1u, w - 1u);
    let y1 = min(y0 + 1u, h - 1u);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);

    let c00 = tip_mask[y0 * w + x0];
    let c10 = tip_mask[y0 * w + x1];
    let c01 = tip_mask[y1 * w + x0];
    let c11 = tip_mask[y1 * w + x1];

    return mix(mix(c00, c10, tx), mix(c01, c11, tx), ty);
}

@compute @workgroup_size(8, 8, 1)
fn accumulate_and_composite(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= params.rect_width || gid.y >= params.rect_height) {
        return;
    }

    let x = params.origin_x + gid.x;
    let y = params.origin_y + gid.y;
    if (x >= params.canvas_width || y >= params.canvas_height) {
        return;
    }

    let idx = y * params.canvas_width + x;
    var cov = stroke_mask[idx];
    let p = vec2<f32>(f32(x) + 0.5, f32(y) + 0.5);

    for (var i = 0u; i < params.dab_count; i = i + 1u) {
        let dab = dabs[i];
        let delta = p - dab.pos;
        let dist_sq = dot(delta, delta);
        let r_sq = dab.radius * dab.radius;
        if (dist_sq > r_sq) {
            continue;
        }

        var edge = 0.0;
        if (dab.tip_width > 1u && dab.tip_height > 1u) {
            let c = cos(-dab.angle);
            let s = sin(-dab.angle);
            let rot = vec2<f32>(
                delta.x * c - delta.y * s,
                delta.x * s + delta.y * c,
            );
            let uv = (rot / max(dab.radius * 2.0, 0.0001)) + vec2<f32>(0.5, 0.5);
            edge = sample_tip_bilinear(uv.x, uv.y, dab.tip_width, dab.tip_height);
        } else {
            let dist = sqrt(dist_sq);
            let norm = dist / max(dab.radius, 0.0001);
            let inner = clamp(dab.hardness, 0.0, 0.999);
            edge = 1.0 - smoothstep(inner, 1.0, norm);
        }

        let deposit = clamp(dab.color.a * edge, 0.0, 1.0);
        // Smooth coverage buildup capped strictly at 1.0.
        cov = cov + deposit * (1.0 - cov);
    }

    stroke_mask[idx] = cov;

    let alpha = clamp(cov * params.stroke_color.a, 0.0, 1.0);
    let orig = unpack_rgba8(base_pixels[idx]);
    var dst = orig;

    if (params.mode == 1u) {
        dst = orig * (1.0 - alpha);
    } else if (alpha > 0.0001) {
        let src_rgb = params.stroke_color.rgb * alpha;
        let inv_a = 1.0 - alpha;
        dst = vec4<f32>(src_rgb + orig.rgb * inv_a, alpha + orig.a * inv_a);
    }

    if (params.alpha_lock != 0u) {
        if (dst.a > 0.0001) {
            let unpremul = clamp(dst.rgb / dst.a, vec3<f32>(0.0), vec3<f32>(1.0));
            dst = vec4<f32>(unpremul * orig.a, orig.a);
        } else {
            dst = orig;
        }
    }

    dst_pixels[idx] = pack_rgba8(dst);
}

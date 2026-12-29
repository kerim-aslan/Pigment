struct Params {
    canvas_width: u32,
    canvas_height: u32,
    origin_x: u32,
    origin_y: u32,
    rect_width: u32,
    rect_height: u32,
    dab_count: u32,
    alpha_lock: u32,
};

struct Dab {
    pos: vec2<f32>,      // center in canvas pixel coordinates
    radius: f32,
    hardness: f32,       // 0.0 (soft) .. 1.0 (hard)
    color: vec4<f32>,    // straight RGBA (0.0 .. 1.0); .a is per-dab FLOW
    mode: u32,           // 0 = normal src-over, 1 = erase, 2 = smudge/wet-mix
    angle: f32,          // rotation angle in radians
    tip_width: u32,      // 0 = procedural round tip
    tip_height: u32,
};

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var<storage, read> dabs: array<Dab>;
@group(0) @binding(2) var<storage, read_write> pixels: array<u32>;
@group(0) @binding(3) var<storage, read> tip_mask: array<f32>;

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

    let top = mix(c00, c10, tx);
    let bot = mix(c01, c11, tx);
    return mix(top, bot, ty);
}

fn sample_layer_clamped(x: i32, y: i32) -> vec4<f32> {
    let cx = u32(clamp(x, 0, i32(params.canvas_width) - 1));
    let cy = u32(clamp(y, 0, i32(params.canvas_height) - 1));
    return unpack_rgba8(pixels[cy * params.canvas_width + cx]);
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
    // Pixels are stored as premultiplied RGBA8.
    let orig = unpack_rgba8(pixels[idx]);
    var dst = orig;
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

        let alpha = clamp(dab.color.a * edge, 0.0, 1.0);
        if (alpha <= 0.0001) {
            continue;
        }

        if (dab.mode == 1u) {
            // Erase (destination-out) in premultiplied space.
            dst = dst * (1.0 - alpha);
        } else if (dab.mode == 2u) {
            // Smudge / wet-mix: pull neighboring pigment softly along stroke angle.
            let pull = max(dab.radius * 0.25, 1.0);
            let sx = i32(round(f32(x) - cos(dab.angle) * pull));
            let sy = i32(round(f32(y) - sin(dab.angle) * pull));
            let c0 = sample_layer_clamped(sx, sy);
            let c1 = sample_layer_clamped(sx - 1, sy);
            let c2 = sample_layer_clamped(sx + 1, sy);
            let c3 = sample_layer_clamped(sx, sy - 1);
            let c4 = sample_layer_clamped(sx, sy + 1);
            let pulled = (c0 * 2.0 + c1 + c2 + c3 + c4) / 6.0;
            dst = mix(dst, pulled, alpha);
        } else {
            // Normal blend (source-over) in premultiplied space.
            let src_rgb = dab.color.rgb * alpha;
            let inv_a = 1.0 - alpha;
            dst = vec4<f32>(src_rgb + dst.rgb * inv_a, alpha + dst.a * inv_a);
        }
    }

    if (params.alpha_lock != 0u) {
        // Preserve original alpha while keeping the newly painted RGB scaled to orig.a.
        if (dst.a > 0.0001) {
            let unpremul = clamp(dst.rgb / dst.a, vec3<f32>(0.0), vec3<f32>(1.0));
            dst = vec4<f32>(unpremul * orig.a, orig.a);
        } else {
            dst = orig;
        }
    }

    pixels[idx] = pack_rgba8(dst);
}

// Applies strokes with a second brush, wet edges or picked up colours. Follows
// `composite.wgsl`.
struct Rich {
    // 0 without a second brush, then in the order of `DualMode`.
    mode: u32,
    // Whether `mask` and `tail` have colours, with the coverage as their alpha.
    colored: u32,
    edges: f32,
}

@group(0) @binding(8) var<uniform> rich: Rich;
@group(0) @binding(9) var second: texture_2d<f32>;
@group(0) @binding(10) var second_tail: texture_2d<f32>;

fn combined(a: f32, b: f32) -> f32 {
    switch rich.mode {
        case 1u: { return a * b; }
        case 2u: { return min(a, b); }
        case 3u: { return max(a - b, 0.0); }
        case 4u: {
            return select(1.0 - 2.0 * (1.0 - a) * (1.0 - b), 2.0 * a * b, a < 0.5);
        }
        case 5u: { return max(a + b - 1.0, 0.0); }
        default: { return a; }
    }
}

// Water carries the paint outwards, to where the stroke thins out.
fn wet_edge(a: f32) -> f32 {
    let pooled = smoothstep(0.0, 0.3, a) * (1.0 - 0.62 * smoothstep(0.3, 0.95, a));
    return mix(a, pooled, rich.edges);
}

@fragment
fn fs_rich(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    let below = textureLoad(base, p, 0);
    let m = textureLoad(mask, p, 0);
    let t = textureLoad(tail, min(p, vec2i(textureDimensions(tail)) - 1), 0);
    var color = paint.color;
    var covered = m.r + t.r * (1.0 - m.r);
    if rich.colored != 0u {
        // The tail is on top.
        let all_ = t + m * (1.0 - t.a);
        covered = all_.a;
        color = clamp(all_.rgb / max(all_.a, 1e-6), vec3f(0.0), vec3f(1.0));
    }
    if rich.mode != 0u {
        let b = stretched(second, p);
        covered = combined(covered, b + stretched(second_tail, p) * (1.0 - b));
    }
    covered = wet_edge(covered);
    let a = covered * paint.opacity * stretched(selection, p) * through_paper(pos.xy);
    if paint.lock_alpha != 0u {
        let changed = select(vec4f(color, 1.0) * below.a, below, paint.erase != 0u);
        return mix(below, changed, a);
    }
    if paint.erase != 0u {
        return below * (1.0 - a);
    }
    return vec4f(color, 1.0) * paint.cover * a + below * (1.0 - a);
}

// Puts one image on top of another. Has to match core-engine's blend.rs.
struct Settings {
    opacity: f32,
    mode: u32,
    clip: u32,
}

@group(0) @binding(0) var<uniform> settings: Settings;
@group(1) @binding(0) var source: texture_2d<f32>;
// Where this has black paint, the source is hidden. A single pixel stands for the whole tile.
@group(2) @binding(0) var mask: texture_2d<f32>;
@group(3) @binding(0) var backdrop: texture_2d<f32>;

// Instead of a blend mode: the source is the backdrop with a whole folder on top of it.
const FADE: u32 = 99u;

// How much of the source is left.
fn share(p: vec2i) -> f32 {
    let at = min(p, vec2i(textureDimensions(mask)) - 1);
    return (1.0 - textureLoad(mask, at, 0).a) * settings.opacity;
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Normal blending, with the backdrop left to the hardware.
@fragment
fn fs_over(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    return textureLoad(source, p, 0) * share(p);
}

@fragment
fn fs_mix(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    let b = textureLoad(backdrop, p, 0);
    let part = share(p);
    let s = textureLoad(source, p, 0) * part;
    if (settings.mode == FADE) {
        return s + b * (1.0 - part);
    }
    let mixed = mix_colors(straight(b), straight(s));
    let outside = select(1.0 - b.a, 0.0, settings.clip != 0u);
    let color = s.rgb * outside + b.rgb * (1.0 - s.a) + s.a * b.a * mixed;
    let alpha = select(s.a + b.a - s.a * b.a, b.a, settings.clip != 0u);
    return vec4f(color, alpha);
}

fn straight(c: vec4f) -> vec3f {
    return clamp(c.rgb / max(c.a, 1e-6), vec3f(0.0), vec3f(1.0));
}

fn mix_colors(b: vec3f, s: vec3f) -> vec3f {
    switch settings.mode {
        case 1u: { return min(b, s); }
        case 2u: { return b * s; }
        case 3u: { return vec3f(burn(b.r, s.r), burn(b.g, s.g), burn(b.b, s.b)); }
        case 4u: { return max(b, s); }
        case 5u: { return screen(b, s); }
        case 6u: { return vec3f(dodge(b.r, s.r), dodge(b.g, s.g), dodge(b.b, s.b)); }
        case 7u: { return min(b + s, vec3f(1.0)); }
        case 8u: { return hard_light(s, b); }
        case 9u: { return soft_light(b, s); }
        case 10u: { return hard_light(b, s); }
        case 11u: { return abs(b - s); }
        case 12u: { return b + s - 2.0 * b * s; }
        case 13u: { return set_lum(set_sat(s, sat(b)), lum(b)); }
        case 14u: { return set_lum(set_sat(b, sat(s)), lum(b)); }
        case 15u: { return set_lum(s, lum(b)); }
        case 16u: { return set_lum(b, lum(s)); }
        case 17u: { return max(b + s - 1.0, vec3f(0.0)); }
        case 18u: { return select(b, s, lum(s) < lum(b)); }
        case 19u: { return select(b, s, lum(s) > lum(b)); }
        case 20u: { return vec3f(vivid(b.r, s.r), vivid(b.g, s.g), vivid(b.b, s.b)); }
        case 21u: { return clamp(b + 2.0 * s - 1.0, vec3f(0.0), vec3f(1.0)); }
        case 22u: { return max(min(b, 2.0 * s), 2.0 * s - 1.0); }
        case 23u: { return select(vec3f(0.0), vec3f(1.0), b + s >= vec3f(0.999)); }
        case 24u: { return max(b - s, vec3f(0.0)); }
        case 25u: { return min(b / max(s, vec3f(1e-6)), vec3f(1.0)); }
        default: { return s; }
    }
}

fn burn(b: f32, s: f32) -> f32 {
    // White stays white. GPU division does not always return exactly 1 for it.
    if (b >= 0.9999) { return 1.0; }
    if (s <= 0.0) { return 0.0; }
    return 1.0 - min((1.0 - b) / s, 1.0);
}

fn dodge(b: f32, s: f32) -> f32 {
    if (b <= 0.0) { return 0.0; }
    if (s >= 1.0) { return 1.0; }
    return min(b / (1.0 - s), 1.0);
}

fn vivid(b: f32, s: f32) -> f32 {
    if (s <= 0.5) { return burn(b, 2.0 * s); }
    return dodge(b, 2.0 * s - 1.0);
}

fn screen(b: vec3f, s: vec3f) -> vec3f {
    return b + s - b * s;
}

fn hard_light(b: vec3f, s: vec3f) -> vec3f {
    return select(screen(b, 2.0 * s - 1.0), b * 2.0 * s, s <= vec3f(0.5));
}

fn soft_light(b: vec3f, s: vec3f) -> vec3f {
    let d = select(sqrt(b), ((16.0 * b - 12.0) * b + 4.0) * b, b <= vec3f(0.25));
    let dark = b - (1.0 - 2.0 * s) * b * (1.0 - b);
    return select(b + (2.0 * s - 1.0) * (d - b), dark, s <= vec3f(0.5));
}

fn lum(c: vec3f) -> f32 {
    return dot(c, vec3f(0.3, 0.59, 0.11));
}

fn low(c: vec3f) -> f32 {
    return min(min(c.r, c.g), c.b);
}

fn high(c: vec3f) -> f32 {
    return max(max(c.r, c.g), c.b);
}

fn sat(c: vec3f) -> f32 {
    return high(c) - low(c);
}

fn set_sat(c: vec3f, s: f32) -> vec3f {
    let range = sat(c);
    if (range <= 0.0) { return vec3f(0.0); }
    return (c - low(c)) / range * s;
}

fn set_lum(color: vec3f, target_lum: f32) -> vec3f {
    var c = color + (target_lum - lum(color));
    let l = lum(c);
    let n = low(c);
    let x = high(c);
    if (n < 0.0) { c = l + (c - l) * l / (l - n); }
    if (x > 1.0) { c = l + (c - l) * (1.0 - l) / (x - l); }
    return c;
}

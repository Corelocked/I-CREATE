// Changes the colours of a tile. Has to match core-engine's adjust.rs.
struct Factors {
    turn: vec2f,
    saturation: f32,
    brightness: f32,
    tint: vec3f,
    contrast: f32,
    invert: u32,
}

@group(0) @binding(0) var<uniform> factors: Factors;
@group(1) @binding(0) var paint: texture_2d<f32>;
@group(1) @binding(1) var selection: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    let before = textureLoad(paint, p, 0);
    // A single pixel stands for the whole tile.
    let last = vec2i(textureDimensions(selection)) - 1;
    let part = textureLoad(selection, min(p, last), 0).r;
    if (before.a <= 0.0 || part <= 0.0) {
        return before;
    }
    let after = adjusted(clamp(before.rgb / before.a, vec3f(0.0), vec3f(1.0))) * before.a;
    return vec4f(mix(before.rgb, after, part), before.a);
}

fn adjusted(color: vec3f) -> vec3f {
    var c = select(color, 1.0 - color, factors.invert != 0u);
    let was = lum(c);
    let grey = (c.r + c.g + c.b) / 3.0 * (1.0 - factors.turn.x);
    let side = (c.brg - c.gbr) * factors.turn.y * 0.57735027;
    c = max(c * factors.turn.x + grey + side, vec3f(0.0));
    let turned = max(lum(c), 1e-6);
    let scale = sqrt(was / turned);
    let l = turned * scale;
    c = fit(c * scale, l);
    c = fit(l + (c - l) * factors.saturation, l);
    let gain = factors.brightness / (1.0 + l * (factors.brightness - 1.0));
    c = fit(c * gain, l * gain);
    return clamp(contrast(c, factors.contrast) * factors.tint, vec3f(0.0), vec3f(1.0));
}

fn contrast(c: vec3f, k: f32) -> vec3f {
    let far = c * 2.0 - 1.0;
    let bend = 1.0 + abs(far) * max(k - 1.0, 0.0);
    return 0.5 + far * k / bend * 0.5;
}

fn fit(c: vec3f, lightness: f32) -> vec3f {
    let l = clamp(lightness, 0.0, 1.0);
    let low = min(min(c.r, c.g), c.b);
    let high = max(max(c.r, c.g), c.b);
    var much = 1.0;
    if (low < 0.0) { much = l / (l - low); }
    if (high > 1.0) { much = min(much, (1.0 - l) / (high - l)); }
    return l + (c - l) * much;
}

fn lum(c: vec3f) -> f32 {
    return dot(c, vec3f(0.3, 0.59, 0.11));
}

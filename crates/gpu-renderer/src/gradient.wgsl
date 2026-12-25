// Puts a gradient on a tile. Has to match core-engine's gradient.rs.
struct Fill {
    start: vec2f,
    way: vec2f,
    kind: u32,
    count: u32,
    strength: f32,
    // 1 keeps the shape of the paint, and 2 is for a mask, where only how dark it is matters.
    how: u32,
    // Not premultiplied.
    colors: array<vec4f, 8>,
    // Where on the way each of them is, four in each.
    places: array<vec4f, 2>,
}

struct Place {
    // Of the first pixel on the canvas.
    origin: vec2f,
}

@group(0) @binding(0) var<uniform> fill: Fill;
@group(1) @binding(0) var base: texture_2d<f32>;
@group(1) @binding(1) var selection: texture_2d<f32>;
@group(1) @binding(2) var<uniform> place: Place;

const TAU: f32 = 6.283185307;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

fn stop_at(i: u32) -> f32 {
    return fill.places[i / 4u][i % 4u];
}

fn stop_color(i: u32) -> vec4f {
    let c = fill.colors[i];
    return vec4f(c.rgb, 1.0) * c.a;
}

fn color_at(t: f32) -> vec4f {
    var found = stop_color(0u);
    for (var i = 1u; i < fill.count; i += 1u) {
        let a = stop_at(i - 1u);
        let b = stop_at(i);
        if (t >= b) {
            found = stop_color(i);
        } else if (t > a) {
            return mix(stop_color(i - 1u), stop_color(i), (t - a) / (b - a));
        }
    }
    return found;
}

fn paint_at(pos: vec2f) -> vec4f {
    let off = pos - fill.start;
    let size = max(dot(fill.way, fill.way), 1e-6);
    let along = dot(off, fill.way);
    if (fill.kind == 0u) { return color_at(along / size); }
    if (fill.kind == 1u) { return color_at(length(off) / sqrt(size)); }
    if (fill.kind == 2u) { return color_at(abs(along / size)); }
    let across = fill.way.x * off.y - fill.way.y * off.x;
    // The angle of nothing is not defined.
    var turn = 0.0;
    if (dot(off, off) > 0.0) { turn = atan2(across, along) / TAU; }
    let t = turn - floor(turn);
    // Where the end meets the start, it is as soft as any other edge.
    let pixel = 1.0 / (TAU * max(length(off), 0.5));
    let part = select(t, t - 1.0, t > 0.5) / pixel + 0.5;
    if (part >= 0.0 && part <= 1.0) {
        return mix(color_at(1.0), color_at(0.0), part);
    }
    return color_at(t);
}

// One of the colours that 8 bits can hold, with noise that hides the steps between them. Never
// moves one that is exactly one of those, and as the noise is the same for all channels, colours
// stay premultiplied. Left to the GPU, rounding makes everything slightly darker on some.
fn rounded(color: vec4f, pos: vec2f) -> vec4f {
    let n = fract(52.9829189 * fract(dot(floor(pos), vec2f(0.06711056, 0.00583715))));
    return clamp(floor(color * 255.0 + 0.5 + (n - 0.5) * 0.98) / 255.0, vec4f(0.0), vec4f(1.0));
}

@fragment
fn fs(@builtin(position) at: vec4f) -> @location(0) vec4f {
    let p = vec2i(at.xy);
    let below = textureLoad(base, p, 0);
    // A single pixel stands for the whole tile.
    let last = vec2i(textureDimensions(selection)) - 1;
    let part = textureLoad(selection, min(p, last), 0).r;
    let pos = place.origin + at.xy;
    let paint = paint_at(pos) * fill.strength * part;
    if (paint.a <= 0.0) {
        return below;
    }
    if (fill.how == 1u) {
        let rgb = below.rgb * (1.0 - paint.a) + paint.rgb * below.a;
        let mixed = rounded(vec4f(rgb, 0.0), pos);
        return vec4f(min(mixed.rgb, vec3f(below.a)), below.a);
    }
    if (fill.how == 2u) {
        let dark = paint.a - dot(paint.rgb, vec3f(0.3, 0.59, 0.11));
        let hides = dark + below.a * (1.0 - paint.a);
        return rounded(vec4f(0.0, 0.0, 0.0, hides), pos) * vec4f(0.0, 0.0, 0.0, 1.0);
    }
    let mixed = rounded(paint + below * (1.0 - paint.a), pos);
    return vec4f(min(mixed.rgb, vec3f(mixed.a)), mixed.a);
}

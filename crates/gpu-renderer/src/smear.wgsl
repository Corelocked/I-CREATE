// Moves or softens the paint under one dab. Follows `tip.wgsl`.

// The paint around the dab as it was before.
@group(1) @binding(0) var before: texture_2d<f32>;
@group(1) @binding(1) var selection: texture_2d<f32>;

struct SmearIn {
    // How far the paint moves in whole pixels, how much of it, and how far it spreads.
    @location(6) smear: vec4f,
    // What to add to a position in the tile to find it in `before`, and whether the shape of
    // the paint stays as it is.
    @location(7) source: vec4f,
    // The part of `before` that has pixels of the canvas.
    @location(8) bounds: vec4f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32, dab: DabIn, more: SmearIn) -> Shape {
    var out = place(i, dab);
    out.smear = more.smear;
    out.source = more.source;
    out.bounds = more.bounds;
    return out;
}

fn read(at: vec2f, bounds: vec4f) -> vec4f {
    let inside = clamp(at, bounds.xy + 0.5, bounds.zw - 0.5);
    return textureSampleLevel(before, clamped, inside / vec2f(textureDimensions(before)), 0.0);
}

@fragment
fn fs(in: Shape) -> @location(0) vec4f {
    let at = in.pos.xy + in.source.xy;
    let old = textureLoad(before, vec2i(at), 0);
    let p = min(vec2i(in.pos.xy), vec2i(textureDimensions(selection)) - 1);
    let amount = coverage(in) * in.smear.z * textureLoad(selection, p, 0).r;
    let radius = in.smear.w;
    var after = vec4f(0.0);
    if radius > 0.0 {
        var total = 0.0;
        for (var y = -3; y <= 3; y++) {
            for (var x = -3; x <= 3; x++) {
                let step = vec2f(f32(x), f32(y));
                let weight = exp(-dot(step, step) / 4.5);
                after += read(at + step * radius / 3.0, in.bounds) * weight;
                total += weight;
            }
        }
        after /= total;
    } else {
        after = read(at - in.smear.xy, in.bounds);
    }
    let mixed = mix(old, after, amount);
    if in.source.z == 0.0 {
        return mixed;
    }
    // Only the colour changes.
    if mixed.a <= 0.0 {
        return old;
    }
    return vec4f(min(mixed.rgb / mixed.a, vec3f(1.0)) * old.a, old.a);
}

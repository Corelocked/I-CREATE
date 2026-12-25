// Puts what was drawn from a mesh, at twice the size, on what is left of a tile.
@group(0) @binding(0) var drawn: texture_2d<f32>;
@group(1) @binding(0) var base: texture_2d<f32>;
@group(1) @binding(1) var lifted: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

// What is left of the tile, and what was drawn.
struct Both {
    below: vec4f,
    top: vec4f,
}

fn look(pos: vec4f) -> Both {
    let p = vec2i(pos.xy);
    // A single pixel stands for the whole tile. Where a missing tile is a single empty pixel,
    // reading beyond it gives nothing as well.
    let gone = textureLoad(lifted, min(p, vec2i(textureDimensions(lifted)) - 1), 0).r;
    let below = textureLoad(base, p, 0) * (1.0 - gone);
    let q = p * 2;
    let top = (textureLoad(drawn, q, 0)
        + textureLoad(drawn, q + vec2i(1, 0), 0)
        + textureLoad(drawn, q + vec2i(0, 1), 0)
        + textureLoad(drawn, q + vec2i(1, 1), 0)) * 0.25;
    return Both(below, top);
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let both = look(pos);
    return both.top + both.below * (1.0 - both.top.a);
}

// The paint has the same edges. If the mask was as soft there, what it hides would shine
// through, so it counts fully wherever there is any of it.
@fragment
fn fs_mask(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let both = look(pos);
    if both.top.r == 0.0 {
        return both.below;
    }
    // What stayed in place is still hidden, just as if it was only moved.
    let hidden = min(both.top.a / both.top.r, 1.0);
    return vec4f(0.0, 0.0, 0.0, hidden + both.below.a * (1.0 - hidden));
}

// Liquify keeps a map of the whole canvas, which says how far from each place its paint comes.
// The map is coarser than the canvas, as it is smooth.

struct Common {
    // Of the canvas, in pixels.
    size: vec2f,
    // Pixels for each entry of the map.
    cell: f32,
}

struct Item {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) a: vec4f,
    @location(1) @interpolate(flat) b: vec4f,
}

fn corner(i: u32) -> vec2f {
    return vec2f(f32(i & 1u), f32(i >> 1u));
}

// Covers the target.
fn everything(i: u32, a: vec4f, b: vec4f) -> Item {
    return Item(vec4f(corner(i) * 2.0 - 1.0, 0.0, 1.0), a, b);
}

// `at` is a position on the canvas. The format of the map cannot be filtered by the GPU.
fn look_up(map: texture_2d<f32>, at: vec2f, cell: f32) -> vec2f {
    let last = vec2i(textureDimensions(map)) - 1;
    let p = clamp(at / cell - 0.5, vec2f(0.0), vec2f(last));
    let i = vec2i(floor(p));
    let f = p - floor(p);
    let j = min(i + 1, last);
    let top = mix(textureLoad(map, i, 0).rg, textureLoad(map, vec2i(j.x, i.y), 0).rg, f.x);
    let bottom = mix(textureLoad(map, vec2i(i.x, j.y), 0).rg, textureLoad(map, j, 0).rg, f.x);
    return mix(top, bottom, f.y);
}

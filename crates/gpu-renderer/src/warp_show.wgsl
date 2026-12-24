// Fetches the paint of one tile from where the map says. Follows `warp_common.wgsl`.
// Drawn once for each tile array that has some of it, adding up.

@group(0) @binding(0) var tiles: texture_2d_array<f32>;
@group(1) @binding(0) var<uniform> info: Common;
@group(1) @binding(1) var map: texture_2d<f32>;
// For each tile of the canvas, one more than the number of its array and the layer in there.
@group(1) @binding(2) var table: texture_2d<u32>;

const TILE: i32 = 256;

// a: where the tile is, and the number of the array.
@vertex
fn vs(@builtin(vertex_index) i: u32, @location(0) a: vec4f, @location(1) b: vec4f) -> Item {
    return everything(i, a, b);
}

@fragment
fn fs(in: Item) -> @location(0) vec4f {
    let at = in.a.xy + in.pos.xy;
    if any(at > info.size) {
        return vec4f(0.0);
    }
    let from_ = clamp(at + look_up(map, at, info.cell), vec2f(0.5), info.size - 0.5) - 0.5;
    let first = vec2i(floor(from_));
    let part = from_ - floor(from_);
    var sum = vec4f(0.0);
    for (var i = 0u; i < 4u; i++) {
        let which = vec2i(i32(i & 1u), i32(i >> 1u));
        let shares = select(1.0 - part, part, which == vec2i(1));
        let weight = shares.x * shares.y;
        if weight == 0.0 {
            continue;
        }
        let pixel = first + which;
        let entry = textureLoad(table, pixel / TILE, 0).rg;
        if entry.r == u32(in.a.z) + 1u {
            sum += weight * textureLoad(tiles, pixel % TILE, entry.g, 0);
        }
    }
    return sum;
}

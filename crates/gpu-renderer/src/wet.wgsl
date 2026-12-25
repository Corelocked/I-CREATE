// What a brush picks up from the layer. Follows `pigment.wgsl`.
//
// The brush has some lanes side by side, like bristles. Each cell of the textures is a row of
// them at one station along the stroke.
struct Wet {
    color: vec3f,
    mixing: f32,
    canvas: vec2f,
    keep: f32,
}

@group(0) @binding(0) var tiles: texture_2d_array<f32>;
@group(0) @binding(1) var smooth_: sampler;

// In the passes that need it, the paint that was found, before it is dragged along.
@group(1) @binding(0) var found: texture_2d<f32>;
@group(1) @binding(1) var<uniform> wet: Wet;

const LANES: f32 = 8.0;
const COLUMNS: u32 = 128u;
const ROWS: u32 = 64u;
const CELLS: u32 = COLUMNS * ROWS;
// From one station to the next.
const STRIDE: u32 = 24u;
const TILE: f32 = 256.0;

fn corner(i: u32) -> vec2f {
    return vec2f(f32(i & 1u), f32(i >> 1u));
}

fn in_cell(cell: u32, at: vec2f) -> vec4f {
    let place = vec2f(f32(cell % COLUMNS), f32(cell / COLUMNS)) + at;
    let uv = place / vec2f(f32(COLUMNS), f32(ROWS));
    return vec4f(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0, 0.0, 1.0);
}

struct Look {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) center: vec2f,
    // From the middle of the brush to the side of its last lane.
    @location(1) @interpolate(flat) across: vec2f,
    // Where the tile begins on the canvas, and its layer in the texture.
    @location(2) @interpolate(flat) tile: vec4f,
}

@vertex
fn vs_look(
    @builtin(vertex_index) i: u32,
    @location(0) center: vec2f,
    @location(1) across: vec2f,
    @location(2) tile: vec4f,
) -> Look {
    return Look(in_cell(u32(tile.w), corner(i)), center, across, tile);
}

// The part of a lane that is on this tile. All parts are added up.
@fragment
fn fs_look(in: Look) -> @location(0) vec4f {
    let lane = floor(in.pos.x) % LANES;
    let along = vec2f(in.across.y, -in.across.x);
    var sum = vec4f(0.0);
    for (var i = 0; i < 4; i++) {
        let u = (lane + (f32(i) + 0.5) / 4.0) / LANES * 2.0 - 1.0;
        let reach = sqrt(1.0 - u * u);
        for (var j = 0; j < 4; j++) {
            let v = ((f32(j) + 0.5) / 2.0 - 1.0) * reach;
            // There is nothing beyond the edge of the canvas, not even emptiness.
            let there = in.center + in.across * u + along * v;
            let at = clamp(there, vec2f(0.5), wet.canvas - 0.5) - in.tile.xy;
            if all(at >= vec2f(0.0)) && all(at < vec2f(TILE)) {
                let uv = clamp(at, vec2f(0.5), vec2f(TILE - 0.5)) / TILE;
                sum += textureSampleLevel(tiles, smooth_, uv, i32(in.tile.z), 0.0);
            }
        }
    }
    return sum / 16.0;
}

struct Station {
    @builtin(position) pos: vec4f,
    // The cell, how many stations there are up to this one, and how dry the brush is.
    @location(0) @interpolate(flat) at: vec4f,
}

@vertex
fn vs_station(@builtin(vertex_index) i: u32, @location(0) at: vec4f) -> Station {
    return Station(in_cell(u32(at.x), corner(i)), at);
}

@fragment
fn fs_wipe(in: Station) -> @location(0) vec4f {
    return vec4f(0.0);
}

// The paint that a lane lays down: its colour, and how much of it there is.
@fragment
fn fs_load(in: Station) -> @location(0) vec4f {
    let cell = u32(in.at.x);
    let lane = u32(in.pos.x) % u32(LANES);
    var weight = 1.0;
    var total = 0.0;
    var sum = vec4f(0.0);
    for (var i = 0u; i < u32(in.at.y); i++) {
        let c = (cell + CELLS - i * STRIDE) % CELLS;
        let from_ = vec2u(c % COLUMNS * u32(LANES) + lane, c / COLUMNS);
        sum += textureLoad(found, from_, 0) * weight;
        total += weight;
        weight *= wet.keep;
    }
    let carried = sum / total;
    // Nothing comes from transparent places.
    let taken = wet.mixing * carried.a;
    let amount = 1.0 - in.at.z + in.at.z * taken;
    if amount <= 0.0 {
        return vec4f(0.0);
    }
    let theirs = clamp(carried.rgb / max(carried.a, 1e-4), vec3f(0.0), vec3f(1.0));
    let color = mix_colors(wet.color, theirs, clamp(taken / amount, 0.0, 1.0));
    return vec4f(color * amount, amount);
}

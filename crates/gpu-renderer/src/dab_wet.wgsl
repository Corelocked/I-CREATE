// Stamps dabs that differ in colour. Follows `tip.wgsl`.

// What each lane of the brush lays down, from `fs_load` in `wet.wgsl`.
@group(1) @binding(0) var load: texture_2d<f32>;

const LANES: f32 = 8.0;
const COLUMNS: f32 = 128.0;
const ROWS: f32 = 64.0;

struct WetIn {
    // From the middle of the brush to the side of its last lane, divided by its length twice.
    @location(6) across: vec2f,
    // The cells of two stations, and how far it is from the first to the second.
    @location(7) stations: vec3f,
}

@vertex
fn vs(@builtin(vertex_index) i: u32, dab: DabIn, wet: WetIn) -> Shape {
    var out = place(i, dab);
    out.smear = vec4f(wet.across, dab.center);
    out.source = vec4f(wet.stations, 0.0);
    return out;
}

fn read(cell: f32, lane: f32) -> vec4f {
    let row = floor(cell / COLUMNS);
    let at = vec2f((cell - row * COLUMNS) * LANES + lane, row + 0.5);
    return textureSampleLevel(load, clamped, at / vec2f(COLUMNS * LANES, ROWS), 0.0);
}

@fragment
fn fs(in: Shape) -> @location(0) vec4f {
    let side = dot(in.pos.xy - in.smear.zw, in.smear.xy);
    // Not into the cell next to it.
    let lane = clamp((side * 0.5 + 0.5) * LANES, 0.5, LANES - 0.5);
    let paint = mix(read(in.source.x, lane), read(in.source.y, lane), in.source.z);
    return paint * coverage(in);
}

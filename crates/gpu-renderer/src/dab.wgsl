// Stamps dabs into a stroke tile's coverage mask.
@group(0) @binding(0) var grain_map: texture_2d<f32>;

const TILE: f32 = 256.0;

struct VsOut {
    @builtin(position) pos: vec4f,
    // Position in the dab's own frame, in pixels.
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) radii: vec2f,
    // hardness, flow, grain
    @location(2) @interpolate(flat) look: vec3f,
}

@vertex
fn vs(
    @builtin(vertex_index) i: u32,
    @location(0) center: vec2f,
    @location(1) radii: vec2f,
    @location(2) axis: vec2f,
    @location(3) look: vec3f,
) -> VsOut {
    let corner = vec2f(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0;
    let local = corner * radii * (1.0 + 0.5 / min(radii.x, radii.y));
    let p = center + axis * local.x + vec2f(-axis.y, axis.x) * local.y;
    let clip = vec4f(p.x / TILE * 2.0 - 1.0, 1.0 - p.y / TILE * 2.0, 0.0, 1.0);
    return VsOut(clip, local, radii, look);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    let d = length(in.local / in.radii);
    // Even the hardest edge is spread over one pixel.
    let half_pixel = 0.5 / min(in.radii.x, in.radii.y);
    let inner = max(min(in.look.x, 1.0 - half_pixel), 0.0);
    var a = (1.0 - smoothstep(inner, 1.0 + half_pixel, d)) * in.look.y;
    // The grain repeats every tile, so it lines up across tile borders.
    let g = textureLoad(grain_map, vec2i(in.pos.xy) & vec2i(255), 0).r;
    a *= mix(1.0, smoothstep(0.35, 0.65, g), in.look.z);
    return vec4f(a);
}

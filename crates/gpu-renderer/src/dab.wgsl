// Stamps dabs into a stroke tile's coverage mask.
@group(0) @binding(0) var grain_map: texture_2d<f32>;
@group(0) @binding(1) var tip: texture_2d<f32>;
@group(0) @binding(2) var tip_sampler: sampler;

const TILE: f32 = 256.0;

struct VsOut {
    @builtin(position) pos: vec4f,
    // Position in the dab's own frame, in pixels.
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) radii: vec2f,
    // Hardness, or -1 for the tip image. Then flow and grain.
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

fn round_tip(in: VsOut) -> f32 {
    let d = length(in.local / in.radii);
    // How quickly `d` grows here: along a flat tip more slowly than across it.
    let slope = max(
        length(in.local / (in.radii * in.radii)) / max(d, 1e-6),
        1.0 / max(in.radii.x, in.radii.y),
    );
    // Even the hardest edge is spread over one pixel.
    let half_pixel = 0.5 * slope;
    let inner = max(min(in.look.x, 1.0 - half_pixel), 0.0);
    return 1.0 - smoothstep(inner, 1.0 + half_pixel, d);
}

fn image_tip(in: VsOut) -> f32 {
    let uv = in.local / in.radii * 0.5 + 0.5;
    // Where a pixel of the tip is about as large as one of the canvas. Not done in `vs`:
    // the derived layout needs a texture to be used by one stage only.
    let side = f32(textureDimensions(tip).x);
    let level = max(log2(side / (2.0 * sqrt(in.radii.x * in.radii.y))), 0.0);
    // Images that reach their border would otherwise end in a jagged edge.
    let edge = clamp(in.radii - abs(in.local) + 0.5, vec2f(0.0), vec2f(1.0));
    return textureSampleLevel(tip, tip_sampler, uv, level).r * edge.x * edge.y;
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    var a = in.look.y;
    if in.look.x < 0.0 {
        a *= image_tip(in);
    } else {
        a *= round_tip(in);
    }
    // The grain repeats every tile, so it lines up across tile borders.
    let g = textureLoad(grain_map, vec2i(in.pos.xy) & vec2i(255), 0).r;
    a *= mix(1.0, smoothstep(0.35, 0.65, g), in.look.z);
    return vec4f(a);
}

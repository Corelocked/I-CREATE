// The shape of a dab, shared by everything that draws with a brush.
@group(0) @binding(0) var paper: texture_2d<f32>;
@group(0) @binding(1) var tip: texture_2d<f32>;
@group(0) @binding(2) var clamped: sampler;
@group(0) @binding(3) var repeated: sampler;

const TILE: f32 = 256.0;

struct DabIn {
    @location(0) center: vec2f,
    @location(1) radii: vec2f,
    @location(2) axis: vec2f,
    // Hardness, or -1 for the tip image. Then flow and grain.
    @location(3) look: vec3f,
    // Where on the paper the tile begins, in pixels, and the size of the paper.
    @location(4) paper: vec3f,
    // -1 where the tip is mirrored.
    @location(5) flip: vec2f,
}

struct Shape {
    @builtin(position) pos: vec4f,
    // Position in the dab's own frame, in pixels.
    @location(0) local: vec2f,
    @location(1) @interpolate(flat) radii: vec2f,
    @location(2) @interpolate(flat) look: vec3f,
    @location(3) @interpolate(flat) paper: vec3f,
    @location(4) @interpolate(flat) flip: vec2f,
    // What to do besides stamping. Only for smearing.
    @location(5) @interpolate(flat) smear: vec4f,
    @location(6) @interpolate(flat) source: vec4f,
    @location(7) @interpolate(flat) bounds: vec4f,
}

fn place(i: u32, dab: DabIn) -> Shape {
    let corner = vec2f(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0;
    let local = corner * dab.radii * (1.0 + 0.5 / min(dab.radii.x, dab.radii.y));
    let p = dab.center + dab.axis * local.x + vec2f(-dab.axis.y, dab.axis.x) * local.y;
    let clip = vec4f(p.x / TILE * 2.0 - 1.0, 1.0 - p.y / TILE * 2.0, 0.0, 1.0);
    let none = vec4f(0.0);
    return Shape(clip, local, dab.radii, dab.look, dab.paper, dab.flip, none, none, none);
}

fn round_tip(s: Shape) -> f32 {
    let d = length(s.local / s.radii);
    // How quickly `d` grows here: along a flat tip more slowly than across it.
    let slope = max(
        length(s.local / (s.radii * s.radii)) / max(d, 1e-6),
        1.0 / max(s.radii.x, s.radii.y),
    );
    // Even the hardest edge is spread over one pixel.
    let half_pixel = 0.5 * slope;
    let inner = max(min(s.look.x, 1.0 - half_pixel), 0.0);
    return 1.0 - smoothstep(inner, 1.0 + half_pixel, d);
}

fn image_tip(s: Shape) -> f32 {
    let uv = s.local * s.flip / s.radii * 0.5 + 0.5;
    // Where a pixel of the tip is about as large as one of the canvas.
    let side = f32(textureDimensions(tip).x);
    let level = max(log2(side / (2.0 * sqrt(s.radii.x * s.radii.y))), 0.0);
    // Images that reach their border would otherwise end in a jagged edge.
    let edge = clamp(s.radii - abs(s.local) + 0.5, vec2f(0.0), vec2f(1.0));
    return textureSampleLevel(tip, clamped, uv, level).r * edge.x * edge.y;
}

// How much paint the dab leaves on a pixel of the tile.
fn coverage(s: Shape) -> f32 {
    var a = s.look.y;
    if s.look.x < 0.0 {
        a *= image_tip(s);
    } else {
        a *= round_tip(s);
    }
    let level = max(log2(f32(textureDimensions(paper).x) / s.paper.z), 0.0);
    let g = textureSampleLevel(paper, repeated, (s.pos.xy + s.paper.xy) / s.paper.z, level).r;
    return a * mix(1.0, g, s.look.z);
}

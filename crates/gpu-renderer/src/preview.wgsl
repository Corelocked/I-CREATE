// One tile of a layer, averaged into the pixels of a small picture. Neighbouring tiles share
// the pixels on their border, so each adds only its part.
@group(0) @binding(0) var tiles: texture_2d_array<f32>;
@group(0) @binding(1) var samp: sampler;

const TILE: f32 = 256.0;
// Enough to miss nothing on canvases with sides of 8192.
const MAX_STEPS: f32 = 16.0;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) origin: vec2f,
    @location(1) @interpolate(flat) size: vec2f,
    @location(2) @interpolate(flat) scale: vec2f,
    @location(3) @interpolate(flat) lod: f32,
    @location(4) @interpolate(flat) layer: u32,
}

@vertex
fn vs(
    @builtin(vertex_index) i: u32,
    @location(0) origin: vec2f,
    @location(1) size: vec2f,
    // Canvas pixels in one of the picture, and the size of the picture.
    @location(2) scale: vec2f,
    @location(3) picture: vec2f,
    @location(4) lod: f32,
    @location(5) layer: u32,
) -> VsOut {
    // All pixels that the tile touches.
    let first = floor(origin / scale);
    let end = ceil((origin + size) / scale);
    let corner = vec2f(f32(i & 1u), f32(i >> 1u));
    let p = mix(first, end, corner) / picture;
    let clip = vec4f(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    return VsOut(clip, origin, size, scale, lod, layer);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    let pixel = floor(in.pos.xy);
    let start = max(pixel * in.scale, in.origin) - in.origin;
    let end = min((pixel + 1.0) * in.scale, in.origin + in.size) - in.origin;
    let part = max(end - start, vec2f(0.0));
    let texel = exp2(in.lod);
    // Texels on the edge of the canvas may be half empty, so stop at the last whole one.
    let last = max(floor(in.size / texel) - 0.5, vec2f(0.5)) * texel;
    let steps = clamp(ceil(part / texel), vec2f(1.0), vec2f(MAX_STEPS));
    var sum = vec4f(0.0);
    for (var y = 0.5; y < steps.y; y += 1.0) {
        for (var x = 0.5; x < steps.x; x += 1.0) {
            let at = min(start + part * vec2f(x, y) / steps, last);
            sum += textureSampleLevel(tiles, samp, at / TILE, in.layer, in.lod);
        }
    }
    let share = part.x * part.y / (in.scale.x * in.scale.y);
    return sum / (steps.x * steps.y) * share;
}

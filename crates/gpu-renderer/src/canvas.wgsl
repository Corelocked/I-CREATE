struct View {
    // Canvas -> clip space, as the two rows of an affine matrix. The last number is something else.
    row_x: vec4f,
    row_y: vec4f,
    canvas_size: vec2f,
    zoom: f32,
    max_lod: f32,
    // Transparent if the background is hidden.
    paper: vec4f,
}

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var tiles: texture_2d_array<f32>;
@group(1) @binding(1) var samp: sampler;

const TILE: f32 = 256.0;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) canvas: vec2f,
    @location(1) local: vec2f,
    @location(2) @interpolate(flat) layer: u32,
}

@vertex
fn vs(
    @builtin(vertex_index) i: u32,
    @location(0) origin: vec2f,
    @location(1) size: vec2f,
    @location(2) layer: u32,
) -> VsOut {
    let corner = vec2f(f32(i & 1u), f32(i >> 1u));
    // Neighbouring tiles compute shared corners from identical inputs, so there are no cracks.
    let canvas = origin + corner * size;
    let p = vec3f(canvas, 1.0);
    let clip = vec4f(dot(view.row_x.xyz, p), dot(view.row_y.xyz, p), 0.0, 1.0);
    return VsOut(clip, canvas, corner * size, layer);
}

// Coverage of the canvas outline, faded over the last screen pixel so rotated edges are smooth.
fn edge(canvas: vec2f) -> f32 {
    let d = min(canvas, view.canvas_size - canvas);
    return clamp(min(d.x, d.y) * view.zoom, 0.0, 1.0);
}

@fragment
fn fs_paper(in: VsOut) -> @location(0) vec4f {
    // Hidden: the usual checkerboard, which keeps its size on screen.
    let cell = vec2u(in.pos.xy) / 10u;
    let grey = select(0.8, 0.95, (cell.x + cell.y) % 2u == 0u);
    let color = view.paper + vec4f(vec3f(grey), 1.0) * (1.0 - view.paper.a);
    return color * edge(in.canvas);
}

@fragment
fn fs_tile(in: VsOut) -> @location(0) vec4f {
    var texel = in.local;
    if (view.zoom > 1.0) {
        // Crisp pixels with a one-screen-pixel blend between them. A plain linear filter
        // would also show seams, because it cannot reach into the neighbouring tile.
        let boundary = floor(texel + 0.5);
        texel = boundary + clamp((texel - boundary) * view.zoom, vec2f(-0.5), vec2f(0.5));
    }
    let lod = clamp(-log2(view.zoom), 0.0, view.max_lod);
    return textureSampleLevel(tiles, samp, texel / TILE, in.layer, lod) * edge(in.canvas);
}

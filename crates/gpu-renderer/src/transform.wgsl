// Moves parts of a layer, and mirrors tiles.
struct Job {
    // Canvas -> pixels of the lifted picture, as the two rows of an affine matrix.
    row_x: vec4f,
    row_y: vec4f,
    // Of the tile, on the canvas.
    origin: vec2f,
    // Of the lifted picture, or of the canvas when mirroring.
    size: vec2f,
    // Samples along each side of a pixel, for shrinking.
    samples: u32,
    vertical: u32,
    // When mirroring: which column or row of tiles `first` is from.
    index: u32,
    // Which of the smaller versions of the lifted picture to use.
    lod: f32,
    // How far the picture goes on beyond its left, upper, right and lower edge, in its pixels.
    beyond: vec4f,
}

@group(0) @binding(0) var<uniform> job: Job;
@group(0) @binding(1) var lifted: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;
@group(1) @binding(0) var first: texture_2d<f32>;
@group(1) @binding(1) var second: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

// `second` is what is selected. A single pixel stands for the whole tile.
fn selected(p: vec2i) -> f32 {
    return textureLoad(second, min(p, vec2i(textureDimensions(second)) - 1), 0).r;
}

@fragment
fn fs_lift(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy) & vec2i(255);
    return textureLoad(first, p, 0) * selected(p);
}

fn picture(canvas: vec2f) -> vec4f {
    let v = vec3f(canvas, 1.0);
    let p = vec2f(dot(job.row_x.xyz, v), dot(job.row_y.xyz, v));
    let inside = min(p + job.beyond.xy, job.size + job.beyond.zw - p);
    let edge = clamp(inside + 0.5, vec2f(0.0), vec2f(1.0));
    // There, the outermost pixels are repeated.
    let first = select(p, max(p, vec2f(0.5)), job.beyond.xy > vec2f(0.0));
    let last = select(first, min(first, job.size - 0.5), job.beyond.zw > vec2f(0.0));
    let uv = last / vec2f(textureDimensions(lifted));
    return textureSampleLevel(lifted, samp, uv, job.lod) * edge.x * edge.y;
}

@fragment
fn fs_place(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    // Where a missing tile is a single empty pixel, reading beyond it gives nothing as well.
    let below = textureLoad(first, p, 0) * (1.0 - selected(p));
    var sum = vec4f(0.0);
    let n = max(job.samples, 1u);
    for (var y = 0u; y < n; y++) {
        for (var x = 0u; x < n; x++) {
            let part = (vec2f(f32(x), f32(y)) + 0.5) / f32(n);
            sum += picture(job.origin + floor(pos.xy) + part);
        }
    }
    let top = sum / f32(n * n);
    return top + below * (1.0 - top.a);
}

@fragment
fn fs_flip(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    var p = vec2i(job.origin) + vec2i(pos.xy);
    let last = vec2i(job.size) - 1;
    var along = 0;
    if (job.vertical != 0u) {
        p.y = last.y - p.y;
        along = p.y;
    } else {
        p.x = last.x - p.x;
        along = p.x;
    }
    if (along < 0) {
        return vec4f(0.0);
    }
    let local = p & vec2i(255);
    if (u32(along) / 256u == job.index) {
        return textureLoad(first, local, 0);
    }
    return textureLoad(second, local, 0);
}

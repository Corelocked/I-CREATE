// Scales layers, one direction after the other. Each source tile adds its share to the result,
// so any number of them can be part of a pixel, and there is no seam where they meet.
struct Job {
    // Of the first pixel of the target tile and of the source tile, in this direction.
    target_start: i32,
    source_start: i32,
    // Of the canvas before, in this direction.
    length: i32,
    // Which layer of `tiles` to read.
    index: i32,
    // Pixels of the old canvas for each one of the new.
    step: f32,
}

@group(0) @binding(0) var<uniform> job: Job;
@group(1) @binding(0) var tiles: texture_2d_array<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

// Catmull-Rom: sharp, and goes exactly through the pixels if nothing is scaled.
fn weight(distance: f32) -> f32 {
    let d = abs(distance);
    if d < 1.0 {
        return (1.5 * d - 2.5) * d * d + 1.0;
    }
    if d < 2.0 {
        return ((-0.5 * d + 2.5) * d - 4.0) * d + 2.0;
    }
    return 0.0;
}

// `across` is the pixel of the target tile in the direction that is scaled.
fn gather(across: i32, along: i32, vertical: bool) -> vec4f {
    let center = (f32(job.target_start + across) + 0.5) * job.step;
    // When shrinking, each pixel is made of all that it covers.
    let width = max(job.step, 1.0);
    let first = i32(floor(center - 2.0 * width));
    let last = i32(ceil(center + 2.0 * width));
    var sum = vec4f(0.0);
    var total = 0.0;
    for (var i = first; i <= last; i++) {
        let w = weight((f32(i) + 0.5 - center) / width);
        total += w;
        // The edge of the canvas goes on for ever.
        let p = clamp(i, 0, job.length - 1) - job.source_start;
        if w != 0.0 && p >= 0 && p < 256 {
            let at = select(vec2i(p, along), vec2i(along, p), vertical);
            sum += textureLoad(tiles, at, job.index, 0) * w;
        }
    }
    return sum / total;
}

@fragment
fn fs_across(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return gather(i32(pos.x), i32(pos.y), false);
}

@fragment
fn fs_down(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    return gather(i32(pos.y), i32(pos.x), true);
}

@fragment
fn fs_finish(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let sum = textureLoad(tiles, vec2i(pos.xy), 0, 0);
    let a = clamp(sum.a, 0.0, 1.0);
    return vec4f(clamp(sum.rgb, vec3f(0.0), vec3f(a)), a);
}

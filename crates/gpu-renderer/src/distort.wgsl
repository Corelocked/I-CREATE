// Draws a picture that is stretched over a mesh onto tiles.
struct Job {
    // Of the tile, on the canvas.
    origin: vec2f,
    // How many versions of the picture there are, each half as large as the one before.
    levels: f32,
    // The part of the picture that is used, in its pixels.
    low: vec2f,
    high: vec2f,
}

@group(0) @binding(0) var<uniform> job: Job;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

const TILE: f32 = 256.0;
// Along each side of a quarter of a pixel.
const MOST_SAMPLES: f32 = 8.0;

struct VsOut {
    @builtin(position) pos: vec4f,
    // In pixels of the picture.
    @location(0) at: vec2f,
}

@vertex
fn vs(@location(0) canvas: vec2f, @location(1) near: f32, @location(2) at: vec2f) -> VsOut {
    let p = (canvas - job.origin) / TILE * 2.0 - 1.0;
    // Dividing by how near it is makes everything in between look right as well.
    return VsOut(vec4f(p.x * near, -p.y * near, 0.0, near), at);
}

// Each pixel is drawn in quarters, for smooth edges.
@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    return look(in, false);
}

// How much is hidden, and that there is something at all. Outside of what is used, nothing is
// hidden.
@fragment
fn fs_mask(in: VsOut) -> @location(0) vec4f {
    return vec4f(1.0, 0.0, 0.0, look(in, true).a);
}

fn look(in: VsOut, ends: bool) -> vec4f {
    // Of the picture, along the sides of a quarter.
    let across = dpdx(in.at);
    let down = dpdy(in.at);
    // How much of the picture a whole pixel shows, the long way and the short way.
    let sides = 2.0 * vec2f(length(across), length(down));
    let most = max(max(sides.x, sides.y), 1e-6);
    let least = max(4.0 * abs(across.x * down.y - across.y * down.x) / most, 1e-6);
    let level = clamp(
        max(floor(log2(least)), ceil(log2(most / (2.0 * MOST_SAMPLES)))),
        0.0,
        job.levels - 1.0,
    );
    let wanted = ceil(sides / exp2(level) - 0.01);
    // Without shrinking, all quarters look at the middle of the pixel, which keeps it sharp.
    let single = wanted <= vec2f(1.0);
    let middle = 0.5 - vec2f(vec2u(in.pos.xy) & vec2u(1u));
    let n = clamp(ceil(wanted * 0.5), vec2f(1.0), vec2f(MOST_SAMPLES));
    let size = vec2f(textureDimensions(picture));
    var sum = vec4f(0.0);
    for (var y = 0.0; y < n.y; y += 1.0) {
        for (var x = 0.0; x < n.x; x += 1.0) {
            let part = select((vec2f(x, y) + 0.5) / n - 0.5, middle, single);
            let p = in.at + across * part.x + down * part.y;
            // Whatever is beside that part must not show.
            let inside = clamp(p, job.low + 0.5, job.high - 0.5);
            var edge = vec2f(1.0);
            if ends {
                edge = clamp(min(p - job.low, job.high - p) + 0.5, vec2f(0.0), vec2f(1.0));
            }
            sum += textureSampleLevel(picture, samp, inside / size, level) * edge.x * edge.y;
        }
    }
    return sum / (n.x * n.y);
}

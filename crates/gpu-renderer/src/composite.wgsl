// Applies a stroke's coverage to one tile.
struct Paint {
    color: vec3f,
    opacity: f32,
    erase: u32,
    lock_alpha: u32,
    // How opaque the paint itself is. Less than 1 only on masks.
    cover: f32,
}

struct Sheet {
    // Where on the paper the tile begins, in pixels.
    start: vec2f,
    scale: f32,
    strength: f32,
}

@group(0) @binding(0) var<uniform> paint: Paint;
@group(0) @binding(1) var base: texture_2d<f32>;
@group(0) @binding(2) var mask: texture_2d<f32>;
@group(0) @binding(3) var tail: texture_2d<f32>;
@group(0) @binding(4) var selection: texture_2d<f32>;
@group(0) @binding(5) var<uniform> sheet: Sheet;
@group(0) @binding(6) var paper: texture_2d<f32>;
@group(0) @binding(7) var repeated: sampler;

// How much of the paint the paper takes.
fn through_paper(pos: vec2f) -> f32 {
    if (sheet.strength <= 0.0) {
        return 1.0;
    }
    let level = max(log2(f32(textureDimensions(paper).x) / sheet.scale), 0.0);
    let uv = (pos + sheet.start) / sheet.scale;
    return mix(1.0, textureSampleLevel(paper, repeated, uv, level).r, sheet.strength);
}

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

// A single pixel stands for the whole tile.
fn stretched(t: texture_2d<f32>, p: vec2i) -> f32 {
    return textureLoad(t, min(p, vec2i(textureDimensions(t)) - 1), 0).r;
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    let below = textureLoad(base, p, 0);
    let m = stretched(mask, p);
    let coverage = m + textureLoad(tail, p, 0).r * (1.0 - m);
    let a = coverage * paint.opacity * stretched(selection, p) * through_paper(pos.xy);
    if (paint.lock_alpha != 0u) {
        // Recolour what is there. That leaves nothing for an eraser to do.
        let color = select(vec4f(paint.color, 1.0) * below.a, below, paint.erase != 0u);
        return mix(below, color, a);
    }
    if (paint.erase != 0u) {
        return below * (1.0 - a);
    }
    return vec4f(paint.color, 1.0) * paint.cover * a + below * (1.0 - a);
}

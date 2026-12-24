// Applies a stroke's coverage to one tile.
struct Paint {
    color: vec3f,
    opacity: f32,
    erase: u32,
    lock_alpha: u32,
}

@group(0) @binding(0) var<uniform> paint: Paint;
@group(0) @binding(1) var base: texture_2d<f32>;
@group(0) @binding(2) var mask: texture_2d<f32>;
@group(0) @binding(3) var tail: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return vec4f(uv * 2.0 - 1.0, 0.0, 1.0);
}

@fragment
fn fs(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = vec2i(pos.xy);
    let below = textureLoad(base, p, 0);
    let m = textureLoad(mask, p, 0).r;
    let a = (m + textureLoad(tail, p, 0).r * (1.0 - m)) * paint.opacity;
    if (paint.lock_alpha != 0u) {
        // Recolour what is there. That leaves nothing for an eraser to do.
        let color = select(vec4f(paint.color, 1.0) * below.a, below, paint.erase != 0u);
        return mix(below, color, a);
    }
    if (paint.erase != 0u) {
        return below * (1.0 - a);
    }
    return vec4f(paint.color, 1.0) * a + below * (1.0 - a);
}

// Puts moved paint on a tile, as far as that is selected. Follows `warp_common.wgsl`.

@group(0) @binding(0) var moved: texture_2d<f32>;
@group(0) @binding(1) var original: texture_2d<f32>;
@group(0) @binding(2) var selection: texture_2d<f32>;

// a: whether the shape of the paint stays as it is.
@vertex
fn vs(@builtin(vertex_index) i: u32, @location(0) a: vec4f, @location(1) b: vec4f) -> Item {
    return everything(i, a, b);
}

@fragment
fn fs(in: Item) -> @location(0) vec4f {
    let p = vec2i(in.pos.xy);
    let old = textureLoad(original, p, 0);
    let selected = textureLoad(selection, min(p, vec2i(textureDimensions(selection)) - 1), 0).r;
    let mixed = mix(old, textureLoad(moved, p, 0), selected);
    if in.a.x == 0.0 {
        return mixed;
    }
    if mixed.a <= 0.0 {
        return old;
    }
    return vec4f(min(mixed.rgb / mixed.a, vec3f(1.0)) * old.a, old.a);
}

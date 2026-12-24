// One dab changes the map. Follows `warp_common.wgsl`.

@group(0) @binding(0) var<uniform> info: Common;
// The map around the dab as it was before.
@group(0) @binding(1) var before: texture_2d<f32>;

// a: middle and radius in pixels, and how much to do.
// b: how far to push in pixels, and what to do instead.
@vertex
fn vs(@builtin(vertex_index) i: u32, @location(0) a: vec4f, @location(1) b: vec4f) -> Item {
    let at = (a.xy + (corner(i) * 2.0 - 1.0) * (a.z + info.cell)) / info.cell;
    let ndc = at / vec2f(textureDimensions(before)) * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0);
    return Item(vec4f(ndc, 0.0, 1.0), a, b);
}

@fragment
fn fs(in: Item) -> @location(0) vec4f {
    let old = textureLoad(before, vec2i(in.pos.xy), 0).rg;
    let at = in.pos.xy * info.cell;
    let from_middle = at - in.a.xy;
    let inside = 1.0 - dot(from_middle, from_middle) / (in.a.z * in.a.z);
    if inside <= 0.0 {
        return vec4f(old, 0.0, 0.0);
    }
    let amount = inside * inside * in.a.w;
    var step = vec2f(0.0);
    switch u32(in.b.z) {
        case 0u: {
            step = -in.b.xy * amount;
        }
        case 1u: {
            let c = cos(amount);
            let s = sin(amount);
            let back = vec2f(c * from_middle.x + s * from_middle.y, c * from_middle.y - s * from_middle.x);
            step = back - from_middle;
        }
        case 2u: {
            step = from_middle * (exp(-amount) - 1.0);
        }
        default: {
            let less = old * exp(-amount);
            // It has to end somewhere.
            return vec4f(select(less, vec2f(0.0), dot(less, less) < 0.01), 0.0, 0.0);
        }
    }
    return vec4f(step + look_up(before, at + step, info.cell), 0.0, 0.0);
}

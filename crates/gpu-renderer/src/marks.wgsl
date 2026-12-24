// Lines on top of the canvas, whose width does not depend on the zoom.
struct View {
    // The last number of each row is the size of the viewport.
    row_x: vec4f,
    row_y: vec4f,
}

@group(0) @binding(0) var<uniform> view: View;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) color: vec4f,
    @location(1) @interpolate(flat) dashed: u32,
}

fn to_screen(p: vec2f) -> vec2f {
    let v = vec3f(p, 1.0);
    return vec2f(dot(view.row_x.xyz, v), dot(view.row_y.xyz, v)) * size() * 0.5;
}

fn size() -> vec2f {
    return vec2f(view.row_x.w, view.row_y.w);
}

@vertex
fn vs(
    @builtin(vertex_index) i: u32,
    @location(0) from_to: vec4f,
    @location(1) color: vec4f,
    @location(2) width: f32,
    @location(3) dashed: u32,
) -> VsOut {
    let a = to_screen(from_to.xy);
    let b = to_screen(from_to.zw);
    let way = b - a;
    let along = select(way / max(length(way), 1e-6), vec2f(1.0, 0.0), length(way) < 1e-3);
    let across = vec2f(-along.y, along.x);
    let end = select(a - along * width * 0.5, b + along * width * 0.5, (i & 1u) == 1u);
    let side = f32(i >> 1u) - 0.5;
    let p = end + across * side * width;
    return VsOut(vec4f(p / size() * 2.0, 0.0, 1.0), color, dashed);
}

@fragment
fn fs(in: VsOut) -> @location(0) vec4f {
    if (in.dashed != 0u) {
        // Can be seen on any colour.
        let stripe = u32((in.pos.x + in.pos.y) / 6.0) % 2u;
        return vec4f(vec3f(f32(stripe)), 1.0);
    }
    return vec4f(in.color.rgb, 1.0) * in.color.a;
}

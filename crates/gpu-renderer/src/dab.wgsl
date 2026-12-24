// Stamps dabs into a stroke tile's coverage mask. Follows `tip.wgsl`.
@vertex
fn vs(@builtin(vertex_index) i: u32, dab: DabIn) -> Shape {
    return place(i, dab);
}

@fragment
fn fs(in: Shape) -> @location(0) vec4f {
    return vec4f(coverage(in));
}

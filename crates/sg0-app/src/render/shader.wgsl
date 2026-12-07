// Textured quads, one instance each, drawn as a 4-vertex triangle strip.
// Positions are in design pixels (origin top left), mapped to the letterboxed viewport.

override design_width: f32;
override design_height: f32;

struct Varyings {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
}

@vertex
fn vs_main(
    @builtin(vertex_index) corner: u32,
    @location(0) dst: vec4f,
    @location(1) uv: vec4f,
    @location(2) color: vec4f,
) -> Varyings {
    // Corners 0..3: (0, 0), (1, 0), (0, 1), (1, 1).
    let c = vec2f(f32(corner & 1u), f32(corner >> 1u));
    let p = dst.xy + c * dst.zw;
    var out: Varyings;
    out.position = vec4f(
        p.x * (2.0 / design_width) - 1.0,
        1.0 - p.y * (2.0 / design_height),
        0.0,
        1.0,
    );
    out.uv = uv.xy + c * uv.zw;
    // Quad colours are straight alpha, textures premultiplied: premultiply the tint too.
    out.color = vec4f(color.rgb * color.a, color.a);
    return out;
}

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var tex_sampler: sampler;

@fragment
fn fs_main(in: Varyings) -> @location(0) vec4f {
    return textureSample(tex, tex_sampler, in.uv) * in.color;
}

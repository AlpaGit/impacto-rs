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

// Text from a coverage texture (one channel): the fill colour where the glyph covers, a black
// outline where it covers within `outline` texels, found by sampling around.
// Deviation from impacto, which draws the glyphs again, shifted, in the outline colour: one
// quad per glyph instead of two or three, and an outline all around.
override outline: f32;

@fragment
fn fs_text(in: Varyings) -> @location(0) vec4f {
    let texel = outline / vec2f(textureDimensions(tex));
    let fill = textureSample(tex, tex_sampler, in.uv).r;
    var near = fill;
    // Eight directions on the circle of radius `outline`.
    let d = texel * 0.7071;
    near = max(near, textureSample(tex, tex_sampler, in.uv + vec2f(texel.x, 0.0)).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv - vec2f(texel.x, 0.0)).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv + vec2f(0.0, texel.y)).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv - vec2f(0.0, texel.y)).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv + d).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv - d).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv + vec2f(d.x, -d.y)).r);
    near = max(near, textureSample(tex, tex_sampler, in.uv + vec2f(-d.x, d.y)).r);
    // Fill over black outline, premultiplied (the tint already is).
    let alpha = fill + near * (1.0 - fill);
    return vec4f(in.color.rgb * fill, alpha * in.color.a);
}

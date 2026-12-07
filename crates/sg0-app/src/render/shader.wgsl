// Textured quads, one instance each, drawn as a 4-vertex triangle strip.
// Positions are in design pixels (origin top left), mapped to the letterboxed viewport.
// Textures and outputs are premultiplied; the effects of Game.exe's shaders (shader.mpk), written
// for straight alpha, are applied to the straight colour.

override design_width: f32;
override design_height: f32;

struct Varyings {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    // Straight alpha: the effects need the tint as the game gives it.
    @location(1) color: vec4f,
}

// Corners 0..3: (0, 0), (1, 0), (0, 1), (1, 1).
fn corner_of(index: u32) -> vec2f {
    return vec2f(f32(index & 1u), f32(index >> 1u));
}

fn clip(p: vec2f) -> vec4f {
    return vec4f(p.x * (2.0 / design_width) - 1.0, 1.0 - p.y * (2.0 / design_height), 0.0, 1.0);
}

@vertex
fn vs_main(
    @builtin(vertex_index) index: u32,
    @location(0) origin: vec2f,
    @location(1) x_axis: vec2f,
    @location(2) y_axis: vec2f,
    @location(3) uv: vec4f,
    @location(4) color: vec4f,
) -> Varyings {
    let c = corner_of(index);
    var out: Varyings;
    out.position = clip(origin + c.x * x_axis + c.y * y_axis);
    out.uv = uv.xy + c * uv.zw;
    out.color = color;
    return out;
}

@group(0) @binding(0) var tex: texture_2d<f32>;
@group(0) @binding(1) var tex_sampler: sampler;

fn premultiplied(color: vec4f) -> vec4f {
    return vec4f(color.rgb * color.a, color.a);
}

// The texel in straight alpha (0 where fully transparent).
fn straight(texel: vec4f) -> vec4f {
    return vec4f(select(vec3f(0.0), texel.rgb / texel.a, texel.a > 0.0), texel.a);
}

// sh001tlv: texel times tint.
@fragment
fn fs_main(in: Varyings) -> @location(0) vec4f {
    return textureSample(tex, tex_sampler, in.uv) * premultiplied(in.color);
}

fn luma(c: vec3f) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

// sh030tlv: grey by luma, then tinted.
@fragment
fn fs_mono(in: Varyings) -> @location(0) vec4f {
    let t = straight(textureSample(tex, tex_sampler, in.uv));
    return premultiplied(vec4f(vec3f(luma(t.rgb)), t.a) * in.color);
}

// sh031tlv: grey by luma, the tint laid over it in overlay mode.
@fragment
fn fs_mono_overlay(in: Varyings) -> @location(0) vec4f {
    let t = straight(textureSample(tex, tex_sampler, in.uv));
    let y = vec3f(luma(t.rgb));
    let low = 2.0 * y * in.color.rgb;
    let high = 1.0 - 2.0 * (1.0 - y) * (1.0 - in.color.rgb);
    return premultiplied(vec4f(select(high, low, y < vec3f(0.5)), t.a * in.color.a));
}

// sh032tlv: tinted, then colours inverted.
@fragment
fn fs_invert(in: Varyings) -> @location(0) vec4f {
    let t = straight(textureSample(tex, tex_sampler, in.uv)) * in.color;
    return premultiplied(vec4f(1.0 - t.rgb, t.a));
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
    // Fill over black outline, premultiplied.
    let alpha = fill + near * (1.0 - fill);
    return vec4f(in.color.rgb * in.color.a * fill, alpha * in.color.a);
}

// Fades through a mask (sh002ttlv, and sh003ttlv with the fade's scale negated):
// alpha *= saturate(mask.a * fade.x + fade.y).
struct MaskedVaryings {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) color: vec4f,
    @location(2) mask_uv: vec2f,
    @location(3) fade: vec2f,
}

@vertex
fn vs_masked(
    @builtin(vertex_index) index: u32,
    @location(0) origin: vec2f,
    @location(1) x_axis: vec2f,
    @location(2) y_axis: vec2f,
    @location(3) uv: vec4f,
    @location(4) color: vec4f,
    @location(5) mask_uv: vec4f,
    @location(6) fade: vec2f,
) -> MaskedVaryings {
    let c = corner_of(index);
    var out: MaskedVaryings;
    out.position = clip(origin + c.x * x_axis + c.y * y_axis);
    out.uv = uv.xy + c * uv.zw;
    out.color = premultiplied(color);
    out.mask_uv = mask_uv.xy + c * mask_uv.zw;
    out.fade = fade;
    return out;
}

@group(1) @binding(0) var mask: texture_2d<f32>;
@group(1) @binding(1) var mask_sampler: sampler;

@fragment
fn fs_masked(in: MaskedVaryings) -> @location(0) vec4f {
    let m = textureSample(mask, mask_sampler, in.mask_uv).a;
    let alpha = saturate(m * in.fade.x + in.fade.y);
    // Premultiplied: scaling alpha scales the whole colour.
    return textureSample(tex, tex_sampler, in.uv) * in.color * alpha;
}

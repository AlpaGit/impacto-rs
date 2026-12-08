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

// 1 when the texture holds straight alpha (BC blocks as the game has them), 0 when its colours
// are premultiplied.
struct TexInfo {
    straight: u32,
}
@group(0) @binding(2) var<uniform> info: TexInfo;

// The texel, premultiplied whatever the texture holds.
fn texel(uv: vec2f) -> vec4f {
    let t = textureSample(tex, tex_sampler, uv);
    return select(t, vec4f(t.rgb * t.a, t.a), info.straight != 0u);
}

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
    return texel(in.uv) * premultiplied(in.color);
}

fn luma(c: vec3f) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

// sh030tlv: grey by luma, then tinted.
@fragment
fn fs_mono(in: Varyings) -> @location(0) vec4f {
    let t = straight(texel(in.uv));
    return premultiplied(vec4f(vec3f(luma(t.rgb)), t.a) * in.color);
}

// sh031tlv: grey by luma, the tint laid over it in overlay mode.
@fragment
fn fs_mono_overlay(in: Varyings) -> @location(0) vec4f {
    let t = straight(texel(in.uv));
    let y = vec3f(luma(t.rgb));
    let low = 2.0 * y * in.color.rgb;
    let high = 1.0 - 2.0 * (1.0 - y) * (1.0 - in.color.rgb);
    return premultiplied(vec4f(select(high, low, y < vec3f(0.5)), t.a * in.color.a));
}

// sh032tlv: tinted, then colours inverted.
@fragment
fn fs_invert(in: Varyings) -> @location(0) vec4f {
    let t = straight(texel(in.uv)) * in.color;
    return premultiplied(vec4f(1.0 - t.rgb, t.a));
}

// sh004tlv: text from a coverage texture (one channel), in the quad's colour. The outline is
// the glyph drawn again, shifted, in the outline colour (see font.rs), as Game.exe does.
@fragment
fn fs_text(in: Varyings) -> @location(0) vec4f {
    let alpha = textureSample(tex, tex_sampler, in.uv).r * in.color.a;
    return vec4f(in.color.rgb * alpha, alpha);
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
    return texel(in.uv) * in.color * alpha;
}

// As fs_masked, the mask's alpha read from its red channel (grey).
@fragment
fn fs_masked_luma(in: MaskedVaryings) -> @location(0) vec4f {
    let m = textureSample(mask, mask_sampler, in.mask_uv).r;
    let alpha = saturate(m * in.fade.x + in.fade.y);
    return texel(in.uv) * in.color * alpha;
}

// BT.709 limited-range NV12 video (group 0 = Y plane R8Unorm, group 1 = UV plane Rg8Unorm).
fn nv12_bt709_limited(uv: vec2f) -> vec3f {
    let y = (textureSample(tex, tex_sampler, uv).r - 16.0 / 255.0) * (255.0 / 219.0);
    let cbcr = (textureSample(mask, mask_sampler, uv).rg - vec2f(128.0 / 255.0)) * (255.0 / 224.0);
    let r = y + 1.5748 * cbcr.y;
    let g = y - 0.187324 * cbcr.x - 0.468124 * cbcr.y;
    let b = y + 1.8556 * cbcr.x;
    return saturate(vec3f(r, g, b));
}

@fragment
fn fs_movie_nv12(in: Varyings) -> @location(0) vec4f {
    let rgb = nv12_bt709_limited(in.uv);
    return vec4f(rgb * in.color.rgb * in.color.a, in.color.a);
}

// Alpha-stacked NV12 (imv005..imv007): top half (0..0.5) is straight RGB, bottom half
// (0.5..1.0) is TV limited-range luma alpha (Y=16 -> 0.0, Y=235 -> 1.0). Clamp each half
// half a texel inside the 0.5 seam so bilinear filtering never bleeds between RGB and alpha.
@fragment
fn fs_movie_nv12_alpha(in: Varyings) -> @location(0) vec4f {
    let half_y_texel = 0.5 / f32(textureDimensions(tex).y);
    let half_uv_texel = 0.5 / f32(textureDimensions(mask).y);
    let rgb_y = clamp(in.uv.y * 0.5, 0.0, 0.5 - half_uv_texel);
    let alpha_y = clamp(0.5 + in.uv.y * 0.5, 0.5 + half_y_texel, 1.0);
    let rgb = nv12_bt709_limited(vec2f(in.uv.x, rgb_y));
    let a_y = textureSample(tex, tex_sampler, vec2f(in.uv.x, alpha_y)).r;
    let mask_a = saturate((a_y - 16.0 / 255.0) * (255.0 / 219.0));
    let a = mask_a * in.color.a;
    return vec4f(rgb * in.color.rgb * a, a);
}

// Bilinearly warped quad (Game.exe 0x46F630): a 9 x 16 grid of cells (2 triangles each,
// 864 vertices total) interpolated between tl, bl, tr, br.
@vertex
fn vs_warped(
    @builtin(vertex_index) index: u32,
    @location(0) tl_bl: vec4f,
    @location(1) tr_br: vec4f,
    @location(2) uv: vec4f,
    @location(3) color: vec4f,
) -> Varyings {
    let cell = index / 6u;
    let tri_v = index % 6u;
    let cx = cell % 9u;
    let cy = cell / 9u;
    let dx = select(0u, 1u, tri_v == 1u || tri_v == 3u || tri_v == 4u);
    let dy = select(0u, 1u, tri_v == 2u || tri_v == 4u || tri_v == 5u);
    let u = f32(cx + dx) / 9.0;
    let v = f32(cy + dy) / 16.0;
    let top = mix(tl_bl.xy, tr_br.xy, u);
    let bot = mix(tl_bl.zw, tr_br.zw, u);
    var out: Varyings;
    out.position = clip(mix(top, bot, v));
    out.uv = uv.xy + vec2f(u, v) * uv.zw;
    out.color = color;
    return out;
}

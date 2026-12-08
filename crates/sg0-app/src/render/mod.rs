//! 2D rendering with wgpu: textured quads in design coordinates, letterboxed to the target.

mod batch;

use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use anyhow::{Context, Result};
pub use batch::{Blend, Fade, MaskedQuad, Quad, QuadBatch, TextureId, WarpedQuad};
use wgpu::util::DeviceExt;

use crate::layout::{self, DESIGN_HEIGHT, DESIGN_WIDTH};

/// Quads the instance buffer holds before it has to grow: a busy visual novel frame
/// (background, characters, a screen of text) stays well below.
const INITIAL_QUADS: usize = 4096;
/// Masked quads the second instance buffer holds before it grows: a fade draws a few.
const INITIAL_MASKED: usize = 16;
/// Warped quads (turning red phone screen): at most one per frame.
const INITIAL_WARPED: usize = 4;
/// Vertices of one warped quad: 9 x 16 cells, 2 triangles (6 vertices) per cell (`Game.exe` 0x46F630).
const WARPED_VERTICES: u32 = 9 * 16 * 6;

/// How a texture is sampled when scaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Filter {
    /// Photos and painted art.
    Linear,
    /// Pixel art such as the bitmap font.
    Nearest,
}

/// Asks for an adapter and a device that can draw to `surface` (required on WebGL).
///
/// # Errors
/// No suitable GPU, or the device request is refused.
pub async fn request_device(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> {
    let adapter = instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: surface,
            ..Default::default()
        })
        .await
        .context("no GPU adapter")?;
    let info = adapter.get_info();
    tracing::info!(name = %info.name, backend = ?info.backend, "GPU adapter");
    // BC textures go to the GPU as they are where it samples them (PC, most browsers);
    // elsewhere (Mali) they are decoded at load.
    let features = adapter.features() & wgpu::Features::TEXTURE_COMPRESSION_BC;
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("sg0"),
            required_features: features,
            // WebGL 2 limits are the lowest common ground; only the texture size follows the
            // adapter, since some backgrounds are wider than 2048 pixels.
            required_limits: wgpu::Limits::downlevel_webgl2_defaults()
                .using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        })
        .await
        .context("GPU device request refused")?;
    Ok((adapter, device, queue))
}

/// The surface format to render to. Prefers a non-sRGB one: MAGES blends in gamma space, as
/// Direct3D 9 did, and an sRGB target would blend in linear space and look different.
pub fn pick_surface_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    formats
        .iter()
        .copied()
        .find(|f| !f.has_srgb_suffix())
        .or_else(|| formats.first().copied())
}

struct Texture {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    filter: Filter,
    /// A render target's view, for drawing into it.
    target: Option<wgpu::TextureView>,
}

/// What the shaders need to know of a texture (`TexInfo` in `shader.wgsl`).
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct TexInfo {
    /// 1 when the texels are straight alpha (BC blocks, as the game has them), 0 when
    /// premultiplied.
    straight: u32,
    _pad: [u32; 3],
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// One pipeline per [`Blend`] mode, in [`Self::pipeline`]'s order.
    pipelines: [wgpu::RenderPipeline; 13],
    bind_layout: wgpu::BindGroupLayout,
    /// [`TexInfo`] for premultiplied textures, then for straight ones; shared by every bind
    /// group.
    infos: [wgpu::Buffer; 2],
    /// Format of the screen, which render targets share so that one pipeline draws both.
    target_format: wgpu::TextureFormat,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    /// Format of the textures: sRGB when the target is, so that sampling and writing cancel
    /// out and pixels reach the screen unchanged.
    texture_format: wgpu::TextureFormat,
    /// Slots indexed by [`TextureId`]; a freed slot is reused by the next texture.
    textures: Vec<Option<Texture>>,
    instances: Instances,
    masked: Instances,
    warped: Instances,
}

/// A vertex buffer of quad instances that grows when a frame needs more.
struct Instances {
    buffer: wgpu::Buffer,
    /// In instances.
    capacity: usize,
    stride: usize,
}

impl Instances {
    fn new(device: &wgpu::Device, capacity: usize, stride: usize) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("quads"),
            size: (capacity * stride) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity,
            stride,
        }
    }

    /// Uploads `data`, `count` instances, growing the buffer first if needed.
    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, count: usize, data: &[u8]) {
        if count > self.capacity {
            // Rare: only when a scene has more quads than any before it.
            *self = Self::new(device, count.next_power_of_two(), self.stride);
        }
        if !data.is_empty() {
            queue.write_buffer(&self.buffer, 0, data);
        }
    }

    /// Instances `first..first + count`. An offset into the buffer rather than a first
    /// instance: WebGL 2 has no base instance.
    fn slice(&self, first: u32, count: u32) -> wgpu::BufferSlice<'_> {
        let stride = self.stride as u64;
        let start = u64::from(first) * stride;
        self.buffer.slice(start..start + u64::from(count) * stride)
    }
}

impl Renderer {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue, target: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let bind_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("texture"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
            ],
        });
        let infos = [0, 1].map(|straight| {
            device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("texture info"),
                contents: bytemuck::bytes_of(&TexInfo {
                    straight,
                    _pad: [0; 3],
                }),
                usage: wgpu::BufferUsages::UNIFORM,
            })
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("quads"),
            bind_group_layouts: &[Some(&bind_layout)],
            immediate_size: 0,
        });
        // The mask is a texture like any other: its own bind group, as group 1.
        let masked_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("masked quads"),
            bind_group_layouts: &[Some(&bind_layout), Some(&bind_layout)],
            immediate_size: 0,
        });
        let quad_attributes = wgpu::vertex_attr_array![
            0 => Float32x2,
            1 => Float32x2,
            2 => Float32x2,
            3 => Float32x4,
            4 => Unorm8x4,
        ];
        let masked_attributes = wgpu::vertex_attr_array![
            0 => Float32x2,
            1 => Float32x2,
            2 => Float32x2,
            3 => Float32x4,
            4 => Unorm8x4,
            5 => Float32x4,
            6 => Float32x2,
        ];
        let warped_attributes = wgpu::vertex_attr_array![
            0 => Float32x4,
            1 => Float32x4,
            2 => Float32x4,
            3 => Unorm8x4,
        ];
        let constants = [
            ("design_width", f64::from(DESIGN_WIDTH)),
            ("design_height", f64::from(DESIGN_HEIGHT)),
        ];
        let compilation_options = wgpu::PipelineCompilationOptions {
            constants: &constants,
            ..Default::default()
        };
        let pipeline = |blend, fragment, masked: bool| {
            let (layout, vertex, stride, attributes): (_, _, usize, &[_]) = if masked {
                (
                    &masked_layout,
                    "vs_masked",
                    size_of::<MaskedQuad>(),
                    &masked_attributes,
                )
            } else {
                (&layout, "vs_main", size_of::<Quad>(), &quad_attributes)
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(vertex),
                    compilation_options: compilation_options.clone(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: stride as wgpu::BufferAddress,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: compilation_options.clone(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // Deviation from impacto and Game.exe, which blend straight alpha: textures are
        // premultiplied at load, so bilinear filtering never bleeds the colour of
        // transparent pixels into edges.
        let premultiplied = Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING);
        // `Game.exe`'s mode 2, SRC_ALPHA + ONE, on premultiplied colours.
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        let additive = Some(wgpu::BlendState {
            color: add,
            alpha: add,
        });
        let warped_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("vs_warped"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_warped"),
                compilation_options: compilation_options.clone(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<WarpedQuad>() as wgpu::BufferAddress,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &warped_attributes,
                })],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                compilation_options: compilation_options.clone(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target,
                    blend: premultiplied,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let nv12_pipeline = |fragment| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(fragment),
                layout: Some(&masked_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some("vs_main"),
                    compilation_options: compilation_options.clone(),
                    buffers: &[Some(wgpu::VertexBufferLayout {
                        array_stride: size_of::<Quad>() as wgpu::BufferAddress,
                        step_mode: wgpu::VertexStepMode::Instance,
                        attributes: &quad_attributes,
                    })],
                },
                primitive: wgpu::PrimitiveState {
                    topology: wgpu::PrimitiveTopology::TriangleStrip,
                    ..Default::default()
                },
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(fragment),
                    compilation_options: compilation_options.clone(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend: premultiplied,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let pipelines = [
            pipeline(None, "fs_main", false),
            pipeline(premultiplied, "fs_main", false),
            pipeline(premultiplied, "fs_text", false),
            pipeline(premultiplied, "fs_mono", false),
            pipeline(premultiplied, "fs_mono_overlay", false),
            pipeline(premultiplied, "fs_invert", false),
            pipeline(premultiplied, "fs_masked", true),
            pipeline(additive, "fs_main", false),
            pipeline(additive, "fs_masked", true),
            pipeline(premultiplied, "fs_masked_luma", true),
            warped_pipeline,
            nv12_pipeline("fs_movie_nv12"),
            nv12_pipeline("fs_movie_nv12_alpha"),
        ];
        let sampler = |filter| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                mag_filter: filter,
                min_filter: filter,
                ..Default::default()
            })
        };
        let linear = sampler(wgpu::FilterMode::Linear);
        let nearest = sampler(wgpu::FilterMode::Nearest);
        let instances = Instances::new(&device, INITIAL_QUADS, size_of::<Quad>());
        let masked = Instances::new(&device, INITIAL_MASKED, size_of::<MaskedQuad>());
        let warped = Instances::new(&device, INITIAL_WARPED, size_of::<WarpedQuad>());
        let texture_format = if target.has_srgb_suffix() {
            wgpu::TextureFormat::Rgba8UnormSrgb
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        Self {
            device,
            queue,
            pipelines,
            bind_layout,
            infos,
            target_format: target,
            linear,
            nearest,
            texture_format,
            textures: Vec::new(),
            instances,
            masked,
            warped,
        }
    }

    /// Index in [`Self::pipelines`].
    fn pipeline(blend: Blend) -> usize {
        match blend {
            Blend::Opaque => 0,
            Blend::Alpha => 1,
            Blend::Text => 2,
            Blend::Mono => 3,
            Blend::MonoOverlay => 4,
            Blend::Invert => 5,
            Blend::Masked(_) => 6,
            Blend::Add => 7,
            Blend::MaskedAdd(_) => 8,
            Blend::MaskedLuma(_) => 9,
            Blend::Warped => 10,
            Blend::MovieNv12(_) => 11,
            Blend::MovieNv12Alpha(_) => 12,
        }
    }

    fn bind_group(&self, id: TextureId) -> &wgpu::BindGroup {
        match &self.textures[id.0 as usize] {
            Some(texture) => &texture.bind_group,
            None => panic!("quad drawn with removed texture {id:?}"),
        }
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Uploads an RGBA8 image (`width * height * 4` bytes, premultiplied alpha). With `reuse`, the
    /// texture is rewritten in place when it has the same size and filter, which spares a GPU
    /// allocation when the picture changes; otherwise `reuse` is freed.
    pub fn upload(
        &mut self,
        reuse: Option<TextureId>,
        width: u32,
        height: u32,
        rgba: &[u8],
        filter: Filter,
    ) -> TextureId {
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        if let Some(id) = reuse {
            match &self.textures[id.0 as usize] {
                Some(t)
                    if t.texture.size() == size
                        && t.filter == filter
                        && t.texture.format() == self.texture_format =>
                {
                    self.queue.write_texture(
                        t.texture.as_image_copy(),
                        rgba,
                        wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(width * 4),
                            rows_per_image: None,
                        },
                        size,
                    );
                    return id;
                }
                _ => self.remove(id),
            }
        }
        let texture = self.device.create_texture_with_data(
            &self.queue,
            &wgpu::TextureDescriptor {
                label: None,
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.texture_format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
                texture_binding_view_dimension: None,
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            rgba,
        );
        self.insert(texture, filter, false)
    }

    /// Copies a frame the page decoded (a movie's) into a texture, `reuse` when it has the
    /// frame's size. The GPU copies it; nothing goes through memory.
    #[cfg(target_arch = "wasm32")]
    pub fn external_frame(
        &mut self,
        reuse: Option<TextureId>,
        source: wgpu::ExternalImageSource,
    ) -> (TextureId, u32, u32) {
        let (width, height) = (source.width(), source.height());
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let id = match reuse {
            Some(id)
                if self.textures[id.0 as usize]
                    .as_ref()
                    .is_some_and(|t| t.texture.size() == size) =>
            {
                id
            }
            _ => {
                if let Some(id) = reuse {
                    self.remove(id);
                }
                let texture = self.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some("movie"),
                    size,
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: self.texture_format,
                    // The copy writes it as a render target would.
                    usage: wgpu::TextureUsages::TEXTURE_BINDING
                        | wgpu::TextureUsages::COPY_DST
                        | wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                    texture_binding_view_dimension: None,
                });
                self.insert(texture, Filter::Linear, false)
            }
        };
        if let Some(t) = &self.textures[id.0 as usize] {
            self.queue.copy_external_image_to_texture(
                &wgpu::CopyExternalImageSourceInfo {
                    source,
                    origin: wgpu::Origin2d::ZERO,
                    flip_y: false,
                },
                wgpu::CopyExternalImageDestInfo {
                    texture: &t.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                    color_space: wgpu::PredefinedColorSpace::Srgb,
                    premultiplied_alpha: true,
                },
                size,
            );
        }
        (id, width, height)
    }

    /// Uploads a tightly packed NV12 video frame (`y`: `width * height` bytes in `R8Unorm`,
    /// `uv`: `width * (height / 2)` bytes of interleaved `[U, V]` in `Rg8Unorm`). Reuses the
    /// GPU textures in `reuse` when their dimensions match, avoiding per-frame allocations.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn upload_nv12(
        &mut self,
        reuse: Option<(TextureId, TextureId)>,
        width: u32,
        height: u32,
        y: &[u8],
        uv: &[u8],
    ) -> (TextureId, TextureId) {
        let y_size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let uv_size = wgpu::Extent3d {
            width: width / 2,
            height: height / 2,
            depth_or_array_layers: 1,
        };
        let (y_id, uv_id) = match reuse {
            Some((y_id, uv_id))
                if self.textures[y_id.0 as usize].as_ref().is_some_and(|t| {
                    t.texture.size() == y_size && t.texture.format() == wgpu::TextureFormat::R8Unorm
                }) && self.textures[uv_id.0 as usize].as_ref().is_some_and(|t| {
                    t.texture.size() == uv_size
                        && t.texture.format() == wgpu::TextureFormat::Rg8Unorm
                }) =>
            {
                (y_id, uv_id)
            }
            _ => {
                if let Some((y_id, uv_id)) = reuse {
                    self.remove(y_id);
                    self.remove(uv_id);
                }
                let make = |label, size, format| {
                    self.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size,
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                        texture_binding_view_dimension: None,
                    })
                };
                let y_tex = make("movie-y", y_size, wgpu::TextureFormat::R8Unorm);
                let uv_tex = make("movie-uv", uv_size, wgpu::TextureFormat::Rg8Unorm);
                (
                    self.insert(y_tex, Filter::Linear, false),
                    self.insert(uv_tex, Filter::Linear, false),
                )
            }
        };
        if let Some(t) = &self.textures[y_id.0 as usize] {
            self.queue.write_texture(
                t.texture.as_image_copy(),
                y,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width),
                    rows_per_image: None,
                },
                y_size,
            );
        }
        if let Some(t) = &self.textures[uv_id.0 as usize] {
            self.queue.write_texture(
                t.texture.as_image_copy(),
                uv,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(uv_size.width * 2),
                    rows_per_image: None,
                },
                uv_size,
            );
        }
        (y_id, uv_id)
    }

    /// A coverage texture (one byte per pixel, as [`Blend::Text`] reads it), empty until
    /// [`Self::write_coverage`] fills it.
    pub fn create_coverage(&mut self, width: u32, height: u32) -> TextureId {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("coverage"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.insert(texture, Filter::Linear, false)
    }

    /// Writes `width * height` bytes of coverage at row `y` of a coverage texture.
    pub fn write_coverage(&mut self, id: TextureId, y: u32, width: u32, height: u32, data: &[u8]) {
        let Some(t) = &self.textures[id.0 as usize] else {
            tracing::error!(?id, "coverage written to a removed texture");
            return;
        };
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &t.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: 0, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }

    /// The GPU samples BC1 and BC3 blocks itself: [`Self::upload_blocks`] works.
    pub fn supports_bc(&self) -> bool {
        self.device
            .features()
            .contains(wgpu::Features::TEXTURE_COMPRESSION_BC)
    }

    /// A texture of BC blocks (straight alpha, as the game's DDS files hold them), sampled
    /// by the GPU as they are. Needs [`Self::supports_bc`].
    pub fn upload_blocks(
        &mut self,
        format: impacto_assets::BcFormat,
        width: u32,
        height: u32,
        data: &[u8],
    ) -> TextureId {
        let srgb = self.texture_format.has_srgb_suffix();
        let (format, block_bytes) = match (format, srgb) {
            (impacto_assets::BcFormat::Bc1, false) => (wgpu::TextureFormat::Bc1RgbaUnorm, 8),
            (impacto_assets::BcFormat::Bc1, true) => (wgpu::TextureFormat::Bc1RgbaUnormSrgb, 8),
            (impacto_assets::BcFormat::Bc3, false) => (wgpu::TextureFormat::Bc3RgbaUnorm, 16),
            (impacto_assets::BcFormat::Bc3, true) => (wgpu::TextureFormat::Bc3RgbaUnormSrgb, 16),
        };
        let size = wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("blocks"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.queue.write_texture(
            texture.as_image_copy(),
            data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width.div_ceil(4) * block_bytes),
                rows_per_image: None,
            },
            size,
        );
        self.insert(texture, Filter::Linear, true)
    }

    /// A texture to draw into (see [`QuadBatch::begin_target`]), then to draw with.
    pub fn create_target(&mut self, width: u32, height: u32) -> TextureId {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.target_format,
            // Read back for the save thumbnails.
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        self.insert(texture, Filter::Linear, false)
    }

    /// Starts copying render target `id` back to the CPU; the pixels come out of
    /// [`Readback::take`] once the GPU is done, after a few [`Self::poll`]s.
    ///
    /// # Panics
    /// If `id` is no render target.
    pub fn read_back(&mut self, id: TextureId) -> Readback {
        let Some(Some(Texture {
            target: Some(_),
            texture,
            ..
        })) = self.textures.get(id.0 as usize)
        else {
            panic!("reading back {id:?}, which is no render target");
        };
        let size = texture.size();
        let row = (size.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("read back"),
            size: u64::from(row) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        encoder.copy_texture_to_buffer(
            texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            size,
        );
        self.queue.submit([encoder.finish()]);
        // Shared with the mapping callback, which wgpu requires to be Send on native.
        let state = Arc::new(AtomicU8::new(MAP_PENDING));
        let mapped = Arc::clone(&state);
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let done = if result.is_ok() { MAP_DONE } else { MAP_FAILED };
            mapped.store(done, Ordering::Release);
        });
        Readback {
            buffer,
            state,
            width: size.width,
            height: size.height,
            row,
            bgra: matches!(
                texture.format(),
                wgpu::TextureFormat::Bgra8Unorm | wgpu::TextureFormat::Bgra8UnormSrgb
            ),
        }
    }

    /// Lets the GPU's finished work call back (read backs). The browser does this on its own.
    pub fn poll(&self) {
        if let Err(error) = self.device.poll(wgpu::PollType::Poll) {
            tracing::warn!(%error, "GPU poll");
        }
    }

    /// Largest width or height a texture may have.
    pub fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    fn insert(&mut self, texture: wgpu::Texture, filter: Filter, straight: bool) -> TextureId {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let info = &self.infos[usize::from(straight)];
        let sampler = match filter {
            Filter::Linear => &self.linear,
            Filter::Nearest => &self.nearest,
        };
        let bind_group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &self.bind_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: info.as_entire_binding(),
                },
            ],
        });
        let target = texture
            .usage()
            .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
            .then(|| texture.create_view(&wgpu::TextureViewDescriptor::default()));
        let entry = Some(Texture {
            texture,
            bind_group,
            filter,
            target,
        });
        let slot = match self.textures.iter().position(Option::is_none) {
            Some(free) => {
                self.textures[free] = entry;
                free
            }
            None => {
                self.textures.push(entry);
                self.textures.len() - 1
            }
        };
        // INVARIANT: slots are created one per live texture; never 4 billion of them.
        TextureId(slot as u32)
    }

    /// Frees a texture; the GPU memory goes once the frames using it are done.
    pub fn remove(&mut self, id: TextureId) {
        self.textures[id.0 as usize] = None;
    }

    /// Clears `target` to black and draws `batch` in the letterboxed 16:9 area.
    ///
    /// # Panics
    /// If a quad uses a removed texture.
    pub fn draw(&mut self, batch: &QuadBatch, target: &wgpu::TextureView, width: u32, height: u32) {
        self.draw_passes(batch, Some((target, width, height)));
    }

    /// Draws only the passes of `batch` that go into render targets.
    ///
    /// # Panics
    /// As [`Self::draw`].
    pub fn draw_targets(&mut self, batch: &QuadBatch) {
        self.draw_passes(batch, None);
    }

    fn draw_passes(&mut self, batch: &QuadBatch, screen: Option<(&wgpu::TextureView, u32, u32)>) {
        let (quads, masked, warped) = (batch.quads(), batch.masked(), batch.warped());
        self.instances.write(
            &self.device,
            &self.queue,
            quads.len(),
            bytemuck::cast_slice(quads),
        );
        self.masked.write(
            &self.device,
            &self.queue,
            masked.len(),
            bytemuck::cast_slice(masked),
        );
        self.warped.write(
            &self.device,
            &self.queue,
            warped.len(),
            bytemuck::cast_slice(warped),
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        let mut screen_cleared = false;
        for (index, pass) in batch.passes().iter().enumerate() {
            let draws = batch.pass_draws(index);
            let (view, load, viewport) = match pass.target {
                Some(id) => {
                    let Some(Some(Texture {
                        target: Some(view),
                        texture,
                        ..
                    })) = self.textures.get(id.0 as usize)
                    else {
                        panic!("drawing into {id:?}, which is no render target");
                    };
                    let size = texture.size();
                    let load = match pass.clear {
                        Some(c) => wgpu::LoadOp::Clear(color(c)),
                        None => wgpu::LoadOp::Load,
                    };
                    (
                        view,
                        load,
                        layout::Viewport {
                            x: 0,
                            y: 0,
                            width: size.width,
                            height: size.height,
                        },
                    )
                }
                None => {
                    let Some((target, width, height)) = screen else {
                        continue;
                    };
                    // The screen is cleared once, by its first pass.
                    let load = if screen_cleared {
                        wgpu::LoadOp::Load
                    } else {
                        wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                    };
                    screen_cleared = true;
                    (target, load, layout::letterbox(width, height))
                }
            };
            let mut render = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            if viewport.is_empty() || draws.is_empty() {
                continue;
            }
            // Whole pixels, far below f32's exact integer range.
            render.set_viewport(
                viewport.x as f32,
                viewport.y as f32,
                viewport.width as f32,
                viewport.height as f32,
                0.0,
                1.0,
            );
            let mut bound = None;
            for draw in draws {
                let pipeline = Self::pipeline(draw.blend);
                if bound != Some(pipeline) {
                    render.set_pipeline(&self.pipelines[pipeline]);
                    bound = Some(pipeline);
                }
                render.set_bind_group(0, self.bind_group(draw.texture), &[]);
                let (instances, vertices) = if let Some(mask) = draw.blend.mask() {
                    render.set_bind_group(1, self.bind_group(mask), &[]);
                    (&self.masked, 4)
                } else if let Some(uv) = draw.blend.nv12_uv() {
                    render.set_bind_group(1, self.bind_group(uv), &[]);
                    (&self.instances, 4)
                } else if draw.blend == Blend::Warped {
                    (&self.warped, WARPED_VERTICES)
                } else {
                    (&self.instances, 4)
                };
                render.set_vertex_buffer(0, instances.slice(draw.first, draw.count));
                render.draw(0..vertices, 0..draw.count);
            }
        }
        self.queue.submit([encoder.finish()]);
    }
}

/// An RGBA colour as wgpu takes it.
fn color([r, g, b, a]: [u8; 4]) -> wgpu::Color {
    let c = |v: u8| f64::from(v) / 255.0;
    wgpu::Color {
        r: c(r),
        g: c(g),
        b: c(b),
        a: c(a),
    }
}

const MAP_PENDING: u8 = 0;
const MAP_DONE: u8 = 1;
const MAP_FAILED: u8 = 2;

/// A render target on its way back to the CPU ([`Renderer::read_back`]).
pub struct Readback {
    buffer: wgpu::Buffer,
    state: Arc<AtomicU8>,
    width: u32,
    height: u32,
    /// Bytes per row in `buffer`, padded as copies require.
    row: u32,
    bgra: bool,
}

impl Readback {
    /// The pixels as RGBA rows once the GPU is done, `Some(None)` if the copy failed, `None`
    /// while it is not done.
    pub fn take(&self) -> Option<Option<Vec<u8>>> {
        match self.state.load(Ordering::Acquire) {
            MAP_PENDING => None,
            MAP_DONE => {
                let view = match self.buffer.get_mapped_range(..) {
                    Ok(view) => view,
                    Err(error) => {
                        tracing::warn!(%error, "read back");
                        return Some(None);
                    }
                };
                // Built once per read back: a save thumbnail, 130 KB.
                let mut rgba = Vec::with_capacity((self.width * self.height * 4) as usize);
                for row in view.chunks_exact(self.row as usize) {
                    let row = &row[..(self.width * 4) as usize];
                    if self.bgra {
                        rgba.extend(row.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], p[3]]));
                    } else {
                        rgba.extend_from_slice(row);
                    }
                }
                drop(view);
                self.buffer.unmap();
                Some(Some(rgba))
            }
            _ => Some(None),
        }
    }
}

#[cfg(all(test, not(any(target_os = "android", target_arch = "wasm32"))))]
mod tests {
    use super::*;

    fn readback_target(renderer: &mut Renderer, target: TextureId) -> Vec<u8> {
        let rb = renderer.read_back(target);
        loop {
            renderer.poll();
            if let Some(pixels) = rb.take() {
                return pixels.expect("readback succeeded");
            }
        }
    }

    #[test]
    fn nv12_and_nv12_alpha_shaders_render_bt709_limited_range_colors_and_mask() {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let Ok((_adapter, device, queue)) = pollster::block_on(request_device(&instance, None))
        else {
            return;
        };
        let mut renderer = Renderer::new(device, queue, wgpu::TextureFormat::Rgba8Unorm);
        let target = renderer.create_target(8, 8);

        // BT.709 limited-range white (Y=235, U=128, V=128) -> (255, 255, 255, 255).
        let y_white = vec![235u8; 4 * 4];
        let uv_neutral = vec![128u8; 4 * 2];
        let (y_tex, uv_tex) = renderer.upload_nv12(None, 4, 4, &y_white, &uv_neutral);

        let mut batch = QuadBatch::with_capacity(4);
        batch.begin_target(target, Some([0, 0, 0, 255]));
        batch.push(
            y_tex,
            Blend::MovieNv12(uv_tex),
            Quad::rect(
                [0.0, 0.0, DESIGN_WIDTH as f32, DESIGN_HEIGHT as f32],
                [0.0, 0.0, 1.0, 1.0],
                [255; 4],
            ),
        );
        batch.end_target();
        renderer.draw_targets(&batch);
        let px = readback_target(&mut renderer, target);
        assert!(
            px[0] >= 253 && px[1] >= 253 && px[2] >= 253 && px[3] == 255,
            "expected white, got {:?}",
            &px[..4]
        );

        // Alpha-stacked NV12: top half white (Y=235), bottom half transparent (Y=16 -> alpha 0).
        // Drawn over a green background (0, 200, 0, 255), the output must stay pure green!
        let mut y_stacked = vec![235u8; 4 * 4];
        y_stacked.extend(std::iter::repeat_n(16u8, 4 * 4));
        let uv_stacked = vec![128u8; 4 * 4];
        let (y_tex, uv_tex) =
            renderer.upload_nv12(Some((y_tex, uv_tex)), 4, 8, &y_stacked, &uv_stacked);

        batch.clear();
        batch.begin_target(target, Some([0, 200, 0, 255]));
        batch.push(
            y_tex,
            Blend::MovieNv12Alpha(uv_tex),
            Quad::rect(
                [0.0, 0.0, DESIGN_WIDTH as f32, DESIGN_HEIGHT as f32],
                [0.0, 0.0, 1.0, 1.0],
                [255; 4],
            ),
        );
        batch.end_target();
        renderer.draw_targets(&batch);
        let px = readback_target(&mut renderer, target);
        assert!(
            px[0] <= 2 && px[1] >= 198 && px[2] <= 2,
            "Y=16 alpha half must leave background untouched, got {:?}",
            &px[..4]
        );
    }
}

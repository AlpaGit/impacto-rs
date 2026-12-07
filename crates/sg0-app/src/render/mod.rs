//! 2D rendering with wgpu: textured quads in design coordinates, letterboxed to the target.

mod batch;

use std::mem::size_of;

use anyhow::{Context, Result};
pub use batch::{Blend, Fade, MaskedQuad, Quad, QuadBatch, TextureId};
use wgpu::util::DeviceExt;

use crate::layout::{self, DESIGN_HEIGHT, DESIGN_WIDTH};

/// Quads the instance buffer holds before it has to grow: a busy visual novel frame
/// (background, characters, a screen of text) stays well below.
const INITIAL_QUADS: usize = 4096;
/// Masked quads the second instance buffer holds before it grows: a fade draws a few.
const INITIAL_MASKED: usize = 16;

/// Texels of black outline [`Blend::Text`] draws around glyphs; their quads must reach that
/// far beyond the ink.
pub const TEXT_OUTLINE: f32 = 2.0;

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
    let (device, queue) = adapter
        .request_device(&wgpu::DeviceDescriptor {
            label: Some("sg0"),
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
}

pub struct Renderer {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// One pipeline per [`Blend`] mode, in [`Self::pipeline`]'s order.
    pipelines: [wgpu::RenderPipeline; 7],
    bind_layout: wgpu::BindGroupLayout,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    /// Format of the textures: sRGB when the target is, so that sampling and writing cancel
    /// out and pixels reach the screen unchanged.
    texture_format: wgpu::TextureFormat,
    /// Slots indexed by [`TextureId`]; a freed slot is reused by the next texture.
    textures: Vec<Option<Texture>>,
    instances: Instances,
    masked: Instances,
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
            ],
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
        let constants = [
            ("design_width", f64::from(DESIGN_WIDTH)),
            ("design_height", f64::from(DESIGN_HEIGHT)),
            ("outline", f64::from(TEXT_OUTLINE)),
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
        let pipelines = [
            pipeline(None, "fs_main", false),
            pipeline(premultiplied, "fs_main", false),
            pipeline(premultiplied, "fs_text", false),
            pipeline(premultiplied, "fs_mono", false),
            pipeline(premultiplied, "fs_mono_overlay", false),
            pipeline(premultiplied, "fs_invert", false),
            pipeline(premultiplied, "fs_masked", true),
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
            linear,
            nearest,
            texture_format,
            textures: Vec::new(),
            instances,
            masked,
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
        self.insert(texture, filter)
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
        self.insert(texture, Filter::Linear)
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

    /// Largest width or height a texture may have.
    pub fn max_texture_side(&self) -> u32 {
        self.device.limits().max_texture_dimension_2d
    }

    fn insert(&mut self, texture: wgpu::Texture, filter: Filter) -> TextureId {
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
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
            ],
        });
        let entry = Some(Texture {
            texture,
            bind_group,
            filter,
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
        let (quads, masked) = (batch.quads(), batch.masked());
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
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("frame"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            let view = layout::letterbox(width, height);
            if !view.is_empty() && !batch.draws().is_empty() {
                // Whole pixels, far below f32's exact integer range.
                pass.set_viewport(
                    view.x as f32,
                    view.y as f32,
                    view.width as f32,
                    view.height as f32,
                    0.0,
                    1.0,
                );
                let mut bound = None;
                for draw in batch.draws() {
                    let pipeline = Self::pipeline(draw.blend);
                    if bound != Some(pipeline) {
                        pass.set_pipeline(&self.pipelines[pipeline]);
                        bound = Some(pipeline);
                    }
                    pass.set_bind_group(0, self.bind_group(draw.texture), &[]);
                    let instances = match draw.blend {
                        Blend::Masked(mask) => {
                            pass.set_bind_group(1, self.bind_group(mask), &[]);
                            &self.masked
                        }
                        _ => &self.instances,
                    };
                    pass.set_vertex_buffer(0, instances.slice(draw.first, draw.count));
                    pass.draw(0..4, 0..draw.count);
                }
            }
        }
        self.queue.submit([encoder.finish()]);
    }
}

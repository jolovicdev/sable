//! Full-bleed hero backdrop rendered with a custom WGSL pipeline.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use iced::wgpu::{self, util::DeviceExt, *};
use iced::widget::image as iced_image;
use iced::widget::shader::{self, Pipeline as ShaderPipeline, Viewport};
use iced::{Color, Rectangle, mouse};

/// Decoded artwork shared between frames.
#[derive(Debug)]
pub struct Artwork {
    pub key: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// True for wide hero banners (rendered crisp); false for cover fallbacks (Kawase blurred).
    pub crisp: bool,
    fallback: OnceLock<iced_image::Handle>,
}

impl Artwork {
    pub fn new(key: u64, width: u32, height: u32, rgba: Vec<u8>, crisp: bool) -> Self {
        Self {
            key,
            width,
            height,
            rgba,
            crisp,
            fallback: OnceLock::new(),
        }
    }

    /// Aspect-matched fallback image for software renderers where WGSL shaders do not run.
    pub fn fallback_handle(&self, target_aspect: f32) -> iced_image::Handle {
        self.fallback
            .get_or_init(|| build_fallback_handle(self, target_aspect))
            .clone()
    }
}

fn build_fallback_handle(art: &Artwork, target_aspect: f32) -> iced_image::Handle {
    let Some(img) = image::RgbaImage::from_raw(art.width, art.height, art.rgba.clone()) else {
        return iced_image::Handle::from_rgba(1, 1, vec![0, 0, 0, 0]);
    };
    let (w, h) = (img.width(), img.height());
    let src_aspect = w as f32 / h.max(1) as f32;
    let cropped = if src_aspect > target_aspect {
        let new_w = ((h as f32 * target_aspect).round() as u32).clamp(1, w);
        let x = (w - new_w) / 2;
        image::imageops::crop_imm(&img, x, 0, new_w, h).to_image()
    } else {
        let new_h = ((w as f32 / target_aspect).round() as u32).clamp(1, h);
        // Bias slightly upward so portraits/characters stay framed cleanly.
        let y = ((h - new_h) / 3).min(h - new_h);
        image::imageops::crop_imm(&img, 0, y, w, new_h).to_image()
    };
    let out = if art.crisp {
        cropped
    } else {
        let small = image::imageops::resize(
            &cropped,
            320,
            (320.0 / target_aspect).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        );
        image::imageops::blur(&small, 7.0)
    };
    iced_image::Handle::from_rgba(out.width(), out.height(), out.into_raw())
}

/// Shader program drawing the composited backdrop of `art`.
#[derive(Clone, Debug)]
pub struct Backdrop {
    pub art: Arc<Artwork>,
    pub canvas: Color,
    /// Overall brightness of the artwork (0..=1).
    pub dim: f32,
}

impl<Message> shader::Program<Message> for Backdrop {
    type State = ();
    type Primitive = Self;

    fn draw(&self, _: &(), _: mouse::Cursor, _: Rectangle) -> Self {
        self.clone()
    }
}

const LEVELS: usize = 4;
type Params = [[f32; 4]; 3];

struct CachedArt {
    width: u32,
    height: u32,
    passes: Vec<(bool, TextureView, BindGroup)>,
    prepared: AtomicBool,
    composite: BindGroup,
    used: bool,
}

pub struct Pipeline {
    down: RenderPipeline,
    up: RenderPipeline,
    composite: RenderPipeline,
    layout: BindGroupLayout,
    sampler: Sampler,
    format: TextureFormat,
    composite_params: Buffer,
    cache: HashMap<(u64, bool), CachedArt>,
    bounds_valid: bool,
}

fn to_bytes(p: Params) -> [u8; 48] {
    let mut out = [0u8; 48];
    for (i, f) in p.into_iter().flatten().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&f.to_le_bytes());
    }
    out
}

fn uniform(device: &Device, params: Params) -> Buffer {
    device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("sable hero params"),
        contents: &to_bytes(params),
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
    })
}

fn ext(w: u32, h: u32) -> Extent3d {
    Extent3d {
        width: w.max(1),
        height: h.max(1),
        depth_or_array_layers: 1,
    }
}

fn tex(
    device: &Device,
    (w, h): (u32, u32),
    format: TextureFormat,
    usage: TextureUsages,
) -> Texture {
    device.create_texture(&TextureDescriptor {
        label: Some("sable hero level"),
        size: ext(w, h),
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

fn draw_pass(
    encoder: &mut CommandEncoder,
    view: &TextureView,
    clear: bool,
    scissor: Option<&Rectangle<u32>>,
    pipeline: &RenderPipeline,
    bind: &BindGroup,
) {
    let clamped_scissor = if let Some(c) = scissor {
        let size = view.texture().size();
        let w = c.width.min(size.width.saturating_sub(c.x));
        let h = c.height.min(size.height.saturating_sub(c.y));
        if w == 0 || h == 0 {
            return;
        }
        Some((c.x, c.y, w, h))
    } else {
        None
    };
    let load = if clear {
        LoadOp::Clear(wgpu::Color::BLACK)
    } else {
        LoadOp::Load
    };
    let mut rp = encoder.begin_render_pass(&RenderPassDescriptor {
        label: Some("sable hero"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view,
            depth_slice: None,
            resolve_target: None,
            ops: Operations {
                load,
                store: StoreOp::Store,
            },
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
    });
    if let Some((x, y, w, h)) = clamped_scissor {
        rp.set_scissor_rect(x, y, w, h);
    }
    rp.set_pipeline(pipeline);
    rp.set_bind_group(0, bind, &[]);
    rp.draw(0..3, 0..1);
}

impl ShaderPipeline for Pipeline {
    fn new(device: &Device, _: &Queue, format: TextureFormat) -> Self {
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("sable hero"),
            source: ShaderSource::Wgsl(include_str!("hero.wgsl").into()),
        });
        let bgl = |binding, ty| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("sable hero layout"),
            entries: &[
                bgl(
                    0,
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: true },
                        view_dimension: TextureViewDimension::D2,
                        multisampled: false,
                    },
                ),
                bgl(1, BindingType::Sampler(SamplerBindingType::Filtering)),
                bgl(
                    2,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        });
        let pl = device.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("sable hero pipeline layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let make = |ep: &str| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(ep),
                layout: Some(&pl),
                vertex: VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    buffers: &[],
                    compilation_options: Default::default(),
                },
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(ep),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend: None,
                        write_mask: ColorWrites::ALL,
                    })],
                    compilation_options: Default::default(),
                }),
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                multiview: None,
                cache: None,
            })
        };
        let sampler = device.create_sampler(&SamplerDescriptor {
            label: Some("sable hero sampler"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            down: make("fs_down"),
            up: make("fs_up"),
            composite: make("fs_composite"),
            composite_params: uniform(device, [[0.0; 4]; 3]),
            layout,
            sampler,
            format,
            cache: HashMap::new(),
            bounds_valid: false,
        }
    }

    fn trim(&mut self) {
        self.cache.retain(|_, v| std::mem::take(&mut v.used));
    }
}

impl Pipeline {
    fn bind(&self, device: &Device, view: &TextureView, params: &Buffer) -> BindGroup {
        device.create_bind_group(&BindGroupDescriptor {
            label: Some("sable hero bind"),
            layout: &self.layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&self.sampler),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: params.as_entire_binding(),
                },
            ],
        })
    }

    fn prepare_art(&mut self, device: &Device, queue: &Queue, art: &Artwork) {
        let expected_len = (art.width as usize)
            .checked_mul(art.height as usize)
            .and_then(|px| px.checked_mul(4));
        if art.width == 0 || art.height == 0 || expected_len != Some(art.rgba.len()) {
            return;
        }
        let cache_key = (art.key, art.crisp);
        if self.cache.contains_key(&cache_key) {
            return;
        }
        let src_format = if self.format.is_srgb() {
            TextureFormat::Rgba8UnormSrgb
        } else {
            TextureFormat::Rgba8Unorm
        };
        let source = tex(
            device,
            (art.width, art.height),
            src_format,
            TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
        );
        let buf_layout = TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(4 * art.width),
            rows_per_image: Some(art.height),
        };
        queue.write_texture(
            source.as_image_copy(),
            &art.rgba,
            buf_layout,
            ext(art.width, art.height),
        );
        let src_view = source.create_view(&Default::default());

        if art.crisp {
            let composite = self.bind(device, &src_view, &self.composite_params);
            self.cache.insert(
                cache_key,
                CachedArt {
                    width: art.width,
                    height: art.height,
                    passes: Vec::new(),
                    prepared: AtomicBool::new(true),
                    composite,
                    used: true,
                },
            );
            return;
        }

        let usage = TextureUsages::TEXTURE_BINDING | TextureUsages::RENDER_ATTACHMENT;
        let mut views = vec![src_view];
        let mut sizes = vec![(art.width, art.height)];
        for level in 1..=LEVELS {
            let sz = ((art.width >> level).max(1), (art.height >> level).max(1));
            views.push(tex(device, sz, self.format, usage).create_view(&Default::default()));
            sizes.push(sz);
        }
        let mut passes = Vec::with_capacity(LEVELS * 2 - 1);
        let mut push = |down: bool, src: &TextureView, dst: TextureView, (sw, sh): (u32, u32)| {
            let p = uniform(
                device,
                [
                    [0.5 / sw as f32, 0.5 / sh as f32, 0.0, 0.0],
                    [0.0; 4],
                    [0.0; 4],
                ],
            );
            passes.push((down, dst, self.bind(device, src, &p)));
        };
        for level in 1..=LEVELS {
            push(
                true,
                &views[level - 1],
                views[level].clone(),
                sizes[level - 1],
            );
        }
        // Upsample back to half resolution into fresh textures so no pass reads its own target.
        let mut src = views[LEVELS].clone();
        for level in (1..LEVELS).rev() {
            let out =
                tex(device, sizes[level], self.format, usage).create_view(&Default::default());
            push(false, &src, out.clone(), sizes[level + 1]);
            src = out;
        }
        let composite = self.bind(device, &src, &self.composite_params);
        let (width, height) = sizes[1];
        self.cache.insert(
            cache_key,
            CachedArt {
                width,
                height,
                passes,
                prepared: AtomicBool::new(false),
                composite,
                used: true,
            },
        );
    }
}

impl shader::Primitive for Backdrop {
    type Pipeline = Pipeline;

    fn prepare(
        &self,
        pipeline: &mut Pipeline,
        device: &Device,
        queue: &Queue,
        bounds: &Rectangle,
        viewport: &Viewport,
    ) {
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            pipeline.bounds_valid = false;
            return;
        }
        let scale = viewport.scale_factor();
        let (bw, bh) = (bounds.width * scale, bounds.height * scale);
        if bw <= 0.0 || bh <= 0.0 {
            pipeline.bounds_valid = false;
            return;
        }
        pipeline.prepare_art(device, queue, &self.art);
        let cache_key = (self.art.key, self.art.crisp);
        let Some(cached) = pipeline.cache.get_mut(&cache_key) else {
            pipeline.bounds_valid = false;
            return;
        };
        cached.used = true;
        pipeline.bounds_valid = true;
        // Cover fit: scale the artwork so it fills the bounds, cropping the overflow evenly.
        let (iw, ih) = (cached.width as f32, cached.height as f32);
        let fit = (bw / iw).max(bh / ih);
        let (uw, uh) = (bw / (iw * fit), bh / (ih * fit));
        // Shader output to an sRGB target is encoded by the hardware, so the canvas must be linear.
        let lin = |c: f32| {
            if !pipeline.format.is_srgb() {
                c
            } else if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        let params: Params = [
            [uw, uh, (1.0 - uw) * 0.5, (1.0 - uh) * 0.3],
            [
                lin(self.canvas.r),
                lin(self.canvas.g),
                lin(self.canvas.b),
                self.dim,
            ],
            [bounds.x * scale, bounds.y * scale, bw, bh],
        ];
        queue.write_buffer(&pipeline.composite_params, 0, &to_bytes(params));
    }

    fn render(
        &self,
        pipeline: &Pipeline,
        encoder: &mut CommandEncoder,
        target: &TextureView,
        clip: &Rectangle<u32>,
    ) {
        if !pipeline.bounds_valid || clip.width == 0 || clip.height == 0 {
            return;
        }
        let Some(cached) = pipeline.cache.get(&(self.art.key, self.art.crisp)) else {
            return;
        };
        if !cached.prepared.swap(true, Ordering::AcqRel) {
            for (down, view, bind) in &cached.passes {
                let p = if *down { &pipeline.down } else { &pipeline.up };
                draw_pass(encoder, view, true, None, p, bind);
            }
        }
        draw_pass(
            encoder,
            target,
            false,
            Some(clip),
            &pipeline.composite,
            &cached.composite,
        );
    }
}

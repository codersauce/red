//! Joins the drops into one surface on the graphics card and lights it.
//!
//! The first pass adds every drop to a height map. The last one turns the slopes into a
//! wet surface, inside egui's own render pass. The calm look has one more between them,
//! which keeps what was wet a moment ago, so drops leave trails.
use crate::grid::Grid;
use eframe::{
    egui::{Rect, Shape},
    egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor},
    epaint::PaintCallbackInfo,
};
use red::editor::native::blood::{Blood, Drying};
use wgpu::*;

/// The height of drops that fly, that of slow blood, and the trail in alpha.
const HEIGHT: TextureFormat = TextureFormat::Rgba16Float;
/// The trail, its age, the height of slow blood and that of drops that fly.
const FILM: TextureFormat = TextureFormat::Rgba16Float;
/// How many numbers the shader gets.
const SETTINGS: u64 = 16;
const DROP: u64 = 7;
/// The surface is smooth, so a height map with a quarter of the pixels is enough.
const DETAIL: u32 = 2;

struct Liquid {
    /// Position, radius, strength and path of each drop, in cells, and whether it flies.
    drops: Vec<f32>,
    /// Upper left corner of the grid and the size of a cell, in points.
    origin: [f32; 2],
    cell: [f32; 2],
    format: TextureFormat,
    /// When this is, in seconds since the motion started.
    clock: f32,
    /// `None` when this isn't the calm look.
    drying: Option<Drying>,
}

pub(super) fn shape(blood: &Blood, grid: &Grid, area: Rect, format: TextureFormat) -> Shape {
    let mut drops = Vec::new();
    blood.drops(|drop| {
        let (x, y) = drop.path;
        drops.extend([drop.x, drop.y, drop.radius, drop.strength, x, y, drop.fast]);
    });
    let origin = grid.pos(0, 0);
    Shape::Callback(Callback::new_paint_callback(
        area,
        Liquid {
            drops,
            origin: origin.into(),
            cell: grid.cell.into(),
            format,
            clock: blood.clock(),
            drying: blood.drying(),
        },
    ))
}

struct Gpu {
    format: TextureFormat,
    add: RenderPipeline,
    dry: RenderPipeline,
    shade: RenderPipeline,
    view: BindGroup,
    settings: Buffer,
    sampler: Sampler,
    map: Option<Map>,
    drops: Option<Buffer>,
    count: u32,
    clock: f32,
}

struct Map {
    size: [u32; 2],
    target: TextureView,
    /// Shows the drops without a film.
    shade: BindGroup,
    /// The film of this picture and the one before it, in turns.
    films: [Film; 2],
    current: usize,
}

struct Film {
    target: TextureView,
    /// For drying the other film into this one.
    dry: BindGroup,
    shade: BindGroup,
}

fn bytes(values: &[f32]) -> Vec<u8> {
    values
        .iter()
        .flat_map(|value| value.to_ne_bytes())
        .collect()
}

impl Gpu {
    fn new(device: &Device, format: TextureFormat) -> Self {
        let shader = device.create_shader_module(include_wgsl!("liquid.wgsl"));
        let settings = device.create_buffer(&BufferDescriptor {
            label: Some("blood settings"),
            size: SETTINGS * 4,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let drop = VertexBufferLayout {
            array_stride: DROP * 4,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0 => Float32x4, 1 => Float32x3],
        };
        let pipeline = |entry: &str, buffers: &[_], format, blend| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: None,
                vertex: VertexState {
                    module: &shader,
                    entry_point: Some(&format!("{entry}_vertex")),
                    compilation_options: Default::default(),
                    buffers,
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(FragmentState {
                    module: &shader,
                    entry_point: Some(&format!("{entry}_fragment")),
                    compilation_options: Default::default(),
                    targets: &[Some(ColorTargetState {
                        format,
                        blend,
                        write_mask: ColorWrites::ALL,
                    })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let sum = BlendComponent {
            src_factor: BlendFactor::One,
            dst_factor: BlendFactor::One,
            operation: BlendOperation::Add,
        };
        let add = pipeline(
            "add",
            &[drop],
            HEIGHT,
            Some(BlendState {
                color: sum,
                // Trails that cross stay as flat as a single one.
                alpha: BlendComponent {
                    operation: BlendOperation::Max,
                    ..sum
                },
            }),
        );
        let dry = pipeline("dry", &[], FILM, None);
        let shade = pipeline(
            "shade",
            &[],
            format,
            Some(BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        );
        let view = device.create_bind_group(&BindGroupDescriptor {
            label: Some("blood view"),
            layout: &add.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: settings.as_entire_binding(),
            }],
        });
        let sampler = device.create_sampler(&SamplerDescriptor {
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        Self {
            format,
            add,
            dry,
            shade,
            view,
            settings,
            sampler,
            map: None,
            drops: None,
            count: 0,
            clock: 0.,
        }
    }

    /// Makes the textures again when the window has a new size.
    fn fit(&mut self, device: &Device, screen: [u32; 2]) {
        let size = screen.map(|side| side.div_ceil(DETAIL).max(1));
        if self.map.as_ref().is_some_and(|map| map.size == size) {
            return;
        }
        let texture = |format| {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("blood surface"),
                size: Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            texture.create_view(&Default::default())
        };
        let bind = |pipeline: &RenderPipeline, entries: [(u32, BindingResource); 3]| {
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("blood surface"),
                layout: &pipeline.get_bind_group_layout(0),
                entries: &entries.map(|(binding, resource)| BindGroupEntry { binding, resource }),
            })
        };
        let target = texture(HEIGHT);
        let targets = [texture(FILM), texture(FILM)];
        let shade = |surface| {
            bind(
                &self.shade,
                [
                    (0, self.settings.as_entire_binding()),
                    (1, BindingResource::TextureView(surface)),
                    (2, BindingResource::Sampler(&self.sampler)),
                ],
            )
        };
        let films = [0, 1].map(|index| Film {
            target: targets[index].clone(),
            dry: bind(
                &self.dry,
                [
                    (0, self.settings.as_entire_binding()),
                    (1, BindingResource::TextureView(&target)),
                    (3, BindingResource::TextureView(&targets[1 - index])),
                ],
            ),
            shade: shade(&targets[index]),
        });
        self.map = Some(Map {
            size,
            shade: shade(&target),
            target,
            films,
            current: 0,
        });
    }
}

impl CallbackTrait for Liquid {
    fn prepare(
        &self,
        device: &Device,
        queue: &Queue,
        screen: &ScreenDescriptor,
        encoder: &mut CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<CommandBuffer> {
        if resources
            .get::<Gpu>()
            .is_none_or(|gpu| gpu.format != self.format)
        {
            resources.insert(Gpu::new(device, self.format));
        }
        let gpu: &mut Gpu = resources.get_mut().expect("the pipelines");
        gpu.fit(device, screen.size_in_pixels);
        let scale = screen.pixels_per_point;
        // The clock of a new motion starts again, and its page is clean.
        let running = self.clock >= gpu.clock;
        let elapsed = self.clock - if running { gpu.clock } else { 0. };
        // Only the calm look keeps its film for the next picture.
        gpu.clock = self.drying.map_or(f32::INFINITY, |_| self.clock);
        let (hold, rate) = (self.drying).map_or((0., 0.), |drying| (drying.hold, drying.rate));
        let [width, height] = screen.size_in_pixels;
        queue.write_buffer(
            &gpu.settings,
            0,
            &bytes(&[
                width as f32,
                height as f32,
                self.origin[0] * scale,
                self.origin[1] * scale,
                self.cell[0] * scale,
                self.cell[1] * scale,
                f32::from(u8::from(self.format.is_srgb())),
                scale,
                elapsed,
                f32::from(u8::from(running)),
                hold,
                rate,
                Drying::FULL,
                f32::from(u8::from(self.drying.is_some())),
                Drying::RISE,
                Drying::FALL,
            ]),
        );
        let drops = bytes(&self.drops);
        gpu.count = (self.drops.len() as u64 / DROP) as u32;
        let size = (drops.len() as u64).max(16);
        if gpu.drops.as_ref().is_none_or(|buffer| buffer.size() < size) {
            gpu.drops = Some(device.create_buffer(&BufferDescriptor {
                label: Some("blood drops"),
                size: size.next_power_of_two(),
                usage: BufferUsages::VERTEX | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        if let Some(buffer) = &gpu.drops {
            queue.write_buffer(buffer, 0, &drops);
        }
        if let (Some(map), Some(buffer)) = (&mut gpu.map, &gpu.drops) {
            let mut draw = |target: &TextureView, paint: &dyn Fn(&mut RenderPass<'_>)| {
                let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                    label: Some("blood surface"),
                    color_attachments: &[Some(RenderPassColorAttachment {
                        view: target,
                        resolve_target: None,
                        ops: Operations {
                            load: LoadOp::Clear(Color::TRANSPARENT),
                            store: StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
                paint(&mut pass);
            };
            draw(&map.target, &|pass| {
                pass.set_pipeline(&gpu.add);
                pass.set_bind_group(0, &gpu.view, &[]);
                pass.set_vertex_buffer(0, buffer.slice(..));
                pass.draw(0..6, 0..gpu.count);
            });
            if self.drying.is_some() {
                map.current = 1 - map.current;
                let film = &map.films[map.current];
                draw(&film.target, &|pass| {
                    pass.set_pipeline(&gpu.dry);
                    pass.set_bind_group(0, &film.dry, &[]);
                    pass.draw(0..3, 0..1);
                });
            }
        }
        Vec::new()
    }

    fn paint(
        &self,
        info: PaintCallbackInfo,
        pass: &mut RenderPass<'static>,
        resources: &CallbackResources,
    ) {
        let Some(gpu) = resources.get::<Gpu>() else {
            return;
        };
        let Some(map) = &gpu.map else {
            return;
        };
        // The shader reads positions on the whole screen. egui's clip still applies.
        let [width, height] = info.screen_size_px.map(|side| side as f32);
        pass.set_viewport(0., 0., width, height, 0., 1.);
        pass.set_pipeline(&gpu.shade);
        let film = &map.films[map.current];
        let shade = self.drying.map_or(&map.shade, |_| &film.shade);
        pass.set_bind_group(0, shade, &[]);
        pass.draw(0..3, 0..1);
    }
}

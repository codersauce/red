//! Joins the drops into one surface on the graphics card and lights it.
//!
//! The first pass adds every drop to a height map. The second one turns the slopes of
//! that map into a wet surface, inside egui's own render pass.
use crate::grid::Grid;
use eframe::{
    egui::{Rect, Shape},
    egui_wgpu::{Callback, CallbackResources, CallbackTrait, ScreenDescriptor},
    epaint::PaintCallbackInfo,
};
use red::editor::native::blood::Blood;
use wgpu::*;

const HEIGHT: TextureFormat = TextureFormat::R16Float;
/// The surface is smooth, so a height map with a quarter of the pixels is enough.
const DETAIL: u32 = 2;

struct Liquid {
    /// Position, radius and strength of each drop, in cells.
    drops: Vec<f32>,
    /// Upper left corner of the grid and the size of a cell, in points.
    origin: [f32; 2],
    cell: [f32; 2],
    format: TextureFormat,
}

pub(super) fn shape(blood: &Blood, grid: &Grid, area: Rect, format: TextureFormat) -> Shape {
    let mut drops = Vec::new();
    blood.drops(|x, y, radius, strength| drops.extend([x, y, radius, strength]));
    let origin = grid.pos(0, 0);
    Shape::Callback(Callback::new_paint_callback(
        area,
        Liquid {
            drops,
            origin: origin.into(),
            cell: grid.cell.into(),
            format,
        },
    ))
}

struct Gpu {
    format: TextureFormat,
    add: RenderPipeline,
    shade: RenderPipeline,
    view: BindGroup,
    settings: Buffer,
    sampler: Sampler,
    map: Option<Map>,
    drops: Option<Buffer>,
    count: u32,
}

struct Map {
    size: [u32; 2],
    target: TextureView,
    binding: BindGroup,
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
            size: 32,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let drop = VertexBufferLayout {
            array_stride: 16,
            step_mode: VertexStepMode::Instance,
            attributes: &vertex_attr_array![0 => Float32x4],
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
                        blend: Some(blend),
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
            BlendState {
                color: sum,
                alpha: sum,
            },
        );
        let shade = pipeline(
            "shade",
            &[],
            format,
            BlendState::PREMULTIPLIED_ALPHA_BLENDING,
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
            shade,
            view,
            settings,
            sampler,
            map: None,
            drops: None,
            count: 0,
        }
    }

    fn map(&mut self, device: &Device, screen: [u32; 2]) -> &Map {
        let size = screen.map(|side| side.div_ceil(DETAIL).max(1));
        if self.map.as_ref().is_none_or(|map| map.size != size) {
            let texture = device.create_texture(&TextureDescriptor {
                label: Some("blood height"),
                size: Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: HEIGHT,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let target = texture.create_view(&Default::default());
            let binding = device.create_bind_group(&BindGroupDescriptor {
                label: Some("blood surface"),
                layout: &self.shade.get_bind_group_layout(0),
                entries: &[
                    BindGroupEntry {
                        binding: 0,
                        resource: self.settings.as_entire_binding(),
                    },
                    BindGroupEntry {
                        binding: 1,
                        resource: BindingResource::TextureView(&target),
                    },
                    BindGroupEntry {
                        binding: 2,
                        resource: BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            self.map = Some(Map {
                size,
                target,
                binding,
            });
        }
        self.map.as_ref().expect("a height map")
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
        let scale = screen.pixels_per_point;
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
            ]),
        );
        let drops = bytes(&self.drops);
        gpu.count = (self.drops.len() / 4) as u32;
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
        gpu.map(device, screen.size_in_pixels);
        if let (Some(map), Some(buffer)) = (&gpu.map, &gpu.drops) {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("blood height"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &map.target,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&gpu.add);
            pass.set_bind_group(0, &gpu.view, &[]);
            pass.set_vertex_buffer(0, buffer.slice(..));
            pass.draw(0..6, 0..gpu.count);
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
        let (Some(map), true) = (&gpu.map, gpu.count > 0) else {
            return;
        };
        // The shader reads positions on the whole screen. egui's clip still applies.
        let [width, height] = info.screen_size_px.map(|side| side as f32);
        pass.set_viewport(0., 0., width, height, 0., 1.);
        pass.set_pipeline(&gpu.shade);
        pass.set_bind_group(0, &map.binding, &[]);
        pass.draw(0..3, 0..1);
    }
}

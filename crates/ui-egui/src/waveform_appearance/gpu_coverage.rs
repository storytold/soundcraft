//! Optional native wgpu renderer for the Pixel Coverage experiment.
use super::{
    grid_mask::GridMask,
    pixel_coverage::{self, Segment},
};
use egui::{Color32, Context, Id, Painter, Rect, epaint::PaintCallbackInfo};
use egui_wgpu::{Callback, CallbackResources, CallbackTrait, RenderState, ScreenDescriptor, wgpu};
use std::sync::atomic::{AtomicUsize, Ordering};

const HEADER: usize = 8;
const COLUMN: usize = 8;
const PART: usize = 5;

#[derive(Clone, Copy)]
struct Target {
    format: wgpu::TextureFormat,
    buffer_limit: usize,
}

fn target_id() -> Id {
    Id::unique("soundcraft_waveform_gpu_target")
}

pub(super) fn available(ctx: &Context) -> bool {
    ctx.data(|data| data.get_temp::<Target>(target_id()).is_some())
}

/// Attach the GPU backend. The CPU reference remains active without a native
/// renderer or on adapters that cannot read storage buffers in both shader stages.
pub fn install(ctx: &Context, renderer: &RenderState) {
    let downlevel = renderer.adapter.get_downlevel_capabilities();
    let limits = renderer.device.limits();
    let flags = wgpu::DownlevelFlags::VERTEX_STORAGE | wgpu::DownlevelFlags::FRAGMENT_STORAGE;
    if downlevel.flags.contains(flags) && limits.max_storage_buffers_per_shader_stage > 0 {
        let target =
            Target { format: renderer.target_format, buffer_limit: limits.max_storage_buffer_binding_size.min(limits.max_buffer_size) as usize };
        ctx.data_mut(|data| data.insert_temp(target_id(), target));
    }
}

pub(crate) fn paint(painter: &Painter, segments: &[Segment], color: Color32, mask: Option<&mut GridMask>) -> bool {
    let Some(prepared) = prepare(painter, segments, color, mask) else { return false };
    if let Some(callback) = prepared.callback {
        painter.add(callback);
    }
    true
}

pub(crate) struct Prepared {
    pub callback: Option<egui::epaint::PaintCallback>,
}

pub(crate) fn prepare(painter: &Painter, segments: &[Segment], color: Color32, mask: Option<&mut GridMask>) -> Option<Prepared> {
    prepare_at_scale(painter, segments, color, painter.pixels_per_point(), mask)
}

pub(crate) fn prepare_at_scale(painter: &Painter, segments: &[Segment], color: Color32, ppp: f32, mask: Option<&mut GridMask>) -> Option<Prepared> {
    let target = painter.ctx().data(|data| data.get_temp::<Target>(target_id()))?;
    let clip = painter.clip_rect();
    // A segment is at most one pixel wide and can intersect at most two columns, apart from
    // floating-point rounding at a third boundary. Check before changing the grid mask.
    let max_floats = segments.len().saturating_mul(3 * (COLUMN + PART)).saturating_add(HEADER);
    if max_floats.saturating_mul(size_of::<f32>()) > target.buffer_limit {
        return None;
    }
    let packet = Packet::new(segments, clip, ppp, color, painter.opacity(), mask);
    Some(Prepared {
        callback: (packet.count > 0).then(|| Callback::new_paint_callback(clip, Coverage { target, packet, slot: AtomicUsize::new(0) })),
    })
}

struct Packet {
    values: Vec<f32>,
    count: u32,
}

impl Packet {
    fn new(segments: &[Segment], clip: Rect, ppp: f32, color: Color32, opacity: f32, mut mask: Option<&mut GridMask>) -> Self {
        let mut values = Vec::with_capacity(HEADER + segments.len() * COLUMN);
        let mut parts = Vec::with_capacity(segments.len() * 2 * PART);
        values.extend([0.0, 0.0, 0.0, opacity]);
        values.extend(color.to_array().map(f32::from));
        pixel_coverage::columns(segments, clip, ppp, |column| {
            values.extend([
                column.left,
                column.from as f32,
                column.to as f32,
                column.width,
                column.inner_from as f32,
                column.inner_to as f32,
                (parts.len() / PART) as f32,
                column.parts.len() as f32,
            ]);
            for part in column.parts {
                parts.extend([part.first.top, part.last.top, part.first.bottom, part.last.bottom, part.last.x - part.first.x]);
            }
            if let Some(mask) = &mut mask {
                let left = (column.left / ppp).max(clip.min.x);
                let right = ((column.left + 1.0) / ppp).min(clip.max.x);
                let lines = mask.lines_over_column(left, right);
                if left < right && !lines.is_empty() {
                    column.mask_rows(color, |from, to| {
                        let top = (from as f32 / ppp).max(clip.min.y);
                        let bottom = (to as f32 / ppp).min(clip.max.y);
                        if top < bottom {
                            mask.add_rows(lines.clone(), top, bottom);
                        }
                    });
                }
            }
        });
        let count = (values.len() - HEADER) / COLUMN;
        values[2] = values.len() as f32;
        values.extend(parts);
        Self { values, count: count as u32 }
    }

    fn byte_len(&self) -> usize {
        self.values.len() * size_of::<f32>()
    }
}

struct Coverage {
    target: Target,
    packet: Packet,
    slot: AtomicUsize,
}

impl CallbackTrait for Coverage {
    fn prepare(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: &ScreenDescriptor,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        let resources = resources.entry::<Resources>().or_insert_with(|| Resources::new(device, self.target.format));
        let index = resources.next;
        resources.next += 1;
        let bytes = self.packet.byte_len();
        if let Some(slot) = resources.slots.get_mut(index) {
            if slot.capacity < bytes {
                *slot = Slot::new(device, &resources.layout, bytes, self.target.buffer_limit);
            }
        } else {
            resources.slots.push(Slot::new(device, &resources.layout, bytes, self.target.buffer_limit));
        }
        let slot = &resources.slots[index];
        if let Some(mut staging) = std::num::NonZeroU64::new(bytes as u64).and_then(|size| queue.write_buffer_with(&slot.data, 0, size)) {
            let screen_size = screen.size_in_pixels.map(|size| size as f32);
            staging.slice(0..8).copy_from_slice(bytemuck::cast_slice(&screen_size));
            staging.slice(8..bytes).copy_from_slice(bytemuck::cast_slice(&self.packet.values[2..]));
            self.slot.store(index + 1, Ordering::Relaxed);
        } else {
            self.slot.store(0, Ordering::Relaxed);
        }
        Vec::new()
    }

    fn finish_prepare(
        &self,
        _: &wgpu::Device,
        _: &wgpu::Queue,
        _: &mut wgpu::CommandEncoder,
        resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        // The renderer prepares every callback before this phase. Each packet retains its
        // slot for painting, and the next frame can reuse the same buffers.
        if let Some(resources) = resources.get_mut::<Resources>() {
            resources.next = 0;
        }
        Vec::new()
    }

    fn paint(&self, info: PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, resources: &CallbackResources) {
        let Some(index) = self.slot.load(Ordering::Relaxed).checked_sub(1) else { return };
        let Some(resources) = resources.get::<Resources>() else { return };
        let Some(slot) = resources.slots.get(index) else { return };
        let [width, height] = info.screen_size_px.map(|size| size as f32);
        // Position in framebuffer coordinates. egui still clips to the clip's paint rectangle.
        pass.set_viewport(0.0, 0.0, width, height, 0.0, 1.0);
        pass.set_pipeline(&resources.pipeline);
        pass.set_bind_group(0, &slot.binding, &[]);
        pass.draw(0..6, 0..self.packet.count);
    }
}

struct Slot {
    data: wgpu::Buffer,
    binding: wgpu::BindGroup,
    capacity: usize,
}

impl Slot {
    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout, bytes: usize, limit: usize) -> Self {
        let capacity = bytes.next_power_of_two().min(limit);
        let data = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("SoundCraft waveform columns"),
            size: capacity as u64,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let binding = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SoundCraft waveform coverage"),
            layout,
            entries: &[wgpu::BindGroupEntry { binding: 0, resource: data.as_entire_binding() }],
        });
        Self { data, binding, capacity }
    }
}

struct Resources {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
    slots: Vec<Slot>,
    next: usize,
}

impl Resources {
    fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("SoundCraft waveform coverage"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("SoundCraft waveform coverage"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let shader = device.create_shader_module(wgpu::include_wgsl!("gpu_coverage.wgsl"));
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("SoundCraft waveform coverage"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vertex"), buffers: &[], compilation_options: Default::default() },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(if format.is_srgb() { "fragment_linear" } else { "fragment_gamma" }),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            multiview_mask: None,
            cache: None,
        });
        Self { layout, pipeline, slots: Vec::new(), next: 0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::waveform_appearance::pixel_coverage::Edge;
    use egui::pos2;

    #[test]
    fn analytical_grid_holes_match_the_cpu_reference() {
        let edge = |x, top, bottom| Edge { x, top, bottom };
        let segments = [
            Segment { first: edge(0.15, 8.3, 8.5), last: edge(1.15, 0.1, 0.34) },
            Segment { first: edge(1.15, 0.1, 0.34), last: edge(2.15, 13.0, 13.17) },
            Segment { first: edge(2.49, 2.4, 2.7), last: edge(2.77, 2.4, 2.7) },
            Segment { first: edge(3.51, 7.6, 10.2), last: edge(4.51, 8.4, 14.6) },
        ];
        let ppp = 2.0;
        let clip = Rect::from_min_max(pos2(0.25, 0.25), pos2(2.5, 7.75));
        let lines = [0.25, 0.5, 0.75, 1.0, 1.45, 1.79, 2.0, 2.25];
        let color = Color32::from_rgba_unmultiplied(150, 43, 201, 164);
        let mut cpu = GridMask::new(&lines, clip, 0.37);
        cpu.add(&pixel_coverage::mesh(&segments, clip, ppp, color), clip);
        cpu.finish();
        let mut gpu = GridMask::new(&lines, clip, 0.37);
        let _ = Packet::new(&segments, clip, ppp, color, 1.0, Some(&mut gpu));
        gpu.finish();
        assert!(lines.iter().any(|&x| !cpu.at(x).is_empty()));
        for x in lines {
            assert_eq!(gpu.at(x), cpu.at(x), "grid line at {x}");
        }
    }
}

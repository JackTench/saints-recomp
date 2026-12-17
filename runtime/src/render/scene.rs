//! Drawing a frame's captured commands (see [`crate::d3d::capture`]) into
//! the renderer's own colour target, the size of the game's front buffer.
//! The renderer then scales that to the window.
//!
//! One target stands in for all of the game's render targets, and its
//! front buffer, for now. That is enough while the game draws straight
//! into what it shows, as the intro movie does. Resolves, other targets and
//! depth come later. The target keeps its contents from frame to frame, as
//! the front buffer does, so a frame with no commands shows the last one
//! again.
//!
//! What each draw needs is prepared first, uploads included, then recorded
//! in order in one pass over the target. A draw that cannot be drawn yet
//! (for a texture format, a primitive type, vertices the capture does not
//! carry, ...) is skipped, and each reason is reported once.
//!
//! Each draw's vertices (one buffer a stream) and indices are uploaded with
//! it, as the capture copied them.

use std::collections::HashSet;
use std::io;

use ash::vk;

use super::frames::Frame;
use super::layout::{self, Layouts};
use super::memory::{Image, MemoryTypes};
use super::pipelines::{self, PipelineKey, Pipelines, TARGET_FORMAT};
use super::shaders::ShaderModules;
use super::swapchain::COLOR_RANGE;
use super::textures::{Copy, Textures};
use super::upload::Upload;
use super::vk_error;
use crate::d3d::capture::{Command, Draw};
use crate::d3d::device::{CONSTANT_REGISTERS, Registers};
use crate::d3d::shaders::{self, ShaderSet};
use crate::gpu::registers;

/// The front buffer's size when `VdSwap` gives none.
const DEFAULT_EXTENT: vk::Extent2D = vk::Extent2D {
    width: 1280,
    height: 720,
};

/// Bytes of a stage's float constants, and of the system constants (72
/// used, see xenos.hlsli's XeSystemConstants). Each is placed at a multiple
/// of [`CONSTANTS_ALIGN`], which no GPU's uniform buffer alignment exceeds.
const STAGE_CONSTANTS_SIZE: u64 = (CONSTANT_REGISTERS * 16) as u64;
const SYSTEM_CONSTANTS_SIZE: u64 = 256;
const CONSTANTS_ALIGN: u64 = 256;

/// Descriptor sets a pool holds: one a draw, and one a frame.
const SETS_PER_POOL: u32 = 256;

/// What one frame in flight draws with, used again when it comes round.
struct FrameResources {
    upload: Upload,
    /// Reset when the frame starts; more are made as a frame needs them.
    pools: Vec<vk::DescriptorPool>,
}

/// A command, ready to record.
enum Step {
    Clear { colour: [f32; 4], rect: vk::Rect2D },
    Draw(Prepared),
}

struct Prepared {
    pipeline: vk::Pipeline,
    textures: vk::DescriptorSet,
    /// Vertex, pixel and system constants' offsets in the upload buffer.
    constants: [u32; 3],
    /// Each binding's vertices' offset in the upload buffer.
    vertices: Vec<u64>,
    /// The indices' offset in the upload buffer, for indexed draws.
    indices: Option<(u64, vk::IndexType)>,
    /// Vertices, or indices for indexed draws.
    count: u32,
    viewport: vk::Viewport,
    blend_constants: [f32; 4],
}

/// How a frame went.
#[derive(Clone, Copy, Debug, Default)]
pub struct Drawn {
    pub draws: usize,
    pub skipped: usize,
}

pub struct Scene {
    types: MemoryTypes,
    target: Option<Image>,
    /// Whether the target has been drawn in. It is then left in the
    /// transfer-source layout, for the window to copy from.
    target_drawn: bool,
    textures: Textures,
    pipelines: Pipelines,
    frames: Vec<FrameResources>,
    /// Frames drawn, from 1.
    frame: u64,
    /// The reasons draws were skipped for, each reported once.
    skip_reasons: HashSet<String>,
}

impl Scene {
    pub fn new(
        device: &ash::Device,
        types: MemoryTypes,
        frames_in_flight: usize,
    ) -> io::Result<Scene> {
        let frames = (0..frames_in_flight)
            .map(|_| {
                Ok(FrameResources {
                    upload: Upload::new(device, &types)?,
                    pools: Vec::new(),
                })
            })
            .collect::<io::Result<_>>()?;
        Ok(Scene {
            types,
            target: None,
            target_drawn: false,
            textures: Textures::default(),
            pipelines: Pipelines::default(),
            frames,
            frame: 0,
            skip_reasons: HashSet::new(),
        })
    }

    /// How many pipelines have been built (or failed to).
    pub fn pipelines(&self) -> usize {
        self.pipelines.len()
    }

    /// Records `frame`'s commands into `commands` as frame in flight `slot`,
    /// drawing into the target, made the size of the frame's front buffer.
    /// Returns the target, left in the transfer-source layout, and how the
    /// frame went.
    ///
    /// # Safety
    /// `commands` must be recording, and the GPU must be done with the
    /// frame that last used `slot`.
    pub unsafe fn record(
        &mut self,
        device: &ash::Device,
        layouts: &Layouts,
        modules: &ShaderModules,
        commands: vk::CommandBuffer,
        slot: usize,
        frame: &Frame,
    ) -> io::Result<(&Image, Drawn)> {
        let capture = frame.capture.as_deref();
        let extent = vk::Extent2D {
            width: frame.width,
            height: frame.height,
        };
        self.frame += 1;
        self.textures.evict(device, self.frame);
        let extent = if extent.width == 0 || extent.height == 0 {
            DEFAULT_EXTENT
        } else {
            extent
        };
        if self.target.as_ref().is_none_or(|t| t.extent != extent) {
            self.make_target(device, extent)?;
        }

        let resources = &mut self.frames[slot];
        // SAFETY: as the caller promises, the GPU is done with this slot's
        // buffer and pools.
        unsafe {
            resources.upload.begin(device, &self.types)?;
            for &pool in &resources.pools {
                device
                    .reset_descriptor_pool(pool, vk::DescriptorPoolResetFlags::empty())
                    .map_err(vk_error("resetting a descriptor pool"))?;
            }
        }
        let mut pools = Pools {
            device,
            pools: &mut resources.pools,
            next: 0,
        };
        let constants = pools.allocate(layouts.sets[layout::CONSTANTS_SET as usize])?;
        write_constants_set(device, constants, resources.upload.buffer.buffer);

        let mut copies = Vec::new();
        let mut steps = Vec::new();
        let mut drawn = Drawn::default();
        for command in capture.map_or(&[][..], |c| &c.commands) {
            match command {
                Command::Clear(clear) => {
                    if clear.flags & 0xF != 0
                        && let Some(rect) = clear_rect(clear.rect, extent)
                    {
                        steps.push(Step::Clear {
                            colour: clear.colour,
                            rect,
                        });
                    }
                }
                Command::Draw(draw) => {
                    let mut context = DrawContext {
                        device,
                        layouts,
                        modules,
                        types: &self.types,
                        textures: &mut self.textures,
                        pipelines: &mut self.pipelines,
                        upload: &mut resources.upload,
                        pools: &mut pools,
                        copies: &mut copies,
                        frame: self.frame,
                        extent,
                    };
                    match context.prepare(draw)? {
                        Ok(prepared) => {
                            drawn.draws += 1;
                            steps.push(Step::Draw(prepared));
                        }
                        Err(reason) => {
                            drawn.skipped += 1;
                            if self.skip_reasons.insert(reason.clone()) {
                                eprintln!("warning: renderer: skipping draws with {reason}");
                            }
                        }
                    }
                }
            }
        }

        let target = self.target.as_ref().expect("made above");
        // SAFETY: recording, as the caller promises; everything recorded
        // lives until the GPU is done with the frame (the textures and
        // pipelines for many frames more, the upload buffer and pools until
        // this slot comes round).
        unsafe {
            record_copies(device, commands, resources.upload.buffer.buffer, &copies);
            record_steps(
                device,
                commands,
                layouts,
                target,
                self.target_drawn,
                constants,
                resources.upload.buffer.buffer,
                &steps,
            );
        }
        self.target_drawn = true;
        Ok((target, drawn))
    }

    fn make_target(&mut self, device: &ash::Device, extent: vk::Extent2D) -> io::Result<()> {
        if let Some(old) = self.target.take() {
            // The front buffer changes size rarely, if ever.
            // SAFETY: a plain wait; then nothing is using the old target.
            unsafe {
                device
                    .device_wait_idle()
                    .map_err(vk_error("waiting for the GPU"))?;
                old.destroy(device);
            }
        }
        let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
        self.target = Some(Image::new(
            device,
            &self.types,
            TARGET_FORMAT,
            extent,
            usage,
            vk::ComponentMapping::default(),
        )?);
        self.target_drawn = false;
        Ok(())
    }

    /// # Safety
    /// The GPU must be done with everything.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            self.pipelines.destroy(device);
            self.textures.destroy(device);
            if let Some(target) = self.target.take() {
                target.destroy(device);
            }
            for frame in &self.frames {
                frame.upload.destroy(device);
                for &pool in &frame.pools {
                    device.destroy_descriptor_pool(pool, None);
                }
            }
        }
    }
}

/// A frame in flight's descriptor pools, handing out sets.
struct Pools<'a> {
    device: &'a ash::Device,
    pools: &'a mut Vec<vk::DescriptorPool>,
    /// The first pool that may have room.
    next: usize,
}

impl Pools<'_> {
    fn allocate(&mut self, set_layout: vk::DescriptorSetLayout) -> io::Result<vk::DescriptorSet> {
        let layouts = [set_layout];
        loop {
            if self.next == self.pools.len() {
                self.pools.push(make_pool(self.device)?);
            }
            let info = vk::DescriptorSetAllocateInfo::default()
                .descriptor_pool(self.pools[self.next])
                .set_layouts(&layouts);
            // SAFETY: the pool is this frame's, which is not in use.
            match unsafe { self.device.allocate_descriptor_sets(&info) } {
                Ok(sets) => return Ok(sets[0]),
                Err(vk::Result::ERROR_OUT_OF_POOL_MEMORY | vk::Result::ERROR_FRAGMENTED_POOL) => {
                    self.next += 1;
                }
                Err(err) => return Err(vk_error("allocating a descriptor set")(err)),
            }
        }
    }
}

fn make_pool(device: &ash::Device) -> io::Result<vk::DescriptorPool> {
    let sizes = [
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC,
            descriptor_count: 3 * 4,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLED_IMAGE,
            descriptor_count: layout::FETCH_SLOTS * SETS_PER_POOL,
        },
        vk::DescriptorPoolSize {
            ty: vk::DescriptorType::SAMPLER,
            descriptor_count: 2 * layout::FETCH_SLOTS * SETS_PER_POOL,
        },
    ];
    let info = vk::DescriptorPoolCreateInfo::default()
        .max_sets(SETS_PER_POOL)
        .pool_sizes(&sizes);
    // SAFETY: a plain creation.
    unsafe { device.create_descriptor_pool(&info, None) }
        .map_err(vk_error("creating a descriptor pool"))
}

/// Points the frame's constants set at its upload buffer; each draw's
/// dynamic offsets then pick its own constants.
fn write_constants_set(device: &ash::Device, set: vk::DescriptorSet, buffer: vk::Buffer) {
    let ranges = [
        (layout::VERTEX_CONSTANTS, STAGE_CONSTANTS_SIZE),
        (layout::PIXEL_CONSTANTS, STAGE_CONSTANTS_SIZE),
        (layout::SYSTEM_CONSTANTS, SYSTEM_CONSTANTS_SIZE),
    ]
    .map(|(binding, range)| {
        (
            binding,
            [vk::DescriptorBufferInfo {
                buffer,
                offset: 0,
                range,
            }],
        )
    });
    let writes: Vec<_> = ranges
        .iter()
        .map(|(binding, info)| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(*binding)
                .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC)
                .buffer_info(info)
        })
        .collect();
    // SAFETY: the set was just allocated and is not in use.
    unsafe { device.update_descriptor_sets(&writes, &[]) };
}

/// The part of the target a clear's rect covers: all of it for none, or
/// None if the rect covers none of it.
fn clear_rect(rect: Option<[i32; 4]>, extent: vk::Extent2D) -> Option<vk::Rect2D> {
    let [left, top, right, bottom] = rect.unwrap_or([0, 0, i32::MAX, i32::MAX]);
    let clamp = |v: i32, max: u32| v.clamp(0, max as i32);
    let (left, right) = (clamp(left, extent.width), clamp(right, extent.width));
    let (top, bottom) = (clamp(top, extent.height), clamp(bottom, extent.height));
    (left < right && top < bottom).then(|| vk::Rect2D {
        offset: vk::Offset2D { x: left, y: top },
        extent: vk::Extent2D {
            width: (right - left) as u32,
            height: (bottom - top) as u32,
        },
    })
}

/// The Vulkan viewport for a draw on a target `extent` in size, and the
/// position fix-up's scale and offset (see xenos.hlsli).
fn viewport(registers: &Registers, extent: vk::Extent2D) -> (vk::Viewport, [f32; 4], [f32; 4]) {
    let float = |index| f32::from_bits(registers.get(index).unwrap_or(0));
    let (width, height) = (extent.width as f32, extent.height as f32);
    let transform = registers.get(registers::PA_CL_VTE_CNTL).unwrap_or(0) & 1 != 0;
    if !transform {
        // Positions in pixels of the target, y down.
        let viewport = vk::Viewport {
            x: 0.0,
            y: 0.0,
            width,
            height,
            min_depth: 0.0,
            max_depth: 1.0,
        };
        return (
            viewport,
            [2.0 / width, 2.0 / height, 0.0, 0.0],
            [-1.0, -1.0, 0.0, 0.0],
        );
    }
    // The guest maps clip space to pixels as offset + scale * position; the
    // Vulkan viewport has to have positive size, so a negative scale (y, in
    // D3D's) goes into the fix-up instead.
    let (x_scale, x_offset) = (
        float(registers::PA_CL_VPORT_XSCALE),
        float(registers::PA_CL_VPORT_XOFFSET),
    );
    let (y_scale, y_offset) = (
        float(registers::PA_CL_VPORT_YSCALE),
        float(registers::PA_CL_VPORT_YOFFSET),
    );
    let (z_scale, z_offset) = (
        float(registers::PA_CL_VPORT_ZSCALE),
        float(registers::PA_CL_VPORT_ZOFFSET),
    );
    let viewport = vk::Viewport {
        x: x_offset - x_scale.abs(),
        y: y_offset - y_scale.abs(),
        width: (2.0 * x_scale.abs()).max(1.0),
        height: (2.0 * y_scale.abs()).max(1.0),
        min_depth: z_offset.clamp(0.0, 1.0),
        max_depth: (z_offset + z_scale).clamp(0.0, 1.0),
    };
    let sign = |v: f32| if v < 0.0 { -1.0 } else { 1.0 };
    (viewport, [sign(x_scale), sign(y_scale), 0.0, 0.0], [0.0; 4])
}

/// The alpha test as xenos.hlsli's `xe_alpha_func` and `xe_alpha_ref` take
/// it: D3DCMPFUNC, which is the GPU's function plus one, or 0 for off.
fn alpha_test(registers: &Registers) -> (u32, f32) {
    let control = registers.get(registers::RB_COLORCONTROL).unwrap_or(0);
    let reference = f32::from_bits(registers.get(registers::RB_ALPHA_REF).unwrap_or(0));
    match control & 8 {
        0 => (0, reference),
        _ => ((control & 7) + 1, reference),
    }
}

/// What preparing a draw works with.
struct DrawContext<'a, 'p> {
    device: &'a ash::Device,
    layouts: &'a Layouts,
    modules: &'a ShaderModules,
    types: &'a MemoryTypes,
    textures: &'a mut Textures,
    pipelines: &'a mut Pipelines,
    upload: &'a mut Upload,
    pools: &'a mut Pools<'p>,
    copies: &'a mut Vec<Copy>,
    frame: u64,
    extent: vk::Extent2D,
}

impl DrawContext<'_, '_> {
    /// Everything `draw` needs, uploaded and made; or, inside, why it cannot
    /// be drawn.
    fn prepare(&mut self, draw: &Draw) -> io::Result<Result<Prepared, String>> {
        let library = shaders::library();
        let hash = |set: ShaderSet| match set {
            ShaderSet::Known(hash) if self.modules.get(hash).is_some() => Ok(hash),
            ShaderSet::None => Err("no shader set".to_owned()),
            other => Err(format!("a shader with no module ({})", other.describe())),
        };
        let shaders = match (hash(draw.vertex_shader), hash(draw.pixel_shader)) {
            (Ok(vertex), Ok(pixel)) => (vertex, pixel),
            (Err(reason), _) | (_, Err(reason)) => return Ok(Err(reason)),
        };
        let input = match &draw.input {
            Ok(input) => input,
            Err(reason) => return Ok(Err(reason.clone())),
        };
        let streams: Vec<_> = input.streams.iter().map(|s| (s.number, s.stride)).collect();
        let key = match PipelineKey::new(draw, library, shaders, &streams) {
            Ok(key) => key,
            Err(reason) => return Ok(Err(reason)),
        };
        for stream in key.streams() {
            let stride = input.streams.iter().find(|s| s.number == stream).map(|s| s.stride);
            if let Some(stride) = stride.filter(|&stride| stride == 0 || stride % 4 != 0) {
                return Ok(Err(format!("a vertex stride of {stride}")));
            }
        }
        let pipeline = match self
            .pipelines
            .get(self.device, self.layouts, self.modules, &key)
        {
            Ok(pipeline) => pipeline,
            Err(reason) => return Ok(Err(reason)),
        };
        let textures = match self.textures_set(draw, library, shaders)? {
            Ok(set) => set,
            Err(reason) => return Ok(Err(reason)),
        };
        let uploaded = self.upload_constants(draw).and_then(|constants| {
            let mut vertices = Vec::new();
            for number in key.streams() {
                let stream = input
                    .streams
                    .iter()
                    .find(|s| s.number == number)
                    .expect("the key's streams are the input's");
                let (offset, data) = self.upload.take(stream.data.len(), 16)?;
                data.copy_from_slice(&stream.data);
                pipelines::unswap_vertices(data, stream.stride, &draw.declaration, number);
                vertices.push(offset);
            }
            let indices = match &input.indices {
                Some(indices) => {
                    let (offset, data) = self.upload.take(indices.data.len(), 4)?;
                    data.copy_from_slice(&indices.data);
                    let kind = match indices.wide {
                        true => vk::IndexType::UINT32,
                        false => vk::IndexType::UINT16,
                    };
                    Some((offset, kind))
                }
                None => None,
            };
            Ok((constants, vertices, indices))
        });
        let (constants, vertices, indices) = match uploaded {
            Ok(uploaded) => uploaded,
            Err(reason) => return Ok(Err(reason)),
        };
        let (viewport, _, _) = viewport(&draw.registers, self.extent);
        let blend_constants = [0, 1, 2, 3]
            .map(|i| f32::from_bits(draw.registers.get(registers::RB_BLEND_RED + i).unwrap_or(0)));
        Ok(Ok(Prepared {
            pipeline,
            textures,
            constants,
            vertices,
            indices,
            count: draw.count,
            viewport,
            blend_constants,
        }))
    }

    /// The draw's textures set, with every texture and sampler its shaders
    /// use.
    fn textures_set(
        &mut self,
        draw: &Draw,
        library: &shaders::Library,
        shaders: (u64, u64),
    ) -> io::Result<Result<vk::DescriptorSet, String>> {
        let bindings = [shaders.0, shaders.1]
            .iter()
            .filter_map(|&hash| library.get(hash))
            .fold(0u128, |used, spirv| {
                used | spirv
                    .reflection
                    .bindings_in(layout::TEXTURES_SET, 3 * layout::FETCH_SLOTS)
            });
        let mut images = Vec::new();
        let mut samplers = Vec::new();
        for slot in 0..layout::FETCH_SLOTS {
            let words = &draw.fetch_constants[slot as usize];
            if bindings & (1 << slot) != 0 {
                match self.textures.view(
                    self.device,
                    self.types,
                    words,
                    self.frame,
                    self.upload,
                    self.copies,
                ) {
                    Ok(view) => images.push((slot, view)),
                    Err(reason) => return Ok(Err(reason)),
                }
            }
            for (base, point) in [(layout::SAMPLERS, false), (layout::POINT_SAMPLERS, true)] {
                if bindings & (1 << (base + slot)) != 0 {
                    match self.textures.sampler(self.device, words, point) {
                        Ok(sampler) => samplers.push((base + slot, sampler)),
                        Err(reason) => return Ok(Err(reason)),
                    }
                }
            }
        }
        let set = self
            .pools
            .allocate(self.layouts.sets[layout::TEXTURES_SET as usize])?;
        let image_infos: Vec<_> = images
            .iter()
            .map(|&(slot, view)| {
                (
                    slot,
                    [vk::DescriptorImageInfo {
                        sampler: vk::Sampler::null(),
                        image_view: view,
                        image_layout: vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                    }],
                )
            })
            .collect();
        let sampler_infos: Vec<_> = samplers
            .iter()
            .map(|&(binding, sampler)| {
                (
                    binding,
                    [vk::DescriptorImageInfo {
                        sampler,
                        image_view: vk::ImageView::null(),
                        image_layout: vk::ImageLayout::UNDEFINED,
                    }],
                )
            })
            .collect();
        let write = |binding, kind, info| {
            vk::WriteDescriptorSet::default()
                .dst_set(set)
                .dst_binding(binding)
                .descriptor_type(kind)
                .image_info(info)
        };
        let writes: Vec<_> = image_infos
            .iter()
            .map(|(slot, info)| write(*slot, vk::DescriptorType::SAMPLED_IMAGE, info))
            .chain(
                sampler_infos
                    .iter()
                    .map(|(binding, info)| write(*binding, vk::DescriptorType::SAMPLER, info)),
            )
            .collect();
        // SAFETY: the set was just allocated and is not in use.
        unsafe { self.device.update_descriptor_sets(&writes, &[]) };
        Ok(Ok(set))
    }

    /// Uploads the draw's float constants and system constants; returns
    /// their offsets.
    fn upload_constants(&mut self, draw: &Draw) -> Result<[u32; 3], String> {
        let mut offsets = [0; 3];
        for (offset, constants) in offsets
            .iter_mut()
            .zip([&draw.vertex_constants, &draw.pixel_constants])
        {
            let (at, data) = self
                .upload
                .take(STAGE_CONSTANTS_SIZE as usize, CONSTANTS_ALIGN)?;
            for (bytes, word) in data
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(constants.as_flattened())
            {
                *bytes = word.to_le_bytes();
            }
            *offset = at as u32;
        }
        let (at, data) = self
            .upload
            .take(SYSTEM_CONSTANTS_SIZE as usize, CONSTANTS_ALIGN)?;
        data.copy_from_slice(&system_constants(&draw.registers, self.extent));
        offsets[2] = at as u32;
        Ok(offsets)
    }
}

/// XeSystemConstants for a draw (see xenos.hlsli), padded to
/// [`SYSTEM_CONSTANTS_SIZE`]. The bool constants are left clear: where
/// Direct3D keeps them is not known yet.
fn system_constants(
    registers: &Registers,
    extent: vk::Extent2D,
) -> [u8; SYSTEM_CONSTANTS_SIZE as usize] {
    let mut data = [0; SYSTEM_CONSTANTS_SIZE as usize];
    let (_, scale, offset) = viewport(registers, extent);
    let (func, reference) = alpha_test(registers);
    let mut put = |at: usize, word: u32| data[at..at + 4].copy_from_slice(&word.to_le_bytes());
    for (i, (scale, offset)) in scale.iter().zip(offset).enumerate() {
        put(32 + i * 4, scale.to_bits());
        put(48 + i * 4, offset.to_bits());
    }
    put(64, func);
    put(68, reference.to_bits());
    data
}

/// Records the frame's texture uploads, between the barriers that order them
/// after earlier frames' reads and before this frame's.
///
/// # Safety
/// `commands` must be recording, outside rendering.
unsafe fn record_copies(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    buffer: vk::Buffer,
    copies: &[Copy],
) {
    if copies.is_empty() {
        return;
    }
    let shaders = vk::PipelineStageFlags2::VERTEX_SHADER | vk::PipelineStageFlags2::FRAGMENT_SHADER;
    let barrier = |image| {
        vk::ImageMemoryBarrier2::default()
            .image(image)
            .subresource_range(COLOR_RANGE)
    };
    // The whole image is written, so what it held can go.
    let to_copy: Vec<_> = copies
        .iter()
        .map(|copy| {
            barrier(copy.image)
                .src_stage_mask(shaders)
                .src_access_mask(vk::AccessFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        })
        .collect();
    let to_sample: Vec<_> = copies
        .iter()
        .map(|copy| {
            barrier(copy.image)
                .src_stage_mask(vk::PipelineStageFlags2::COPY)
                .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .dst_stage_mask(shaders)
                .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        })
        .collect();
    // SAFETY: as the caller promises.
    unsafe {
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&to_copy),
        );
        for copy in copies {
            device.cmd_copy_buffer_to_image(
                commands,
                buffer,
                copy.image,
                vk::ImageLayout::TRANSFER_DST_OPTIMAL,
                &[copy.region],
            );
        }
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&to_sample),
        );
    }
}

/// Records the frame's clears and draws into the target, leaving it in the
/// transfer-source layout.
///
/// # Safety
/// `commands` must be recording, outside rendering, and every handle in
/// `steps` must be alive.
#[allow(
    clippy::too_many_arguments,
    reason = "one call site, which has them all to hand"
)]
unsafe fn record_steps(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    layouts: &Layouts,
    target: &Image,
    drawn_before: bool,
    constants: vk::DescriptorSet,
    buffer: vk::Buffer,
    steps: &[Step],
) {
    let whole = vk::Rect2D {
        offset: vk::Offset2D::default(),
        extent: target.extent,
    };
    // After the last frame's copy to the window, keeping what it held; the
    // first time there is nothing to keep, and it is cleared to black.
    let to_attachment = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::BLIT)
        .src_access_mask(vk::AccessFlags2::NONE)
        .dst_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .dst_access_mask(
            vk::AccessFlags2::COLOR_ATTACHMENT_READ | vk::AccessFlags2::COLOR_ATTACHMENT_WRITE,
        )
        .old_layout(match drawn_before {
            true => vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            false => vk::ImageLayout::UNDEFINED,
        })
        .new_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .image(target.image)
        .subresource_range(COLOR_RANGE);
    let to_source = vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT)
        .src_access_mask(vk::AccessFlags2::COLOR_ATTACHMENT_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::BLIT)
        .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)
        .old_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
        .image(target.image)
        .subresource_range(COLOR_RANGE);
    let attachment = vk::RenderingAttachmentInfo::default()
        .image_view(target.view)
        .image_layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL)
        .load_op(match drawn_before {
            true => vk::AttachmentLoadOp::LOAD,
            false => vk::AttachmentLoadOp::CLEAR,
        })
        .store_op(vk::AttachmentStoreOp::STORE)
        .clear_value(vk::ClearValue {
            color: vk::ClearColorValue {
                float32: [0.0, 0.0, 0.0, 1.0],
            },
        });
    let rendering = vk::RenderingInfo::default()
        .render_area(whole)
        .layer_count(1)
        .color_attachments(std::slice::from_ref(&attachment));
    // SAFETY: as the caller promises.
    unsafe {
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&[to_attachment]),
        );
        device.cmd_begin_rendering(commands, &rendering);
        let mut bound = vk::Pipeline::null();
        for step in steps {
            match step {
                Step::Clear { colour, rect } => {
                    let clear = vk::ClearAttachment {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        color_attachment: 0,
                        clear_value: vk::ClearValue {
                            color: vk::ClearColorValue { float32: *colour },
                        },
                    };
                    let rect = vk::ClearRect {
                        rect: *rect,
                        base_array_layer: 0,
                        layer_count: 1,
                    };
                    device.cmd_clear_attachments(commands, &[clear], &[rect]);
                }
                Step::Draw(draw) => {
                    if draw.pipeline != bound {
                        device.cmd_bind_pipeline(
                            commands,
                            vk::PipelineBindPoint::GRAPHICS,
                            draw.pipeline,
                        );
                        bound = draw.pipeline;
                    }
                    device.cmd_bind_descriptor_sets(
                        commands,
                        vk::PipelineBindPoint::GRAPHICS,
                        layouts.pipeline,
                        0,
                        &[constants, draw.textures],
                        &draw.constants,
                    );
                    if !draw.vertices.is_empty() {
                        let buffers = vec![buffer; draw.vertices.len()];
                        device.cmd_bind_vertex_buffers(commands, 0, &buffers, &draw.vertices);
                    }
                    device.cmd_set_viewport(commands, 0, &[draw.viewport]);
                    device.cmd_set_scissor(commands, 0, &[whole]);
                    device.cmd_set_blend_constants(commands, &draw.blend_constants);
                    match draw.indices {
                        Some((offset, kind)) => {
                            device.cmd_bind_index_buffer(commands, buffer, offset, kind);
                            device.cmd_draw_indexed(commands, draw.count, 1, 0, 0, 0);
                        }
                        None => device.cmd_draw(commands, draw.count, 1, 0, 0),
                    }
                }
            }
        }
        device.cmd_end_rendering(commands);
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&[to_source]),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXTENT: vk::Extent2D = DEFAULT_EXTENT;

    #[test]
    fn screen_space_draws_cover_the_target() {
        // PA_CL_VTE_CNTL as the movie draws: no viewport transform.
        let registers = Registers::with(&[(registers::PA_CL_VTE_CNTL, 0x400)]);
        let (viewport, scale, offset) = viewport(&registers, EXTENT);
        assert_eq!((viewport.width, viewport.height), (1280.0, 720.0));
        // Pixel (1280, 720) goes to clip (1, 1), Vulkan's bottom right.
        assert_eq!(1280.0 * scale[0] + offset[0], 1.0);
        assert_eq!(720.0 * scale[1] + offset[1], 1.0);
        assert_eq!(offset[1], -1.0);
    }

    #[test]
    fn d3d_viewports_turn_upright() {
        // A full-screen D3D viewport: y scale negative, as D3D sets it.
        let registers = Registers::with(&[
            (registers::PA_CL_VTE_CNTL, 0x3F),
            (registers::PA_CL_VPORT_XSCALE, 640f32.to_bits()),
            (registers::PA_CL_VPORT_XOFFSET, 640f32.to_bits()),
            (registers::PA_CL_VPORT_YSCALE, (-360f32).to_bits()),
            (registers::PA_CL_VPORT_YOFFSET, 360f32.to_bits()),
            (registers::PA_CL_VPORT_ZSCALE, 1f32.to_bits()),
        ]);
        let (viewport, scale, offset) = viewport(&registers, EXTENT);
        assert_eq!(
            (viewport.x, viewport.y, viewport.width, viewport.height),
            (0.0, 0.0, 1280.0, 720.0)
        );
        assert_eq!((viewport.min_depth, viewport.max_depth), (0.0, 1.0));
        assert_eq!(
            (scale[0], scale[1], offset[0], offset[1]),
            (1.0, -1.0, 0.0, 0.0)
        );
    }

    #[test]
    fn the_movies_alpha_test_passes_opaque() {
        // RB_COLORCONTROL as the movie draws: on, greater-equal.
        let registers = Registers::with(&[(registers::RB_COLORCONTROL, 0x8700_000E)]);
        assert_eq!(alpha_test(&registers).0, 7);
        assert_eq!(alpha_test(&Registers::with(&[])).0, 0);
    }

    #[test]
    fn clear_rects_are_clamped() {
        let rect = |r| {
            clear_rect(r, EXTENT).map(|r| (r.offset.x, r.offset.y, r.extent.width, r.extent.height))
        };
        assert_eq!(rect(None), Some((0, 0, 1280, 720)));
        assert_eq!(rect(Some([-5, 10, 100, 2000])), Some((0, 10, 100, 710)));
        assert_eq!(rect(Some([100, 10, 100, 20])), None);
    }
}

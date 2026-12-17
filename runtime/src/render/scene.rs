//! Drawing a frame's captured commands (see [`crate::d3d::capture`]): its
//! clears and draws into the render targets they were made for, and its
//! resolves out of those into textures (see [`super::targets`]). The window
//! then shows the texture resolved into the front buffer.
//!
//! What each command needs is prepared first, uploads included, then
//! recorded in order: draws and clears into a render pass over their
//! colour and depth targets, started again whenever the targets change,
//! and resolves as copies between passes. A draw that cannot be drawn yet (for a texture
//! format, a primitive type, vertices the capture does not carry, ...) is
//! skipped, and each reason is reported once; so is a resolve.
//!
//! Each draw's vertices (one buffer a stream) and indices are uploaded with
//! it, as the capture copied them.

use std::collections::{HashMap, HashSet};
use std::io;

use ash::vk;

use super::frames::Frame;
use super::layout::{self, Layouts};
use super::memory::{DEPTH_FORMAT, Image, MemoryTypes, whole_range};
use super::pipelines::{self, PipelineKey, Pipelines};
use super::shaders::ShaderModules;
use super::swapchain::COLOR_RANGE;
use super::targets::{Surface, TargetKey, Targets};
use super::textures::{Copy, Textures};
use super::upload::Upload;
use super::vk_error;
use crate::d3d::capture::{Command, Draw, Resolve};
use crate::d3d::device::{BOOL_WORDS, CONSTANT_REGISTERS, Registers};
use crate::d3d::shaders::{self, ShaderSet};
use crate::gpu::registers;
use crate::gpu::texture::{self, TextureFetch};

/// Bytes of a stage's float constants, and of the system constants (72
/// used, see xenos.hlsli's XeSystemConstants). Each is placed at a multiple
/// of [`CONSTANTS_ALIGN`], which no GPU's uniform buffer alignment exceeds.
const STAGE_CONSTANTS_SIZE: u64 = (CONSTANT_REGISTERS * 16) as u64;
const SYSTEM_CONSTANTS_SIZE: u64 = 256;
const CONSTANTS_ALIGN: u64 = 256;

/// Descriptor sets a pool holds: one a draw, and one a frame.
const SETS_PER_POOL: u32 = 256;

/// RB_MODECONTROL's EDRAM mode for draws that write depth only.
const EDRAM_DEPTH_ONLY: u32 = 5;

/// `ClearF`'s flags: colour targets 0-3, depth, stencil.
const CLEAR_COLOUR: u32 = 0xF;
const CLEAR_DEPTH: u32 = 0x10;
const CLEAR_STENCIL: u32 = 0x20;

/// `Resolve`'s flags: the source (0-3 colour target, 4 depth), clearing the
/// colour target after, the depth and stencil, and clearing without
/// copying.
const RESOLVE_SOURCE: u32 = 7;
const RESOLVE_DEPTH: u32 = 4;
const RESOLVE_CLEAR_COLOUR: u32 = 0x100;
const RESOLVE_CLEAR_DEPTH: u32 = 0x200;
const RESOLVE_CLEAR_ONLY: u32 = 0x2000;

/// What one frame in flight draws with, used again when it comes round.
struct FrameResources {
    upload: Upload,
    /// Reset when the frame starts; more are made as a frame needs them.
    pools: Vec<vk::DescriptorPool>,
}

/// What a render pass draws into: colour target 0, and the depth target
/// (which every draw has).
#[derive(Clone, Copy, Debug)]
struct Pass {
    colour: Option<Surface>,
    depth: Option<Surface>,
}

impl Pass {
    /// What all its targets cover.
    fn extent(&self) -> vk::Extent2D {
        [self.colour, self.depth]
            .into_iter()
            .flatten()
            .map(|target| target.extent)
            .reduce(|a, b| vk::Extent2D {
                width: a.width.min(b.width),
                height: a.height.min(b.height),
            })
            .unwrap_or_default()
    }

    /// Its images, which say whether two passes are the same.
    fn images(&self) -> [Option<vk::Image>; 2] {
        [self.colour, self.depth].map(|target| target.map(|target| target.image))
    }
}

/// A command, ready to record.
enum Step {
    Clear {
        pass: Pass,
        clears: Vec<vk::ClearAttachment>,
        rect: vk::Rect2D,
    },
    Draw {
        pass: Pass,
        draw: Prepared,
    },
    /// A copy of `from` in `source` to `to` in `destination`: of colour, or
    /// of depth between depth images.
    Resolve {
        source: Surface,
        destination: Surface,
        from: vk::Rect2D,
        to: vk::Offset2D,
    },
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
    /// Front and back faces' stencil reference, compare and write masks.
    stencil: [[u32; 3]; 2],
}

/// How a frame went.
#[derive(Clone, Copy, Debug, Default)]
pub struct Drawn {
    pub draws: usize,
    pub skipped: usize,
}

pub struct Scene {
    types: MemoryTypes,
    targets: Targets,
    textures: Textures,
    pipelines: Pipelines,
    frames: Vec<FrameResources>,
    /// Frames drawn, from 1.
    frame: u64,
    /// The reasons commands were skipped for, each reported once.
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
            targets: Targets::default(),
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

    /// Records `frame`'s commands into `commands` as frame in flight `slot`.
    /// Returns the image resolved into the frame's front buffer, if there is
    /// one (in the general layout, its drawing done by the end of
    /// `commands`), and how the frame went.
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
    ) -> io::Result<(Option<&Image>, Drawn)> {
        let capture = frame.capture.as_deref();
        self.frame += 1;
        self.textures.evict(device, self.frame);
        // SAFETY: as the caller promises, the GPU is done with this slot's
        // buffer and pools; the targets wait for it before destroying
        // anything.
        unsafe {
            self.targets.begin_frame(device)?;
            let resources = &mut self.frames[slot];
            resources.upload.begin(device, &self.types)?;
            for &pool in &resources.pools {
                device
                    .reset_descriptor_pool(pool, vk::DescriptorPoolResetFlags::empty())
                    .map_err(vk_error("resetting a descriptor pool"))?;
            }
        }
        let resources = &mut self.frames[slot];
        let mut pools = Pools {
            device,
            pools: &mut resources.pools,
            next: 0,
        };
        let constants = pools.allocate(layouts.sets[layout::CONSTANTS_SET as usize])?;
        write_constants_set(device, constants, resources.upload.buffer.buffer);

        let commands_captured = capture.map_or(&[][..], |c| &c.commands);
        let needs = target_needs(commands_captured);
        let mut copies = Vec::new();
        let mut steps = Vec::new();
        let mut drawn = Drawn::default();
        let mut skipped = Vec::new();
        for command in commands_captured {
            match command {
                Command::Clear(clear) => {
                    let colour = (clear.flags & CLEAR_COLOUR != 0).then_some(clear.colour);
                    let depth = clear.flags & CLEAR_DEPTH != 0;
                    let stencil = clear.flags & CLEAR_STENCIL != 0;
                    let cleared = push_clear(
                        &mut self.targets,
                        &self.types,
                        device,
                        &clear.registers,
                        &needs,
                        Clearing {
                            colour,
                            depth: depth.then_some(clear.depth),
                            stencil: stencil.then_some(clear.stencil),
                            rect: clear.rect,
                        },
                        &mut steps,
                    )?;
                    if let Err(reason) = cleared {
                        skipped.push(format!("clears of {reason}"));
                    }
                }
                Command::Draw(draw) => {
                    let pass = draw_pass(&mut self.targets, &self.types, device, draw, &needs)?;
                    let prepared = match pass {
                        Err(reason) => Err(reason),
                        Ok(pass) => {
                            let mut context = DrawContext {
                                device,
                                layouts,
                                modules,
                                types: &self.types,
                                targets: &mut self.targets,
                                textures: &mut self.textures,
                                pipelines: &mut self.pipelines,
                                upload: &mut resources.upload,
                                pools: &mut pools,
                                copies: &mut copies,
                                frame: self.frame,
                                pass,
                            };
                            context
                                .prepare(draw)?
                                .map(|draw| Step::Draw { pass, draw })
                        }
                    };
                    match prepared {
                        Ok(step) => {
                            drawn.draws += 1;
                            steps.push(step);
                        }
                        Err(reason) => {
                            drawn.skipped += 1;
                            skipped.push(reason);
                        }
                    }
                }
                Command::Resolve(resolve) => {
                    let resolved = record_resolve(
                        &mut self.targets,
                        &self.types,
                        device,
                        resolve,
                        &needs,
                        &mut steps,
                    )?;
                    if let Err(reason) = resolved {
                        skipped.push(reason);
                    }
                }
            }
        }
        for reason in skipped {
            if self.skip_reasons.insert(reason.clone()) {
                eprintln!("warning: renderer: skipping {reason}");
            }
        }

        let fresh = self.targets.take_fresh();
        // SAFETY: recording, as the caller promises; everything recorded
        // lives until the GPU is done with the frame (the targets,
        // textures and pipelines for many frames more, the upload buffer and
        // pools until this slot comes round).
        unsafe {
            record_start(device, commands, &fresh);
            record_copies(device, commands, resources.upload.buffer.buffer, &copies);
            record_steps(
                device,
                commands,
                layouts,
                constants,
                resources.upload.buffer.buffer,
                &steps,
            );
        }
        Ok((self.targets.resolved(frame.front_buffer), drawn))
    }

    /// # Safety
    /// The GPU must be done with everything.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            self.pipelines.destroy(device);
            self.textures.destroy(device);
            self.targets.destroy(device);
            for frame in &self.frames {
                frame.upload.destroy(device);
                for &pool in &frame.pools {
                    device.destroy_descriptor_pool(pool, None);
                }
            }
        }
    }
}

/// The pass the registers set up: with colour target 0 if `colour`, and
/// the depth target; or why it cannot be drawn into.
fn pass_of(
    targets: &mut Targets,
    types: &MemoryTypes,
    device: &ash::Device,
    registers: &Registers,
    needs: &HashMap<TargetKey, vk::Extent2D>,
    colour: bool,
) -> io::Result<Result<Pass, String>> {
    let mut target = |key: TargetKey| targets.target(device, types, key, needs[&key]);
    let colour = match colour {
        false => None,
        true => match target(TargetKey::of(registers))? {
            Ok(target) => Some(target),
            Err(reason) => return Ok(Err(reason)),
        },
    };
    let depth = match target(TargetKey::depth_of(registers))? {
        Ok(target) => target,
        Err(reason) => return Ok(Err(reason)),
    };
    Ok(Ok(Pass {
        colour,
        depth: Some(depth),
    }))
}

/// The pass `draw` draws in (without colour when it draws only depth), or
/// why it cannot be drawn.
fn draw_pass(
    targets: &mut Targets,
    types: &MemoryTypes,
    device: &ash::Device,
    draw: &Draw,
    needs: &HashMap<TargetKey, vk::Extent2D>,
) -> io::Result<Result<Pass, String>> {
    let mode = draw.registers.get(registers::RB_MODECONTROL).unwrap_or(0) & 7;
    let colour = mode != EDRAM_DEPTH_ONLY;
    Ok(pass_of(targets, types, device, &draw.registers, needs, colour)?
        .map_err(|reason| format!("draws into {reason}")))
}

/// What a clear clears: colour target 0, depth and stencil to these
/// values, those it clears at all; over `rect`, or all of the targets.
struct Clearing {
    colour: Option<[f32; 4]>,
    depth: Option<f32>,
    stencil: Option<u32>,
    rect: Option<[i32; 4]>,
}

/// Adds a clear of the targets the registers set up to `steps`, or says
/// why it cannot.
fn push_clear(
    targets: &mut Targets,
    types: &MemoryTypes,
    device: &ash::Device,
    registers: &Registers,
    needs: &HashMap<TargetKey, vk::Extent2D>,
    clearing: Clearing,
    steps: &mut Vec<Step>,
) -> io::Result<Result<(), String>> {
    let mut clears = Vec::new();
    if let Some(colour) = clearing.colour {
        clears.push(vk::ClearAttachment {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            color_attachment: 0,
            clear_value: vk::ClearValue {
                color: vk::ClearColorValue { float32: colour },
            },
        });
    }
    let mut aspect_mask = vk::ImageAspectFlags::empty();
    if clearing.depth.is_some() {
        aspect_mask |= vk::ImageAspectFlags::DEPTH;
    }
    if clearing.stencil.is_some() {
        aspect_mask |= vk::ImageAspectFlags::STENCIL;
    }
    if !aspect_mask.is_empty() {
        clears.push(vk::ClearAttachment {
            aspect_mask,
            color_attachment: 0,
            clear_value: vk::ClearValue {
                depth_stencil: vk::ClearDepthStencilValue {
                    depth: clearing.depth.unwrap_or(0.0).clamp(0.0, 1.0),
                    stencil: clearing.stencil.unwrap_or(0) & 0xFF,
                },
            },
        });
    }
    if clears.is_empty() {
        return Ok(Ok(()));
    }
    let pass = match pass_of(targets, types, device, registers, needs, clearing.colour.is_some())? {
        Ok(pass) => pass,
        Err(reason) => return Ok(Err(reason)),
    };
    if let Some(rect) = clear_rect(clearing.rect, pass.extent()) {
        steps.push(Step::Clear { pass, clears, rect });
    }
    Ok(Ok(()))
}

/// Adds `resolve`'s copy and clear to `steps`, or says why it cannot.
fn record_resolve(
    targets: &mut Targets,
    types: &MemoryTypes,
    device: &ash::Device,
    resolve: &Resolve,
    needs: &HashMap<TargetKey, vk::Extent2D>,
    steps: &mut Vec<Step>,
) -> io::Result<Result<(), String>> {
    let texture = TextureFetch::decode(&resolve.texture);
    let rect = resolve_rect(resolve, &texture);
    let source = resolve.flags & RESOLVE_SOURCE;
    let copies = resolve.flags & RESOLVE_CLEAR_ONLY == 0;
    let mut result = Ok(());
    if copies {
        result = push_resolve_copy(targets, types, device, resolve, &texture, rect, needs, steps)?;
    }
    // The clears are of colour target 0 and the depth target, whichever the
    // source was.
    let clearing = Clearing {
        colour: (resolve.flags & RESOLVE_CLEAR_COLOUR != 0).then_some(resolve.colour),
        depth: (resolve.flags & RESOLVE_CLEAR_DEPTH != 0).then_some(resolve.depth),
        stencil: (resolve.flags & RESOLVE_CLEAR_DEPTH != 0).then_some(0),
        rect: Some(rect),
    };
    let cleared = push_clear(targets, types, device, &resolve.registers, needs, clearing, steps)?;
    if source != RESOLVE_DEPTH
        && let Err(reason) = cleared
    {
        result = result.and(Err(format!("resolves of {reason}")));
    }
    Ok(result)
}

/// Adds `resolve`'s copy to `steps`, or says why it cannot.
#[allow(
    clippy::too_many_arguments,
    reason = "one call site, which has them all to hand"
)]
fn push_resolve_copy(
    targets: &mut Targets,
    types: &MemoryTypes,
    device: &ash::Device,
    resolve: &Resolve,
    texture: &TextureFetch,
    rect: [i32; 4],
    needs: &HashMap<TargetKey, vk::Extent2D>,
    steps: &mut Vec<Step>,
) -> io::Result<Result<(), String>> {
    let source = resolve.flags & RESOLVE_SOURCE;
    let key = match source {
        RESOLVE_DEPTH => TargetKey::depth_of(&resolve.registers),
        0 => TargetKey::of(&resolve.registers),
        _ => return Ok(Err(format!("resolves of colour target {source}"))),
    };
    if resolve.level != 0 {
        return Ok(Err("resolves into mip levels".to_owned()));
    }
    let target = match targets.target(device, types, key, needs[&key])? {
        Ok(target) => target,
        Err(reason) => return Ok(Err(format!("resolves of {reason}"))),
    };
    let destination = match targets.resolve_into(device, types, texture)? {
        Ok(destination) => destination,
        Err(reason) => return Ok(Err(reason)),
    };
    // Depth only copies to depth; colour converts to any colour format.
    if (target.format == DEPTH_FORMAT) != (destination.format == DEPTH_FORMAT) {
        let what = match source {
            RESOLVE_DEPTH => "depth",
            _ => "colour",
        };
        return Ok(Err(format!(
            "resolves of {what} into texture format {:#04X}",
            texture.format
        )));
    }
    if let Some((from, to)) = copy_region(rect, resolve.point, target.extent, destination.extent) {
        steps.push(Step::Resolve {
            source: target,
            destination,
            from,
            to,
        });
    }
    Ok(Ok(()))
}

/// The rectangle of its source a resolve copies: its own, or the whole
/// texture's size from the corner.
fn resolve_rect(resolve: &Resolve, texture: &TextureFetch) -> [i32; 4] {
    resolve
        .rect
        .unwrap_or([0, 0, texture.width as i32, texture.height as i32])
}

/// Where a resolve of `rect` copies from and to, kept inside both images;
/// None if nothing is left.
fn copy_region(
    rect: [i32; 4],
    point: [i32; 2],
    source: vk::Extent2D,
    destination: vk::Extent2D,
) -> Option<(vk::Rect2D, vk::Offset2D)> {
    let from = clear_rect(Some(rect), source)?;
    let (x, y) = (point[0].max(0), point[1].max(0));
    let width = from.extent.width.min((destination.width as i32 - x).max(0) as u32);
    let height = from.extent.height.min((destination.height as i32 - y).max(0) as u32);
    (width > 0 && height > 0).then_some((
        vk::Rect2D {
            offset: from.offset,
            extent: vk::Extent2D { width, height },
        },
        vk::Offset2D { x, y },
    ))
}

/// How big each target the frame uses must be: at least its pitch wide,
/// and big enough for its viewports, clears and resolves.
fn target_needs(commands: &[Command]) -> HashMap<TargetKey, vk::Extent2D> {
    let mut needs: HashMap<TargetKey, vk::Extent2D> = HashMap::new();
    let mut need = |registers: &Registers, right: f32, bottom: f32| {
        for key in [TargetKey::of(registers), TargetKey::depth_of(registers)] {
            let extent = needs.entry(key).or_insert(vk::Extent2D {
                width: key.pitch(),
                height: 1,
            });
            extent.width = extent.width.max(right.ceil().clamp(0.0, 8192.0) as u32);
            extent.height = extent.height.max(bottom.ceil().clamp(0.0, 8192.0) as u32);
        }
    };
    for command in commands {
        match command {
            Command::Clear(clear) => {
                let [_, _, right, bottom] = clear.rect.unwrap_or_default();
                need(&clear.registers, right as f32, bottom as f32);
            }
            Command::Draw(draw) => {
                let (right, bottom) = viewport_corner(&draw.registers);
                need(&draw.registers, right, bottom);
            }
            Command::Resolve(resolve) => {
                let texture = TextureFetch::decode(&resolve.texture);
                let [_, _, right, bottom] = resolve_rect(resolve, &texture);
                need(&resolve.registers, right as f32, bottom as f32);
            }
        }
    }
    needs
}

/// The bottom right corner of a draw's viewport, in pixels; 0 for draws
/// in screen space, which say nothing of their target's size.
fn viewport_corner(registers: &Registers) -> (f32, f32) {
    let float = |index| f32::from_bits(registers.get(index).unwrap_or(0));
    if registers.get(registers::PA_CL_VTE_CNTL).unwrap_or(0) & 1 == 0 {
        return (0.0, 0.0);
    }
    (
        float(registers::PA_CL_VPORT_XOFFSET) + float(registers::PA_CL_VPORT_XSCALE).abs(),
        float(registers::PA_CL_VPORT_YOFFSET) + float(registers::PA_CL_VPORT_YSCALE).abs(),
    )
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
    targets: &'a mut Targets,
    textures: &'a mut Textures,
    pipelines: &'a mut Pipelines,
    upload: &'a mut Upload,
    pools: &'a mut Pools<'p>,
    copies: &'a mut Vec<Copy>,
    frame: u64,
    /// What the draw draws into.
    pass: Pass,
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
        // A draw that writes depth only needs no pixel shader, and often
        // has none.
        let pixel = match (draw.pixel_shader, self.pass.colour) {
            (ShaderSet::None, None) => Ok(None),
            (pixel, _) => hash(pixel).map(Some),
        };
        let shaders = match (hash(draw.vertex_shader), pixel) {
            (Ok(vertex), Ok(pixel)) => (vertex, pixel),
            (Err(reason), _) | (_, Err(reason)) => return Ok(Err(reason)),
        };
        let input = match &draw.input {
            Ok(input) => input,
            Err(reason) => return Ok(Err(reason.clone())),
        };
        let streams: Vec<_> = input.streams.iter().map(|s| (s.number, s.stride)).collect();
        let key = match PipelineKey::new(
            draw,
            library,
            shaders,
            &streams,
            self.pass.colour.map(|colour| colour.format),
        ) {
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
        let (viewport, _, _) = viewport(&draw.registers, self.pass.extent());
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
            stencil: pipelines::stencil_masks(&draw.registers),
        }))
    }

    /// The draw's textures set, with every texture and sampler its shaders
    /// use.
    fn textures_set(
        &mut self,
        draw: &Draw,
        library: &shaders::Library,
        shaders: (u64, Option<u64>),
    ) -> io::Result<Result<vk::DescriptorSet, String>> {
        let bindings = [Some(shaders.0), shaders.1]
            .into_iter()
            .flatten()
            .filter_map(|hash| library.get(hash))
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
                // A texture the game resolved into is read from the image
                // it was resolved into; its memory was never written.
                let fetch = TextureFetch::decode(words);
                let resolved = match fetch.kind == texture::TYPE_TEXTURE {
                    true => self.targets.resolved_view(self.device, &fetch),
                    false => Ok(None),
                };
                let view = match resolved {
                    Ok(Some(view)) => Ok((view, vk::ImageLayout::GENERAL)),
                    Ok(None) => self
                        .textures
                        .view(
                            self.device,
                            self.types,
                            words,
                            self.frame,
                            self.upload,
                            self.copies,
                        )
                        .map(|view| (view, vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)),
                    Err(reason) => Err(reason),
                };
                match view {
                    Ok((view, image_layout)) => images.push((slot, view, image_layout)),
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
            .map(|&(slot, view, image_layout)| {
                (
                    slot,
                    [vk::DescriptorImageInfo {
                        sampler: vk::Sampler::null(),
                        image_view: view,
                        image_layout,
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
        data.copy_from_slice(&system_constants(
            &draw.registers,
            &draw.bools,
            self.pass.extent(),
        ));
        offsets[2] = at as u32;
        Ok(offsets)
    }
}

/// XeSystemConstants for a draw (see xenos.hlsli), padded to
/// [`SYSTEM_CONSTANTS_SIZE`]: the bool constants `bools` (the GPU's 8 words,
/// in order), the position fix-up and the alpha test.
fn system_constants(
    registers: &Registers,
    bools: &[u32; BOOL_WORDS],
    extent: vk::Extent2D,
) -> [u8; SYSTEM_CONSTANTS_SIZE as usize] {
    let mut data = [0; SYSTEM_CONSTANTS_SIZE as usize];
    let (_, scale, offset) = viewport(registers, extent);
    let (func, reference) = alpha_test(registers);
    let mut put = |at: usize, word: u32| data[at..at + 4].copy_from_slice(&word.to_le_bytes());
    for (i, &word) in bools.iter().enumerate() {
        put(i * 4, word);
    }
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

/// A barrier between everything before it and everything after: between
/// passes, copies and frames, whose images all stay in the general layout.
///
/// # Safety
/// `commands` must be recording, outside rendering.
unsafe fn record_barrier(device: &ash::Device, commands: vk::CommandBuffer) {
    let barrier = vk::MemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE);
    // SAFETY: as the caller promises.
    unsafe {
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().memory_barriers(&[barrier]),
        );
    }
}

/// Starts the frame: after everything earlier frames did, and with the
/// targets and resolved images made since (`fresh`, with their formats) in
/// the general layout and cleared: colour to black, depth to the far plane
/// and stencil to 0.
///
/// # Safety
/// `commands` must be recording, outside rendering, and `fresh` must be
/// images nothing has used yet.
unsafe fn record_start(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    fresh: &[(vk::Image, vk::Format)],
) {
    let to_general: Vec<_> = fresh
        .iter()
        .map(|&(image, format)| {
            vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::NONE)
                .src_access_mask(vk::AccessFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::CLEAR)
                .dst_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
                .old_layout(vk::ImageLayout::UNDEFINED)
                .new_layout(vk::ImageLayout::GENERAL)
                .image(image)
                .subresource_range(whole_range(format))
        })
        .collect();
    let black = vk::ClearColorValue {
        float32: [0.0, 0.0, 0.0, 1.0],
    };
    let far = vk::ClearDepthStencilValue {
        depth: 1.0,
        stencil: 0,
    };
    // SAFETY: as the caller promises.
    unsafe {
        record_barrier(device, commands);
        if fresh.is_empty() {
            return;
        }
        device.cmd_pipeline_barrier2(
            commands,
            &vk::DependencyInfo::default().image_memory_barriers(&to_general),
        );
        for &(image, format) in fresh {
            let range = [whole_range(format)];
            match format == DEPTH_FORMAT {
                true => device.cmd_clear_depth_stencil_image(
                    commands,
                    image,
                    vk::ImageLayout::GENERAL,
                    &far,
                    &range,
                ),
                false => device.cmd_clear_color_image(
                    commands,
                    image,
                    vk::ImageLayout::GENERAL,
                    &black,
                    &range,
                ),
            }
        }
        record_barrier(device, commands);
    }
}

/// Starts rendering `pass`, ending the pass under way (`rendering`, its
/// images) first, unless it is the same. Returns whether it started one.
///
/// # Safety
/// `commands` must be recording, inside the pass `rendering` says, if any,
/// and the pass's images must be alive and in the general layout.
unsafe fn render_into(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    pass: &Pass,
    rendering: &mut Option<[Option<vk::Image>; 2]>,
) -> bool {
    if *rendering == Some(pass.images()) {
        return false;
    }
    let attachment = |target: &Surface| {
        vk::RenderingAttachmentInfo::default()
            .image_view(target.view)
            .image_layout(vk::ImageLayout::GENERAL)
            .load_op(vk::AttachmentLoadOp::LOAD)
            .store_op(vk::AttachmentStoreOp::STORE)
    };
    let colour: Vec<_> = pass.colour.iter().map(attachment).collect();
    let depth = pass.depth.as_ref().map(attachment);
    let mut rendering_info = vk::RenderingInfo::default()
        .render_area(whole(pass.extent()))
        .layer_count(1)
        .color_attachments(&colour);
    if let Some(depth) = &depth {
        rendering_info = rendering_info
            .depth_attachment(depth)
            .stencil_attachment(depth);
    }
    // SAFETY: as the caller promises.
    unsafe {
        if rendering.is_some() {
            device.cmd_end_rendering(commands);
        }
        record_barrier(device, commands);
        device.cmd_begin_rendering(commands, &rendering_info);
    }
    *rendering = Some(pass.images());
    true
}

/// Records the frame's steps: clears and draws in a render pass over their
/// targets, resolves as copies between passes. Ends after a barrier, so
/// that what follows (the copy to the window) sees it all.
///
/// # Safety
/// `commands` must be recording, outside rendering, every handle in `steps`
/// must be alive, and every image in the general layout.
unsafe fn record_steps(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    layouts: &Layouts,
    constants: vk::DescriptorSet,
    buffer: vk::Buffer,
    steps: &[Step],
) {
    // The images of the render pass under way.
    let mut rendering = None;
    let mut bound = vk::Pipeline::null();
    // SAFETY: as the caller promises.
    unsafe {
        for step in steps {
            match step {
                Step::Clear { pass, clears, rect } => {
                    render_into(device, commands, pass, &mut rendering);
                    let rect = vk::ClearRect {
                        rect: *rect,
                        base_array_layer: 0,
                        layer_count: 1,
                    };
                    device.cmd_clear_attachments(commands, clears, &[rect]);
                }
                Step::Draw { pass, draw } => {
                    if render_into(device, commands, pass, &mut rendering) {
                        bound = vk::Pipeline::null();
                    }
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
                    device.cmd_set_scissor(commands, 0, &[whole(pass.extent())]);
                    device.cmd_set_blend_constants(commands, &draw.blend_constants);
                    for (face, [reference, compare, write]) in [
                        (vk::StencilFaceFlags::FRONT, draw.stencil[0]),
                        (vk::StencilFaceFlags::BACK, draw.stencil[1]),
                    ] {
                        device.cmd_set_stencil_reference(commands, face, reference);
                        device.cmd_set_stencil_compare_mask(commands, face, compare);
                        device.cmd_set_stencil_write_mask(commands, face, write);
                    }
                    match draw.indices {
                        Some((offset, kind)) => {
                            device.cmd_bind_index_buffer(commands, buffer, offset, kind);
                            device.cmd_draw_indexed(commands, draw.count, 1, 0, 0, 0);
                        }
                        None => device.cmd_draw(commands, draw.count, 1, 0, 0),
                    }
                }
                Step::Resolve {
                    source,
                    destination,
                    from,
                    to,
                } => {
                    if rendering.take().is_some() {
                        device.cmd_end_rendering(commands);
                    }
                    record_barrier(device, commands);
                    record_resolve_copy(device, commands, source, destination, *from, *to);
                }
            }
        }
        if rendering.is_some() {
            device.cmd_end_rendering(commands);
        }
        record_barrier(device, commands);
    }
}

/// Records a resolve's copy of `from` in `source` to `to` in `destination`:
/// a copy of the depth between depth images, a blit (which converts the
/// format) between colour ones.
///
/// # Safety
/// `commands` must be recording, outside rendering, the images alive and in
/// the general layout, and the regions inside them.
unsafe fn record_resolve_copy(
    device: &ash::Device,
    commands: vk::CommandBuffer,
    source: &Surface,
    destination: &Surface,
    from: vk::Rect2D,
    to: vk::Offset2D,
) {
    let depth = source.format == DEPTH_FORMAT;
    let layers = vk::ImageSubresourceLayers {
        aspect_mask: match depth {
            true => vk::ImageAspectFlags::DEPTH,
            false => vk::ImageAspectFlags::COLOR,
        },
        mip_level: 0,
        base_array_layer: 0,
        layer_count: 1,
    };
    let corner = |x: i32, y: i32, z: i32| vk::Offset3D { x, y, z };
    // SAFETY: as the caller promises.
    unsafe {
        if depth {
            let region = vk::ImageCopy {
                src_subresource: layers,
                src_offset: corner(from.offset.x, from.offset.y, 0),
                dst_subresource: layers,
                dst_offset: corner(to.x, to.y, 0),
                extent: from.extent.into(),
            };
            device.cmd_copy_image(
                commands,
                source.image,
                vk::ImageLayout::GENERAL,
                destination.image,
                vk::ImageLayout::GENERAL,
                &[region],
            );
            return;
        }
        let (width, height) = (from.extent.width as i32, from.extent.height as i32);
        let region = vk::ImageBlit {
            src_subresource: layers,
            src_offsets: [
                corner(from.offset.x, from.offset.y, 0),
                corner(from.offset.x + width, from.offset.y + height, 1),
            ],
            dst_subresource: layers,
            dst_offsets: [
                corner(to.x, to.y, 0),
                corner(to.x + width, to.y + height, 1),
            ],
        };
        device.cmd_blit_image(
            commands,
            source.image,
            vk::ImageLayout::GENERAL,
            destination.image,
            vk::ImageLayout::GENERAL,
            &[region],
            vk::Filter::NEAREST,
        );
    }
}

/// All of a target of size `extent`.
fn whole(extent: vk::Extent2D) -> vk::Rect2D {
    vk::Rect2D {
        offset: vk::Offset2D::default(),
        extent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXTENT: vk::Extent2D = vk::Extent2D {
        width: 1280,
        height: 720,
    };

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

    #[test]
    fn bool_constants_go_where_the_shaders_read_them() {
        // Pixel bools 0 and 1 (constants 128 and 129), as the game sets
        // them, and vertex bool 33.
        let mut bools = [0; BOOL_WORDS];
        bools[4] = 0b11;
        bools[1] = 0b10;
        let data = system_constants(&Registers::with(&[]), &bools, vk::Extent2D::default());
        // xenos.hlsli's XE_BOOL(i): bit i % 32 of word i / 32, from byte 0.
        let bit = |i: usize| {
            let word = u32::from_le_bytes(data[i / 32 * 4..i / 32 * 4 + 4].try_into().unwrap());
            (word >> (i % 32)) & 1 != 0
        };
        assert!(bit(128) && bit(129) && bit(33));
        assert!(!bit(0) && !bit(130) && !bit(32));
    }
}

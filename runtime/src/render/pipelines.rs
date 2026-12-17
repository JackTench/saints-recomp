//! Graphics pipelines for captured draws: each shader pair with the fixed
//! function state the draw was made with, built the first time it is drawn
//! and kept. The fixed-function state is primitive type, vertex layout (one
//! binding a vertex stream the shader reads), blend, colour mask, culling,
//! depth test and stencil, and the target's format (none for draws that
//! write depth only). Every pipeline draws with a depth target.
//!
//! Viewport, scissor, blend constants and the stencil reference and masks
//! are dynamic state, set per draw.

use std::collections::HashMap;
use std::io;

use ash::vk;

use super::layout::Layouts;
use super::memory::DEPTH_FORMAT;
use super::shaders::ShaderModules;
use super::vk_error;
use crate::d3d::capture::Draw;
use crate::d3d::device::VertexElement;
use crate::d3d::shaders::Library;
use crate::gpu::registers;

/// The vertex input location of each (usage, usage index) a vertex shader
/// can read. It must match the translator's kInputLocations
/// (tools/shader-recomp/src/hlsl.cpp). Usages are D3DDECLUSAGE's.
const INPUT_LOCATIONS: [(u8, u8, u32); 13] = [
    (0, 0, 0),   // POSITION0
    (3, 0, 1),   // NORMAL0
    (5, 0, 2),   // TEXCOORD0
    (6, 0, 3),   // TANGENT0
    (5, 1, 4),   // TEXCOORD1
    (0, 1, 5),   // POSITION1
    (1, 0, 6),   // BLENDWEIGHT0
    (2, 0, 7),   // BLENDINDICES0
    (3, 1, 8),   // NORMAL1
    (5, 2, 9),   // TEXCOORD2
    (10, 0, 10), // COLOR0
    (6, 1, 11),  // TANGENT1
    (5, 3, 12),  // TEXCOORD3
];

fn input_location(element: &VertexElement) -> Option<u32> {
    INPUT_LOCATIONS
        .iter()
        .find(|&&(usage, index, _)| usage == element.usage && index == element.usage_index)
        .map(|&(_, _, location)| location)
}

/// A declaration element's type (`D3DDECLTYPE`): the GPU vertex format in
/// bits 0-5, signed in bit 8, integer (not normalised) in bit 9, and from
/// bit 10 the swizzle the fetch returns, 3 bits a component: 0-3 for x-w,
/// 4 for 0, 5 for 1. D3D writes these into the shader's fetches when it
/// binds a declaration; the shaders here keep the fetches as compiled, so
/// the Vulkan format does it instead.
mod decl_type {
    pub fn format(kind: u32) -> u32 {
        kind & 0x3F
    }
    pub fn signed(kind: u32) -> bool {
        kind & 0x100 != 0
    }
    pub fn integer(kind: u32) -> bool {
        kind & 0x200 != 0
    }
    /// The swizzle as letters, for messages and matching: "zyxw", "xy01".
    pub fn swizzle(kind: u32) -> String {
        (0..4)
            .map(|i| b"xyzw01??"[((kind >> (10 + 3 * i)) & 7) as usize] as char)
            .collect()
    }
}

/// The Vulkan format of a declaration element's type. The element's bytes
/// are swapped into host order first, as [`unswap_vertices`] does, which
/// puts the GPU's x first in each format here.
fn vertex_format(kind: u32) -> Result<vk::Format, String> {
    let swizzle = decl_type::swizzle(kind);
    let unsupported = || {
        format!(
            "vertex format {:#04X} with swizzle {swizzle}",
            decl_type::format(kind)
        )
    };
    let format = match decl_type::format(kind) {
        // 32-bit floats: Vulkan fills a missing y, z with 0 and w with 1,
        // which is what their swizzles ask for.
        0x24 if swizzle == "x001" => vk::Format::R32_SFLOAT,
        0x25 if swizzle == "xy01" => vk::Format::R32G32_SFLOAT,
        0x39 if swizzle == "xyz1" => vk::Format::R32G32B32_SFLOAT,
        0x26 if swizzle == "xyzw" => vk::Format::R32G32B32A32_SFLOAT,
        // 8_8_8_8, x in the low byte of the swapped word. D3DCOLOR is
        // unsigned, normalised and zyxw, which is BGRA.
        0x06 => match (
            swizzle.as_str(),
            decl_type::signed(kind),
            decl_type::integer(kind),
        ) {
            ("xyzw", false, false) => vk::Format::R8G8B8A8_UNORM,
            ("xyzw", true, false) => vk::Format::R8G8B8A8_SNORM,
            ("xyzw", false, true) => vk::Format::R8G8B8A8_USCALED,
            ("xyzw", true, true) => vk::Format::R8G8B8A8_SSCALED,
            ("zyxw", false, false) => vk::Format::B8G8R8A8_UNORM,
            _ => return Err(unsupported()),
        },
        // 2_10_10_10, x in the low bits of the swapped word (DEC4N and its
        // kin).
        0x07 if swizzle == "xyzw" => match (decl_type::signed(kind), decl_type::integer(kind)) {
            (false, false) => vk::Format::A2B10G10R10_UNORM_PACK32,
            (true, false) => vk::Format::A2B10G10R10_SNORM_PACK32,
            (false, true) => vk::Format::A2B10G10R10_USCALED_PACK32,
            (true, true) => vk::Format::A2B10G10R10_SSCALED_PACK32,
        },
        // 16_16 and 16_16_16_16 (SHORT2, USHORT4N, ...), and their float
        // kin.
        0x19 if swizzle == "xy01" => match (decl_type::signed(kind), decl_type::integer(kind)) {
            (false, false) => vk::Format::R16G16_UNORM,
            (true, false) => vk::Format::R16G16_SNORM,
            (false, true) => vk::Format::R16G16_USCALED,
            (true, true) => vk::Format::R16G16_SSCALED,
        },
        0x1A if swizzle == "xyzw" => match (decl_type::signed(kind), decl_type::integer(kind)) {
            (false, false) => vk::Format::R16G16B16A16_UNORM,
            (true, false) => vk::Format::R16G16B16A16_SNORM,
            (false, true) => vk::Format::R16G16B16A16_USCALED,
            (true, true) => vk::Format::R16G16B16A16_SSCALED,
        },
        0x1F if swizzle == "xy01" => vk::Format::R16G16_SFLOAT,
        0x20 if swizzle == "xyzw" => vk::Format::R16G16B16A16_SFLOAT,
        _ => return Err(unsupported()),
    };
    Ok(format)
}

/// An element of GPU vertex format `format`: its bytes, and the unit they
/// are swapped in. With the 8-in-32 endianness vertex buffers have, the GPU
/// swaps each 32-bit word, then reads 16-bit components x from the high
/// half; swapping each 16-bit component on its own comes out the same, with
/// x first, as Vulkan reads it.
fn element_layout(format: u32) -> Option<(usize, usize)> {
    match format {
        0x06 | 0x07 | 0x10 | 0x11 | 0x21 | 0x24 => Some((4, 4)),
        0x19 | 0x1F => Some((4, 2)),
        0x1A | 0x20 => Some((8, 2)),
        0x22 | 0x25 => Some((8, 4)),
        0x23 | 0x26 => Some((16, 4)),
        0x39 => Some((12, 4)),
        _ => None,
    }
}

/// Swaps stream `stream`'s vertices, `stride` bytes apart and as the game
/// wrote them, into host order: each element of the stream as its format
/// needs. Bytes no element covers are left as they are.
pub fn unswap_vertices(data: &mut [u8], stride: u32, declaration: &[VertexElement], stream: u16) {
    let stride = stride as usize;
    let layouts: Vec<_> = declaration
        .iter()
        .filter(|element| element.stream == stream)
        .filter_map(|element| {
            let (size, unit) = element_layout(decl_type::format(element.kind))?;
            let offset = usize::from(element.offset);
            (offset + size <= stride).then_some((offset, size, unit))
        })
        .collect();
    if stride == 0 {
        return;
    }
    for vertex in data.chunks_exact_mut(stride) {
        for &(offset, size, unit) in &layouts {
            for chunk in vertex[offset..offset + size].chunks_exact_mut(unit) {
                chunk.reverse();
            }
        }
    }
}

/// The GPU's primitive types that map to Vulkan's. Points are left out:
/// their size would need writing from the shader.
fn topology(primitive: u32) -> Option<vk::PrimitiveTopology> {
    match primitive {
        2 => Some(vk::PrimitiveTopology::LINE_LIST),
        3 => Some(vk::PrimitiveTopology::LINE_STRIP),
        4 => Some(vk::PrimitiveTopology::TRIANGLE_LIST),
        5 => Some(vk::PrimitiveTopology::TRIANGLE_FAN),
        6 => Some(vk::PrimitiveTopology::TRIANGLE_STRIP),
        _ => None,
    }
}

fn blend_factor(factor: u32) -> vk::BlendFactor {
    use vk::BlendFactor as F;
    match factor {
        0 => F::ZERO,
        4 => F::SRC_COLOR,
        5 => F::ONE_MINUS_SRC_COLOR,
        6 => F::SRC_ALPHA,
        7 => F::ONE_MINUS_SRC_ALPHA,
        8 => F::DST_COLOR,
        9 => F::ONE_MINUS_DST_COLOR,
        10 => F::DST_ALPHA,
        11 => F::ONE_MINUS_DST_ALPHA,
        12 => F::CONSTANT_COLOR,
        13 => F::ONE_MINUS_CONSTANT_COLOR,
        14 => F::CONSTANT_ALPHA,
        15 => F::ONE_MINUS_CONSTANT_ALPHA,
        16 => F::SRC_ALPHA_SATURATE,
        _ => F::ONE,
    }
}

fn blend_op(op: u32) -> vk::BlendOp {
    match op {
        1 => vk::BlendOp::SUBTRACT,
        2 => vk::BlendOp::MIN,
        3 => vk::BlendOp::MAX,
        4 => vk::BlendOp::REVERSE_SUBTRACT,
        _ => vk::BlendOp::ADD,
    }
}

/// Colour target 0's blend, from RB_BLENDCONTROL0, and its write mask.
fn blend_attachment(control: u32, mask: u32) -> vk::PipelineColorBlendAttachmentState {
    let (src, op, dst) = (control & 0x1F, (control >> 5) & 7, (control >> 8) & 0x1F);
    let alpha = control >> 16;
    let (alpha_src, alpha_op, alpha_dst) = (alpha & 0x1F, (alpha >> 5) & 7, (alpha >> 8) & 0x1F);
    // One times the source plus zero times the target is no blend at all.
    let replaces = |src, op, dst| src == 1 && op == 0 && dst == 0;
    vk::PipelineColorBlendAttachmentState::default()
        .blend_enable(!(replaces(src, op, dst) && replaces(alpha_src, alpha_op, alpha_dst)))
        .src_color_blend_factor(blend_factor(src))
        .color_blend_op(blend_op(op))
        .dst_color_blend_factor(blend_factor(dst))
        .src_alpha_blend_factor(blend_factor(alpha_src))
        .alpha_blend_op(blend_op(alpha_op))
        .dst_alpha_blend_factor(blend_factor(alpha_dst))
        .color_write_mask(vk::ColorComponentFlags::from_raw(mask & 0xF))
}

/// Everything a pipeline is built from.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PipelineKey {
    vertex_shader: u64,
    /// None when only depth is drawn, without a pixel shader.
    pixel_shader: Option<u64>,
    topology: vk::PrimitiveTopology,
    /// One a binding: the stream it reads, and its stride.
    bindings: Vec<(u16, u32)>,
    /// Location, binding, format, offset.
    attributes: Vec<(u32, u32, vk::Format, u32)>,
    blend: u32,
    colour_mask: u32,
    /// PA_SU_SC_MODE_CNTL's cull and front-face bits.
    cull: u32,
    /// RB_DEPTHCONTROL, with what it leaves unused cleared.
    depth: u32,
    /// The colour target's format; None when only depth is drawn.
    target: Option<vk::Format>,
}

impl PipelineKey {
    /// The key for `draw`, with these shaders, whose vertex streams are
    /// `streams` (number, stride), into a target of format `target` (None
    /// for depth only); or why it cannot be drawn.
    pub fn new(
        draw: &Draw,
        library: &Library,
        shaders: (u64, Option<u64>),
        streams: &[(u16, u32)],
        target: Option<vk::Format>,
    ) -> Result<PipelineKey, String> {
        let topology =
            topology(draw.primitive).ok_or_else(|| format!("primitive type {}", draw.primitive))?;
        let reads = library
            .get(shaders.0)
            .map_or(0, |spirv| spirv.reflection.input_locations);
        let mut bindings: Vec<(u16, u32)> = Vec::new();
        let mut attributes = Vec::new();
        for element in &draw.declaration {
            let Some(location) = input_location(element) else {
                continue;
            };
            if reads & (1 << location) == 0
                || attributes.iter().any(|a: &(u32, _, _, _)| a.0 == location)
            {
                continue;
            }
            let format = vertex_format(element.kind)?;
            let binding = match bindings.iter().position(|b| b.0 == element.stream) {
                Some(binding) => binding,
                None => {
                    let Some(&(_, stride)) = streams.iter().find(|s| s.0 == element.stream) else {
                        return Err(format!("vertex stream {} with no vertices", element.stream));
                    };
                    bindings.push((element.stream, stride));
                    bindings.len() - 1
                }
            };
            attributes.push((location, binding as u32, format, u32::from(element.offset)));
        }
        let provided = attributes.iter().fold(0u64, |mask, a| mask | 1 << a.0);
        if reads & !provided != 0 {
            return Err(format!(
                "a vertex shader reading inputs the declaration lacks (locations {:#X})",
                reads & !provided
            ));
        }
        let register = |index| draw.registers.get(index).unwrap_or(0);
        Ok(PipelineKey {
            vertex_shader: shaders.0,
            pixel_shader: shaders.1,
            topology,
            bindings,
            attributes,
            blend: register(registers::RB_BLENDCONTROL0),
            colour_mask: register(registers::RB_COLOR_MASK) & 0xF,
            cull: register(registers::PA_SU_SC_MODE_CNTL) & 7,
            depth: depth_control(register(registers::RB_DEPTHCONTROL)),
            target,
        })
    }

    /// The streams the pipeline's bindings read, in binding order.
    pub fn streams(&self) -> impl Iterator<Item = u16> + '_ {
        self.bindings.iter().map(|&(stream, _)| stream)
    }
}

#[derive(Default)]
pub struct Pipelines {
    /// Null for a key whose pipeline failed to build, which is not tried
    /// again.
    pipelines: HashMap<PipelineKey, vk::Pipeline>,
}

impl Pipelines {
    /// The pipeline for `key`, built the first time.
    pub fn get(
        &mut self,
        device: &ash::Device,
        layouts: &Layouts,
        modules: &ShaderModules,
        key: &PipelineKey,
    ) -> Result<vk::Pipeline, String> {
        if let Some(&pipeline) = self.pipelines.get(key) {
            return match pipeline == vk::Pipeline::null() {
                true => Err("a pipeline that failed to build".to_owned()),
                false => Ok(pipeline),
            };
        }
        let built = build(device, layouts, modules, key);
        self.pipelines.insert(
            key.clone(),
            *built.as_ref().unwrap_or(&vk::Pipeline::null()),
        );
        built.map_err(|err| {
            eprintln!("warning: vulkan: {err}");
            "a pipeline that failed to build".to_owned()
        })
    }

    pub fn len(&self) -> usize {
        self.pipelines.len()
    }

    /// # Safety
    /// The GPU must be done with every pipeline.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        for (_, pipeline) in self.pipelines.drain() {
            // SAFETY: as the caller promises; destroying null does nothing.
            unsafe { device.destroy_pipeline(pipeline, None) };
        }
    }
}

/// RB_DEPTHCONTROL with the fields that do nothing cleared, so that draws
/// differing only in them share a pipeline: the depth function and write
/// with the test off, the stencil with it off, and the back faces' stencil
/// when they share the front faces'.
fn depth_control(control: u32) -> u32 {
    let mut control = control & !(1 << 3);
    if control & 2 == 0 {
        control &= !(0x74);
    }
    if control & 1 == 0 {
        control &= 0xFF & !(1 << 7);
    } else if control & (1 << 7) == 0 {
        control &= 0x000F_FFFF;
    }
    control
}

/// The depth and stencil state RB_DEPTHCONTROL `control` sets up.
fn depth_stencil_state(control: u32) -> vk::PipelineDepthStencilStateCreateInfo<'static> {
    let field = |shift: u32| (control >> shift) & 7;
    let face = |shift: u32| {
        vk::StencilOpState::default()
            .compare_op(vk::CompareOp::from_raw(field(shift) as i32))
            .fail_op(vk::StencilOp::from_raw(field(shift + 3) as i32))
            .pass_op(vk::StencilOp::from_raw(field(shift + 6) as i32))
            .depth_fail_op(vk::StencilOp::from_raw(field(shift + 9) as i32))
    };
    let front = face(8);
    let back = match control & (1 << 7) {
        0 => front,
        _ => face(20),
    };
    vk::PipelineDepthStencilStateCreateInfo::default()
        .depth_test_enable(control & 2 != 0)
        .depth_write_enable(control & 4 != 0)
        .depth_compare_op(vk::CompareOp::from_raw(field(4) as i32))
        .stencil_test_enable(control & 1 != 0)
        .front(front)
        .back(back)
}

/// The stencil reference, compare mask and write mask a draw sets for its
/// front faces and its back ones, as dynamic state.
pub fn stencil_masks(registers: &crate::d3d::device::Registers) -> [[u32; 3]; 2] {
    let split = |value: u32| [value & 0xFF, (value >> 8) & 0xFF, (value >> 16) & 0xFF];
    let front = split(registers.get(registers::RB_STENCILREFMASK).unwrap_or(0));
    let control = registers.get(registers::RB_DEPTHCONTROL).unwrap_or(0);
    let back = match control & (1 << 7) {
        0 => front,
        _ => split(registers.get(registers::RB_STENCILREFMASK_BF).unwrap_or(0)),
    };
    [front, back]
}

fn build(
    device: &ash::Device,
    layouts: &Layouts,
    modules: &ShaderModules,
    key: &PipelineKey,
) -> io::Result<vk::Pipeline> {
    let module = |hash| {
        modules
            .get(hash)
            .ok_or_else(|| io::Error::other(format!("no module for shader {hash:016x}")))
    };
    let mut stages = vec![
        vk::PipelineShaderStageCreateInfo::default()
            .stage(vk::ShaderStageFlags::VERTEX)
            .module(module(key.vertex_shader)?)
            .name(c"main"),
    ];
    if let Some(pixel_shader) = key.pixel_shader {
        stages.push(
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(module(pixel_shader)?)
                .name(c"main"),
        );
    }
    let bindings: Vec<_> = key
        .bindings
        .iter()
        .enumerate()
        .map(|(binding, &(_, stride))| {
            vk::VertexInputBindingDescription::default()
                .binding(binding as u32)
                .stride(stride)
                .input_rate(vk::VertexInputRate::VERTEX)
        })
        .collect();
    let attributes: Vec<_> = key
        .attributes
        .iter()
        .map(|&(location, binding, format, offset)| {
            vk::VertexInputAttributeDescription::default()
                .location(location)
                .binding(binding)
                .format(format)
                .offset(offset)
        })
        .collect();
    let vertex_input = vk::PipelineVertexInputStateCreateInfo::default()
        .vertex_binding_descriptions(&bindings)
        .vertex_attribute_descriptions(&attributes);
    let input_assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(key.topology);
    let viewport = vk::PipelineViewportStateCreateInfo::default()
        .viewport_count(1)
        .scissor_count(1);
    let mut cull = vk::CullModeFlags::NONE;
    if key.cull & 1 != 0 {
        cull |= vk::CullModeFlags::FRONT;
    }
    if key.cull & 2 != 0 {
        cull |= vk::CullModeFlags::BACK;
    }
    // The picture comes out upright (see xenos.hlsli's position fix-up), so
    // the GPU's winding carries over. Not yet checked against a culled draw.
    let front_face = match key.cull & 4 {
        0 => vk::FrontFace::COUNTER_CLOCKWISE,
        _ => vk::FrontFace::CLOCKWISE,
    };
    let rasterization = vk::PipelineRasterizationStateCreateInfo::default()
        .polygon_mode(vk::PolygonMode::FILL)
        .cull_mode(cull)
        .front_face(front_face)
        .line_width(1.0);
    let multisample = vk::PipelineMultisampleStateCreateInfo::default()
        .rasterization_samples(vk::SampleCountFlags::TYPE_1);
    let blend_attachments = [blend_attachment(key.blend, key.colour_mask)];
    let blend_attachments = match key.target {
        Some(_) => &blend_attachments[..],
        None => &[],
    };
    let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(blend_attachments);
    let depth_stencil = depth_stencil_state(key.depth);
    let dynamic_states = [
        vk::DynamicState::VIEWPORT,
        vk::DynamicState::SCISSOR,
        vk::DynamicState::BLEND_CONSTANTS,
        vk::DynamicState::STENCIL_REFERENCE,
        vk::DynamicState::STENCIL_COMPARE_MASK,
        vk::DynamicState::STENCIL_WRITE_MASK,
    ];
    let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&dynamic_states);
    let formats: Vec<_> = key.target.into_iter().collect();
    let mut rendering = vk::PipelineRenderingCreateInfo::default()
        .color_attachment_formats(&formats)
        .depth_attachment_format(DEPTH_FORMAT)
        .stencil_attachment_format(DEPTH_FORMAT);
    let info = vk::GraphicsPipelineCreateInfo::default()
        .stages(&stages)
        .vertex_input_state(&vertex_input)
        .input_assembly_state(&input_assembly)
        .viewport_state(&viewport)
        .rasterization_state(&rasterization)
        .multisample_state(&multisample)
        .color_blend_state(&blend)
        .depth_stencil_state(&depth_stencil)
        .dynamic_state(&dynamic)
        .layout(layouts.pipeline)
        .push_next(&mut rendering);
    // SAFETY: everything `info` points to lives until the call returns, and
    // the modules and layout are the device's.
    let pipelines =
        unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) };
    match pipelines {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((_, err)) => Err(vk_error("building a pipeline")(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_movies_vertices_find_their_locations() {
        // XYZ | TEX1, as SetFVF declares it.
        let element = |offset, kind, usage| VertexElement {
            stream: 0,
            offset,
            kind,
            method: 0,
            usage,
            usage_index: 0,
        };
        let position = element(0, 0x002A_23B9, 0);
        let uv = element(12, 0x002C_23A5, 5);
        assert_eq!(input_location(&position), Some(0));
        assert_eq!(input_location(&uv), Some(2));
        assert_eq!(
            vertex_format(position.kind),
            Ok(vk::Format::R32G32B32_SFLOAT)
        );
        assert_eq!(vertex_format(uv.kind), Ok(vk::Format::R32G32_SFLOAT));
    }

    #[test]
    fn the_menus_vertex_types_map_to_vulkan_formats() {
        // POSITION0, COLOR0, TEXCOORD0 of the 2D shaders' declaration.
        const FLOAT4: u32 = 0x001A_23A6;
        const D3DCOLOR: u32 = 0x0018_2886;
        const UBYTE4N: u32 = 0x001A_2086;
        assert_eq!(decl_type::swizzle(D3DCOLOR), "zyxw");
        assert_eq!(vertex_format(FLOAT4), Ok(vk::Format::R32G32B32A32_SFLOAT));
        assert_eq!(vertex_format(D3DCOLOR), Ok(vk::Format::B8G8R8A8_UNORM));
        assert_eq!(vertex_format(UBYTE4N), Ok(vk::Format::R8G8B8A8_UNORM));
        // A float with an odd swizzle is not taken for a plain one.
        let swapped = (FLOAT4 & !(0xFFF << 10)) | (0b011_000_001_010 << 10);
        assert!(vertex_format(swapped).is_err());
    }

    #[test]
    fn the_worlds_vertex_types_map_to_vulkan_formats() {
        // As the character select screen's declarations have them.
        const SHORT2: u32 = 0x002C_2359;
        const SHORT4: u32 = 0x001A_235A;
        const DEC4N: u32 = 0x001A_2187;
        const UBYTE4: u32 = 0x001A_2286;
        assert_eq!(vertex_format(SHORT2), Ok(vk::Format::R16G16_SSCALED));
        assert_eq!(vertex_format(SHORT4), Ok(vk::Format::R16G16B16A16_SSCALED));
        assert_eq!(vertex_format(DEC4N), Ok(vk::Format::A2B10G10R10_SNORM_PACK32));
        assert_eq!(vertex_format(UBYTE4), Ok(vk::Format::R8G8B8A8_USCALED));
    }

    #[test]
    fn vertices_are_swapped_element_by_element() {
        let element = |stream, offset, kind| VertexElement {
            stream,
            offset,
            kind,
            method: 0,
            usage: 0,
            usage_index: 0,
        };
        // FLOAT1 then SHORT2 in stream 0, 8 bytes a vertex; a stream 1
        // element, which is not this stream's, is left alone.
        let declaration = [
            element(0, 0, 0x002C_83A4),
            element(0, 4, 0x002C_2359),
            element(1, 0, 0x002C_83A4),
        ];
        let mut data = [
            0x3F, 0x80, 0x00, 0x00, 0x00, 0x01, 0xFF, 0xFE, // 1.0, (1, -2)
            0x40, 0x00, 0x00, 0x00, 0x12, 0x34, 0x56, 0x78, // 2.0, (0x1234, 0x5678)
        ];
        unswap_vertices(&mut data, 8, &declaration, 0);
        assert_eq!(f32::from_le_bytes(data[0..4].try_into().unwrap()), 1.0);
        assert_eq!(i16::from_le_bytes([data[4], data[5]]), 1);
        assert_eq!(i16::from_le_bytes([data[6], data[7]]), -2);
        assert_eq!(f32::from_le_bytes(data[8..12].try_into().unwrap()), 2.0);
        assert_eq!(&data[12..], &[0x34, 0x12, 0x78, 0x56]);
    }

    #[test]
    fn the_movies_blend_is_none() {
        // RB_BLENDCONTROL0 as the movie draws: one and zero, for both.
        assert_eq!(blend_attachment(0x0001_0001, 0xF).blend_enable, vk::FALSE);
        // Source alpha over the target.
        let over = blend_attachment(0x0001_0706, 0xF);
        assert_eq!(over.blend_enable, vk::TRUE);
        assert_eq!(over.src_color_blend_factor, vk::BlendFactor::SRC_ALPHA);
        assert_eq!(
            over.dst_color_blend_factor,
            vk::BlendFactor::ONE_MINUS_SRC_ALPHA
        );
    }

    #[test]
    fn depth_tests_set_up_as_the_gpu_says() {
        // Test and write on, less-equal; stencil on: always, keep on fail,
        // replace on pass, keep on depth fail.
        let control = 1 | 2 | 4 | 3 << 4 | 7 << 8 | 2 << 14;
        let state = depth_stencil_state(depth_control(control));
        assert!(state.depth_test_enable != 0 && state.depth_write_enable != 0);
        assert_eq!(state.depth_compare_op, vk::CompareOp::LESS_OR_EQUAL);
        assert!(state.stencil_test_enable != 0);
        assert_eq!(state.front.compare_op, vk::CompareOp::ALWAYS);
        assert_eq!(state.front.pass_op, vk::StencilOp::REPLACE);
        assert_eq!(state.front.fail_op, vk::StencilOp::KEEP);
        // Back faces share the front faces' stencil.
        assert_eq!(state.back.pass_op, vk::StencilOp::REPLACE);
    }

    #[test]
    fn unused_depth_fields_share_pipelines() {
        // With the test off, the function and write are unused; with the
        // stencil off, its operations.
        assert_eq!(depth_control(4 | 3 << 4 | 7 << 8), 0);
        assert_eq!(depth_control(2 | 3 << 4 | 5 << 20), 2 | 3 << 4);
    }
}

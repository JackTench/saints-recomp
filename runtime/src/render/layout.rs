//! The descriptor set layouts and the pipeline layout every translated shader
//! is compiled against, as build/shaders/xenos.hlsli declares them (generated
//! from tools/shader-recomp/src/xenos_hlsli.cpp; change both together).
//! There is one pipeline layout for every shader, so any vertex shader and
//! pixel shader pair fits it.
//!
//! - Set 0 holds the constants: binding 0 the vertex shader's 256 float4,
//!   binding 1 the pixel shader's, binding 2 the system constants (bool
//!   constants, alpha test). They are dynamic uniform buffers, so each draw
//!   can point them at its own copy in a ring buffer with an offset, without
//!   writing a new descriptor set.
//! - Set 1 holds the textures, by fetch constant slot n (0-31): the texture
//!   at binding n, its sampler at 32 + n, and the same sampler with point
//!   filtering at 64 + n.
//!
//! [`check_shaders`] reads every module's bindings from its SPIR-V, so a
//! library built against another layout is caught at startup rather than as
//! pipelines that fail to build.

use std::fmt::Write as _;
use std::io;

use ash::vk;

use super::vk_error;
use crate::d3d::shaders::{Library, Stage};

/// Set 0's bindings, as xenos.hlsli numbers them.
pub const CONSTANTS_SET: u32 = 0;
pub const VERTEX_CONSTANTS: u32 = 0;
pub const PIXEL_CONSTANTS: u32 = 1;
pub const SYSTEM_CONSTANTS: u32 = 2;

/// Set 1's bindings: the textures from 0, their samplers from
/// [`SAMPLERS`], point samplers from [`POINT_SAMPLERS`].
pub const TEXTURES_SET: u32 = 1;
/// Fetch constant slots: textures a shader can sample.
pub const FETCH_SLOTS: u32 = 32;
pub const SAMPLERS: u32 = 32;
pub const POINT_SAMPLERS: u32 = 64;

/// One binding of the contract.
#[derive(Clone, Copy, Debug)]
struct Binding {
    set: u32,
    binding: u32,
    kind: vk::DescriptorType,
    stages: vk::ShaderStageFlags,
}

/// Every binding of the contract, set 0 then set 1. Textures are visible to
/// vertex shaders too: xenos.hlsli lets them fetch, though none of the
/// game's do.
fn contract() -> Vec<Binding> {
    let vertex = vk::ShaderStageFlags::VERTEX;
    let pixel = vk::ShaderStageFlags::FRAGMENT;
    let constants = |binding, stages| Binding {
        set: CONSTANTS_SET,
        binding,
        kind: vk::DescriptorType::UNIFORM_BUFFER_DYNAMIC,
        stages,
    };
    let mut bindings = vec![
        constants(VERTEX_CONSTANTS, vertex),
        constants(PIXEL_CONSTANTS, pixel),
        constants(SYSTEM_CONSTANTS, vertex | pixel),
    ];
    for (base, kind) in [
        (0, vk::DescriptorType::SAMPLED_IMAGE),
        (SAMPLERS, vk::DescriptorType::SAMPLER),
        (POINT_SAMPLERS, vk::DescriptorType::SAMPLER),
    ] {
        bindings.extend((0..FETCH_SLOTS).map(|slot| Binding {
            set: TEXTURES_SET,
            binding: base + slot,
            kind,
            stages: vertex | pixel,
        }));
    }
    bindings
}

/// Why the GPU cannot bind the contract's descriptors, if it cannot. Desktop
/// GPUs all can; Vulkan's minimum limits (16 samplers a stage) are lower.
pub fn check_limits(limits: &vk::PhysicalDeviceLimits) -> Result<(), String> {
    let bindings = contract();
    let count = |kind: vk::DescriptorType, stage: Option<vk::ShaderStageFlags>| {
        bindings
            .iter()
            .filter(|b| b.kind == kind && stage.is_none_or(|stage| b.stages.contains(stage)))
            .count() as u32
    };
    let mut short = Vec::new();
    let mut need = |what: &str, needed: u32, limit: u32| {
        if needed > limit {
            short.push(format!("{needed} {what} (it has {limit})"));
        }
    };
    use vk::DescriptorType as D;
    for stage in [vk::ShaderStageFlags::VERTEX, vk::ShaderStageFlags::FRAGMENT] {
        let stage = Some(stage);
        need(
            "sampled images a stage",
            count(D::SAMPLED_IMAGE, stage),
            limits.max_per_stage_descriptor_sampled_images,
        );
        need(
            "samplers a stage",
            count(D::SAMPLER, stage),
            limits.max_per_stage_descriptor_samplers,
        );
        need(
            "uniform buffers a stage",
            count(D::UNIFORM_BUFFER_DYNAMIC, stage),
            limits.max_per_stage_descriptor_uniform_buffers,
        );
        need(
            "resources a stage",
            bindings
                .iter()
                .filter(|b| stage.is_some_and(|stage| b.stages.contains(stage)))
                .count() as u32,
            limits.max_per_stage_resources,
        );
    }
    need(
        "sampled images",
        count(D::SAMPLED_IMAGE, None),
        limits.max_descriptor_set_sampled_images,
    );
    need(
        "samplers",
        count(D::SAMPLER, None),
        limits.max_descriptor_set_samplers,
    );
    need(
        "dynamic uniform buffers",
        count(D::UNIFORM_BUFFER_DYNAMIC, None),
        limits.max_descriptor_set_uniform_buffers_dynamic,
    );
    need("descriptor sets", 2, limits.max_bound_descriptor_sets);
    // 256 float4 constants.
    need(
        "bytes of uniform buffer",
        256 * 16,
        limits.max_uniform_buffer_range,
    );
    if short.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "too few descriptors for the shaders: needs {}",
            short.join(", ")
        ))
    }
}

/// The layouts, made once on the device.
pub struct Layouts {
    /// By set number.
    pub sets: [vk::DescriptorSetLayout; 2],
    pub pipeline: vk::PipelineLayout,
}

impl Layouts {
    pub fn new(device: &ash::Device) -> io::Result<Layouts> {
        let bindings = contract();
        let mut sets = [vk::DescriptorSetLayout::null(); 2];
        for (set, layout) in (0u32..).zip(&mut sets) {
            let bindings: Vec<_> = bindings
                .iter()
                .filter(|b| b.set == set)
                .map(|b| {
                    vk::DescriptorSetLayoutBinding::default()
                        .binding(b.binding)
                        .descriptor_type(b.kind)
                        .descriptor_count(1)
                        .stage_flags(b.stages)
                })
                .collect();
            let info = vk::DescriptorSetLayoutCreateInfo::default().bindings(&bindings);
            // SAFETY: `info` and its bindings live until the call returns.
            *layout = unsafe { device.create_descriptor_set_layout(&info, None) }
                .map_err(vk_error("creating a descriptor set layout"))?;
        }
        let info = vk::PipelineLayoutCreateInfo::default().set_layouts(&sets);
        // SAFETY: as above.
        let pipeline = unsafe { device.create_pipeline_layout(&info, None) }
            .map_err(vk_error("creating the pipeline layout"))?;
        Ok(Layouts { sets, pipeline })
    }

    /// # Safety
    /// No pipeline made with the layouts may still be in use.
    pub unsafe fn destroy(&self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            device.destroy_pipeline_layout(self.pipeline, None);
            for set in self.sets {
                device.destroy_descriptor_set_layout(set, None);
            }
        }
    }
}

/// Checks that every resource each shader in `library` declares is in the
/// contract, at a binding its stage can see; returns one line per shader
/// that is not, which should be none.
pub fn check_shaders(library: &Library) -> Vec<String> {
    let contract = contract();
    let mut problems = Vec::new();
    let mut shaders: Vec<_> = library.iter().collect();
    shaders.sort_by_key(|(hash, _)| *hash);
    for (hash, spirv) in shaders {
        let stage = match spirv.stage {
            Stage::Vertex => vk::ShaderStageFlags::VERTEX,
            Stage::Pixel => vk::ShaderStageFlags::FRAGMENT,
        };
        let mut problem = String::new();
        for (set, binding) in resource_bindings(&spirv.words) {
            match contract
                .iter()
                .find(|b| b.set == set && b.binding == binding)
            {
                None => write!(problem, " {set}.{binding} is not in the layout;").unwrap(),
                Some(b) if !b.stages.contains(stage) => write!(
                    problem,
                    " {set}.{binding} is not visible to {} shaders;",
                    spirv.stage
                )
                .unwrap(),
                Some(_) => {}
            }
        }
        if !problem.is_empty() {
            problems.push(format!(
                "{} shader {hash:016x} {}:{}",
                spirv.stage,
                library.name(hash),
                problem.trim_end_matches(';')
            ));
        }
    }
    problems
}

/// SPIR-V's numbers for what [`resource_bindings`] reads.
const OP_DECORATE: u32 = 71;
const DECORATION_BINDING: u32 = 33;
const DECORATION_DESCRIPTOR_SET: u32 = 34;
/// The header's words, before the first instruction.
const SPIRV_HEADER_WORDS: usize = 5;

/// The (set, binding) of every resource a SPIR-V module declares, from its
/// `OpDecorate ... Binding` and `DescriptorSet` decorations. A resource
/// without a set is in set 0, as in Vulkan.
fn resource_bindings(words: &[u32]) -> Vec<(u32, u32)> {
    let mut sets = std::collections::HashMap::new();
    let mut bindings = Vec::new();
    let mut at = SPIRV_HEADER_WORDS;
    while let Some(&first) = words.get(at) {
        let (count, opcode) = ((first >> 16) as usize, first & 0xFFFF);
        let Some(operands) = words.get(at + 1..at + count) else {
            break; // Truncated, or a zero count: the library checked the rest.
        };
        if opcode == OP_DECORATE
            && let [target, decoration, value, ..] = *operands
        {
            match decoration {
                DECORATION_DESCRIPTOR_SET => {
                    sets.insert(target, value);
                }
                DECORATION_BINDING => bindings.push((target, value)),
                _ => {}
            }
        }
        at += count;
    }
    bindings
        .into_iter()
        .map(|(target, binding)| (sets.get(&target).copied().unwrap_or(0), binding))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn instruction(opcode: u32, operands: &[u32]) -> Vec<u32> {
        let mut words = vec![((operands.len() as u32 + 1) << 16) | opcode];
        words.extend_from_slice(operands);
        words
    }

    #[test]
    fn reads_bindings_from_decorations() {
        let mut words = vec![0x0723_0203, 0x0001_0500, 0, 100, 0];
        words.extend(instruction(17, &[1])); // OpCapability Shader
        words.extend(instruction(
            OP_DECORATE,
            &[7, DECORATION_DESCRIPTOR_SET, TEXTURES_SET],
        ));
        words.extend(instruction(OP_DECORATE, &[7, DECORATION_BINDING, 3]));
        words.extend(instruction(OP_DECORATE, &[8, DECORATION_BINDING, 2]));
        words.extend(instruction(OP_DECORATE, &[9, 30, 0])); // Location
        let mut found = resource_bindings(&words);
        found.sort();
        assert_eq!(found, vec![(0, 2), (TEXTURES_SET, 3)]);

        // Truncated: what came before is still read.
        words.extend([(5 << 16) | OP_DECORATE, 1]);
        assert_eq!(resource_bindings(&words).len(), 2);
    }

    #[test]
    fn contract_matches_xenos_hlsli() {
        let bindings = contract();
        assert_eq!(bindings.len(), 3 + 3 * FETCH_SLOTS as usize);
        let find = |set, binding| {
            bindings
                .iter()
                .find(|b| b.set == set && b.binding == binding)
                .unwrap()
        };
        assert_eq!(
            find(0, PIXEL_CONSTANTS).stages,
            vk::ShaderStageFlags::FRAGMENT
        );
        assert_eq!(find(1, 31).kind, vk::DescriptorType::SAMPLED_IMAGE);
        assert_eq!(find(1, 32).kind, vk::DescriptorType::SAMPLER);
        assert_eq!(find(1, 95).kind, vk::DescriptorType::SAMPLER);
    }
}

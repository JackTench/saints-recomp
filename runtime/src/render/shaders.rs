//! A Vulkan shader module for every shader in the library, made at startup
//! and looked up by the hash the game's shader objects are identified by
//! (see [`crate::d3d::shaders`]).
//!
//! Making a module is cheap: drivers mostly keep the SPIR-V and compile it
//! when a pipeline is built. A module the driver rejects here is reported
//! and left out, so draws with that shader are skipped rather than the game
//! stopping. With `--vulkan-validation`, the layer also checks each module's
//! SPIR-V as it is made, which is the more thorough test.

use std::collections::HashMap;

use ash::vk;

use crate::d3d::shaders::Library;

pub struct ShaderModules {
    modules: HashMap<u64, vk::ShaderModule>,
    /// How many the driver rejected.
    pub rejected: usize,
}

impl ShaderModules {
    /// Makes a module of each shader in `library`, reporting any the driver
    /// rejects to stderr.
    pub fn new(device: &ash::Device, library: &Library) -> ShaderModules {
        let mut shaders: Vec<_> = library.iter().collect();
        // In hash order, so messages come out in the same order every run.
        shaders.sort_by_key(|(hash, _)| *hash);
        let mut modules = HashMap::with_capacity(shaders.len());
        let mut rejected = 0;
        for (hash, spirv) in shaders {
            let info = vk::ShaderModuleCreateInfo::default().code(&spirv.words);
            // SAFETY: the words are a whole module, which the library checked
            // starts with SPIR-V's magic number.
            match unsafe { device.create_shader_module(&info, None) } {
                Ok(module) => {
                    modules.insert(hash, module);
                }
                Err(err) => {
                    rejected += 1;
                    eprintln!(
                        "warning: vulkan: the driver rejected {} shader {hash:016x}, {}: {err}; \
                         it will not draw",
                        spirv.stage,
                        library.name(hash)
                    );
                }
            }
        }
        ShaderModules { modules, rejected }
    }

    /// The module of the shader with this hash, unless the library had none
    /// or the driver rejected it.
    #[allow(
        dead_code,
        reason = "for drawing, which looks shaders up; not written yet"
    )]
    pub fn get(&self, hash: u64) -> Option<vk::ShaderModule> {
        self.modules.get(&hash).copied()
    }

    /// How many were made.
    pub fn len(&self) -> usize {
        self.modules.len()
    }

    /// # Safety
    /// No pipeline may still be being built from the modules.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        for (_, module) in self.modules.drain() {
            // SAFETY: as the caller promises.
            unsafe { device.destroy_shader_module(module, None) };
        }
    }
}

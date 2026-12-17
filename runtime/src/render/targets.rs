//! The game's render targets, and the textures it resolves out of them.
//!
//! On the console a draw renders into the GPU's EDRAM, set up by
//! RB_SURFACE_INFO, RB_COLOR_INFO and RB_DEPTH_INFO, and `Resolve` copies a
//! rectangle of it out into a texture in memory. The game uses the EDRAM as
//! scratch: every pass clears it, draws, and resolves what it drew. So here
//! each EDRAM set-up (colour or depth, start, format, pitch and samples)
//! gets an image of its own, which stands for that part of the EDRAM, and
//! each texture resolved into gets an image too, found by its address.
//! Draws that sample a resolved texture read that image; the window shows
//! the one resolved into the front buffer.
//!
//! Neither is ever written back to guest memory: nothing the game does with
//! the CPU reads them so far. Multisampled targets are drawn with one
//! sample a pixel, and a target is as big as the viewports, clears and
//! resolves that use it need (so a target the game draws in tiles, through
//! a smaller pitch, is drawn whole). Only colour target 0 is drawn. Depth
//! targets are all [`DEPTH_FORMAT`], whichever 24-bit depth the GPU was set
//! to, and so are textures resolved from them, whose depth draws sample.
//!
//! Every image here is kept in the general layout, which drawing, copying
//! and sampling all accept, so passes only need memory barriers between
//! them.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io;

use ash::vk;

use super::memory::{DEPTH_FORMAT, Image, MemoryTypes, whole_range};
use super::vk_error;
use crate::d3d::device::Registers;
use crate::gpu::registers;
use crate::gpu::texture::TextureFetch;
use crate::layout::gpu_physical;

/// The largest side of a target or a resolved texture.
const MAX_SIDE: u32 = 8192;

const TARGET_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

const DEPTH_TARGET_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

const RESOLVED_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw(),
);

/// An EDRAM set-up: what a target image stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TargetKey {
    /// Whether it is the depth target, rather than colour target 0.
    depth: bool,
    /// Where it starts, in EDRAM tiles.
    base: u32,
    /// RB_COLOR_INFO's or RB_DEPTH_INFO's format.
    format: u32,
    /// Pixels a row.
    pitch: u32,
    /// RB_SURFACE_INFO's sample count.
    samples: u32,
}

impl TargetKey {
    /// The colour target the registers set.
    pub fn of(registers: &Registers) -> TargetKey {
        let surface = registers.get(registers::RB_SURFACE_INFO).unwrap_or(0);
        let colour = registers.get(registers::RB_COLOR_INFO).unwrap_or(0);
        TargetKey {
            depth: false,
            base: colour & 0xFFF,
            format: (colour >> 16) & 0xF,
            pitch: surface & 0x3FFF,
            samples: (surface >> 16) & 3,
        }
    }

    /// The depth target the registers set.
    pub fn depth_of(registers: &Registers) -> TargetKey {
        let surface = registers.get(registers::RB_SURFACE_INFO).unwrap_or(0);
        let depth = registers.get(registers::RB_DEPTH_INFO).unwrap_or(0);
        TargetKey {
            depth: true,
            base: depth & 0xFFF,
            format: (depth >> 16) & 1,
            pitch: surface & 0x3FFF,
            samples: (surface >> 16) & 3,
        }
    }

    pub fn pitch(&self) -> u32 {
        self.pitch
    }

    /// The Vulkan format it is drawn in, or why it cannot be.
    pub fn format(&self) -> Result<vk::Format, String> {
        if self.depth {
            return Ok(DEPTH_FORMAT);
        }
        target_format(self.format).ok_or_else(|| format!("a render target of format {}", self.format))
    }
}

/// The Vulkan format a colour target of GPU format `format` is drawn in.
/// The GPU's 7e3 floats (10-bit components with a 3-bit exponent) are drawn
/// as half floats, and its gamma format as plain 8-bit.
fn target_format(format: u32) -> Option<vk::Format> {
    let format = match format {
        0 | 1 => vk::Format::R8G8B8A8_UNORM,
        2 | 10 => vk::Format::A2B10G10R10_UNORM_PACK32,
        3 | 7 | 12 => vk::Format::R16G16B16A16_SFLOAT,
        6 => vk::Format::R16G16_SFLOAT,
        14 => vk::Format::R32_SFLOAT,
        15 => vk::Format::R32G32_SFLOAT,
        _ => return None,
    };
    Some(format)
}

/// The Vulkan format of a texture of GPU format `format` resolved into.
fn resolved_format(format: u32) -> Option<vk::Format> {
    let format = match format {
        0x06 => vk::Format::R8G8B8A8_UNORM,              // 8_8_8_8
        0x07 => vk::Format::A2B10G10R10_UNORM_PACK32,    // 2_10_10_10
        0x16 | 0x17 => DEPTH_FORMAT,                     // 24_8, 24_8_FLOAT
        0x1F => vk::Format::R16G16_SFLOAT,               // 16_16_FLOAT
        0x20 => vk::Format::R16G16B16A16_SFLOAT,         // 16_16_16_16_FLOAT
        0x24 => vk::Format::R32_SFLOAT,                  // 32_FLOAT
        0x25 => vk::Format::R32G32_SFLOAT,               // 32_32_FLOAT
        _ => return None,
    };
    Some(format)
}

/// An image as a frame's commands use it.
#[derive(Clone, Copy, Debug)]
pub struct Surface {
    pub image: vk::Image,
    pub view: vk::ImageView,
    pub extent: vk::Extent2D,
    pub format: vk::Format,
}

impl Surface {
    fn of(image: &Image, format: vk::Format) -> Surface {
        Surface {
            image: image.image,
            view: image.view,
            extent: image.extent,
            format,
        }
    }
}

struct Target {
    image: Image,
    format: vk::Format,
}

struct Resolved {
    image: Image,
    /// The texture's GPU format.
    texture_format: u32,
    format: vk::Format,
    /// Whether the resolve swaps red and blue: it puts the target's blue in
    /// the texture's first component when the texture's swizzle takes that
    /// component for something other than red (see [`resolved_swizzle`]).
    swap: bool,
    /// Views of it by the swizzle they are made for.
    views: HashMap<u32, vk::ImageView>,
}

#[derive(Default)]
pub struct Targets {
    targets: HashMap<TargetKey, Target>,
    /// By the texture's physical address.
    resolved: HashMap<u32, Resolved>,
    /// Images made since the last frame was recorded, whose contents are
    /// undefined until they are cleared, and their formats.
    fresh: Vec<(vk::Image, vk::Format)>,
    /// Images replaced by bigger or different ones, with their views, to
    /// destroy once the GPU is done with them.
    retired: Vec<(Image, Vec<vk::ImageView>)>,
}

impl Targets {
    /// Starts a frame: destroys the images replaced since the last, once
    /// the GPU is done with them (which it rarely is not: they are only
    /// replaced when a target first needs to grow).
    ///
    /// # Safety
    /// Nothing recorded from now on may use a replaced image.
    pub unsafe fn begin_frame(&mut self, device: &ash::Device) -> io::Result<()> {
        if self.retired.is_empty() {
            return Ok(());
        }
        // SAFETY: a plain wait; then nothing is using them.
        unsafe {
            device
                .device_wait_idle()
                .map_err(vk_error("waiting for the GPU"))?;
            for (image, views) in self.retired.drain(..) {
                for view in views {
                    device.destroy_image_view(view, None);
                }
                image.destroy(device);
            }
        }
        Ok(())
    }

    /// The target for `key`, made (or made bigger) to hold `extent` at
    /// least; or why it cannot be drawn into.
    pub fn target(
        &mut self,
        device: &ash::Device,
        types: &MemoryTypes,
        key: TargetKey,
        extent: vk::Extent2D,
    ) -> io::Result<Result<Surface, String>> {
        let format = match key.format() {
            Ok(format) => format,
            Err(reason) => return Ok(Err(reason)),
        };
        let mut extent = clamp_extent(extent);
        if let Some(target) = self.targets.get(&key) {
            let have = target.image.extent;
            if have.width >= extent.width && have.height >= extent.height {
                return Ok(Ok(Surface::of(&target.image, target.format)));
            }
            extent.width = extent.width.max(have.width);
            extent.height = extent.height.max(have.height);
        }
        let usage = match key.depth {
            true => DEPTH_TARGET_USAGE,
            false => TARGET_USAGE,
        };
        let image = Image::new(
            device,
            types,
            format,
            extent,
            usage,
            vk::ComponentMapping::default(),
        )?;
        self.fresh.push((image.image, format));
        if let Some(old) = self.targets.insert(key, Target { image, format }) {
            self.retired.push((old.image, Vec::new()));
        }
        let target = &self.targets[&key];
        Ok(Ok(Surface::of(&target.image, target.format)))
    }

    /// The image the texture fetch `texture` describes is resolved into,
    /// made for it if need be; or why it cannot be.
    pub fn resolve_into(
        &mut self,
        device: &ash::Device,
        types: &MemoryTypes,
        texture: &TextureFetch,
    ) -> io::Result<Result<Surface, String>> {
        let Some(format) = resolved_format(texture.format) else {
            return Ok(Err(format!("resolves into texture format {:#04X}", texture.format)));
        };
        let extent = vk::Extent2D {
            width: texture.width,
            height: texture.height,
        };
        if extent.width == 0 || extent.height == 0 || extent != clamp_extent(extent) {
            return Ok(Err(format!(
                "resolves into a {}x{} texture",
                extent.width, extent.height
            )));
        }
        let swap = texture.swizzle_of(0) != 0;
        let address = gpu_physical(texture.base);
        if let Some(resolved) = self.resolved.get_mut(&address)
            && resolved.texture_format == texture.format
            && resolved.image.extent == extent
        {
            resolved.swap = swap;
            return Ok(Ok(Surface::of(&resolved.image, resolved.format)));
        }
        let image = Image::new(
            device,
            types,
            format,
            extent,
            RESOLVED_USAGE,
            vk::ComponentMapping::default(),
        )?;
        self.fresh.push((image.image, format));
        let resolved = Resolved {
            image,
            texture_format: texture.format,
            format,
            swap,
            views: HashMap::new(),
        };
        if let Some(old) = self.resolved.insert(address, resolved) {
            self.retired.push((old.image, old.views.into_values().collect()));
        }
        let resolved = &self.resolved[&address];
        Ok(Ok(Surface::of(&resolved.image, resolved.format)))
    }

    /// A view of the image resolved into the texture `texture` samples, if
    /// one was (with the same format and size), mapped by its swizzle.
    pub fn resolved_view(
        &mut self,
        device: &ash::Device,
        texture: &TextureFetch,
    ) -> Result<Option<vk::ImageView>, String> {
        let Some(resolved) = self.resolved.get_mut(&gpu_physical(texture.base)) else {
            return Ok(None);
        };
        let extent = vk::Extent2D {
            width: texture.width,
            height: texture.height,
        };
        if resolved.texture_format != texture.format || resolved.image.extent != extent {
            return Ok(None);
        }
        let view = match resolved.views.entry(texture.swizzle) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                // Depth is sampled on its own, its value in red; it was
                // resolved as it is, with nothing to swap.
                let mut range = whole_range(resolved.format);
                let depth = resolved.format == DEPTH_FORMAT;
                if depth {
                    range.aspect_mask = vk::ImageAspectFlags::DEPTH;
                }
                let info = vk::ImageViewCreateInfo::default()
                    .image(resolved.image.image)
                    .view_type(vk::ImageViewType::TYPE_2D)
                    .format(resolved.format)
                    .components(resolved_swizzle(texture, resolved.swap && !depth))
                    .subresource_range(range);
                // SAFETY: a plain creation, of a view of a live image.
                let view = unsafe { device.create_image_view(&info, None) }
                    .map_err(|err| format!("a view could not be made: {err}"))?;
                *entry.insert(view)
            }
        };
        Ok(Some(view))
    }

    /// The image resolved into the texture at `address`.
    pub fn resolved(&self, address: u32) -> Option<&Image> {
        self.resolved.get(&gpu_physical(address)).map(|resolved| &resolved.image)
    }

    /// The images made since this was last called, to be cleared before
    /// anything uses them.
    pub fn take_fresh(&mut self) -> Vec<(vk::Image, vk::Format)> {
        std::mem::take(&mut self.fresh)
    }

    /// # Safety
    /// The GPU must be done with every image.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            for (_, target) in self.targets.drain() {
                target.image.destroy(device);
            }
            for (_, resolved) in self.resolved.drain() {
                for (_, view) in resolved.views {
                    device.destroy_image_view(view, None);
                }
                resolved.image.destroy(device);
            }
            for (image, views) in self.retired.drain(..) {
                for view in views {
                    device.destroy_image_view(view, None);
                }
                image.destroy(device);
            }
        }
    }
}

fn clamp_extent(extent: vk::Extent2D) -> vk::Extent2D {
    vk::Extent2D {
        width: extent.width.clamp(1, MAX_SIDE),
        height: extent.height.clamp(1, MAX_SIDE),
    }
}

/// The view mapping that samples a resolved image as the texture's fetch
/// asks. The image holds the target's red, green, blue and alpha as they
/// were drawn; in the texture's memory the resolve put them in components
/// x-w, with red and blue swapped when `swap`, and the fetch's swizzle
/// picks from those components.
fn resolved_swizzle(texture: &TextureFetch, swap: bool) -> vk::ComponentMapping {
    let component = |i| match (texture.swizzle_of(i), swap) {
        (0, false) | (2, true) => vk::ComponentSwizzle::R,
        (1, _) => vk::ComponentSwizzle::G,
        (2, false) | (0, true) => vk::ComponentSwizzle::B,
        (3, _) => vk::ComponentSwizzle::A,
        (5, _) => vk::ComponentSwizzle::ONE,
        _ => vk::ComponentSwizzle::ZERO,
    };
    vk::ComponentMapping {
        r: component(0),
        g: component(1),
        b: component(2),
        a: component(3),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scenes_target_is_keyed_by_its_edram_set_up() {
        // As the world is drawn at character select: pitch 800, 2 samples.
        let registers = Registers::with(&[
            (registers::RB_SURFACE_INFO, 0x0C81_0320),
            (registers::RB_COLOR_INFO, 0x0000_0000),
        ]);
        let key = TargetKey::of(&registers);
        assert_eq!((key.pitch, key.samples, key.base, key.format), (800, 1, 0, 0));
        assert_eq!(key.format(), Ok(vk::Format::R8G8B8A8_UNORM));
    }

    #[test]
    fn argb_textures_sample_resolved_images_unswapped() {
        // A8R8G8B8's swizzle, zyxw, with the swap its resolve makes: red
        // comes back as red.
        let words = [0, 0, 0, (2 | 1 << 3 | 0 << 6 | 3 << 9) << 1, 0, 0];
        let fetch = TextureFetch::decode(&words);
        assert_eq!(fetch.swizzle_of(0), 2);
        let mapping = resolved_swizzle(&fetch, fetch.swizzle_of(0) != 0);
        assert_eq!(mapping.r, vk::ComponentSwizzle::R);
        assert_eq!(mapping.g, vk::ComponentSwizzle::G);
        assert_eq!(mapping.b, vk::ComponentSwizzle::B);
        assert_eq!(mapping.a, vk::ComponentSwizzle::A);
    }

    #[test]
    fn the_scenes_depth_target_is_keyed_apart() {
        // The world's depth target at character select, float depth.
        let registers = Registers::with(&[
            (registers::RB_SURFACE_INFO, 0x0C81_0320),
            (registers::RB_DEPTH_INFO, 0x0001_0398),
        ]);
        let key = TargetKey::depth_of(&registers);
        assert_eq!((key.depth, key.base, key.format, key.pitch), (true, 0x398, 1, 800));
        assert_ne!(key, TargetKey::of(&registers));
        assert_eq!(key.format(), Ok(DEPTH_FORMAT));
    }
}

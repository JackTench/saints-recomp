//! Textures and samplers for draws, made from the fetch constants a draw
//! was captured with (see [`crate::gpu::texture`]).
//!
//! A texture's texels are read from guest memory when the frame is drawn,
//! not when the game issued the draw. There is no way yet to tell when the
//! game changes them, so each texture is uploaded again every frame a draw
//! uses it. That suits the intro movie, whose planes change every frame and
//! are double-buffered by the game; it is too slow for the game proper,
//! which will need write tracking or hashing.
//!
//! Supported: 2D, linear (not tiled), base level only, in the formats
//! [`format_of`] knows. A draw using any other kind of texture is skipped.

use std::collections::HashMap;

use ash::vk;

use super::memory::{Image, MemoryTypes};
use super::upload::Upload;
use crate::gpu::texture::{self, TextureFetch};
use crate::kernel;
use crate::layout::{PHYSICAL_MEMORY_SIZE, PHYSICAL_VIEW_64K, view_address};

/// Frames a texture may go unused before its image is destroyed: many more
/// than are ever in flight, so the GPU is long done with it.
const EVICT_AFTER: u64 = 120;

/// A texture as the renderer keeps it: everything in its fetch constant
/// that changes its image or view. Addressing and filtering are the
/// sampler's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct TextureKey {
    base: u32,
    format: u32,
    endian: u32,
    width: u32,
    height: u32,
    pitch: u32,
    swizzle: u32,
}

struct Texture {
    image: Image,
    /// The frame it was last used in, and so uploaded in.
    used: u64,
}

/// A copy from the frame's upload buffer into a texture, to record before
/// the frame's drawing.
pub struct Copy {
    pub image: vk::Image,
    pub region: vk::BufferImageCopy,
}

/// The Vulkan format of a GPU texture format, and its texel size.
fn format_of(format: u32) -> Option<(vk::Format, u32)> {
    match format {
        texture::FORMAT_8 => Some((vk::Format::R8_UNORM, 1)),
        texture::FORMAT_8_8 => Some((vk::Format::R8G8_UNORM, 2)),
        texture::FORMAT_8_8_8_8 => Some((vk::Format::R8G8B8A8_UNORM, 4)),
        _ => None,
    }
}

/// The view's mapping for a fetch's swizzle.
fn components(fetch: &TextureFetch) -> vk::ComponentMapping {
    let component = |i| match fetch.swizzle_of(i) {
        0 => vk::ComponentSwizzle::R,
        1 => vk::ComponentSwizzle::G,
        2 => vk::ComponentSwizzle::B,
        3 => vk::ComponentSwizzle::A,
        5 => vk::ComponentSwizzle::ONE,
        _ => vk::ComponentSwizzle::ZERO,
    };
    vk::ComponentMapping {
        r: component(0),
        g: component(1),
        b: component(2),
        a: component(3),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct SamplerKey {
    clamp: [u32; 3],
    linear_mag: bool,
    linear_min: bool,
}

fn address_mode(clamp: u32) -> vk::SamplerAddressMode {
    match clamp {
        0 => vk::SamplerAddressMode::REPEAT,
        2 | 4 => vk::SamplerAddressMode::CLAMP_TO_EDGE,
        6 => vk::SamplerAddressMode::CLAMP_TO_BORDER,
        // The mirror-once modes need a feature not asked for; mirroring
        // throughout is the nearest.
        _ => vk::SamplerAddressMode::MIRRORED_REPEAT,
    }
}

#[derive(Default)]
pub struct Textures {
    textures: HashMap<TextureKey, Texture>,
    samplers: HashMap<SamplerKey, vk::Sampler>,
}

impl Textures {
    /// The view of the texture `words` describe, uploaded for frame
    /// `frame` (once a frame), or why it cannot be drawn with.
    pub fn view(
        &mut self,
        device: &ash::Device,
        types: &MemoryTypes,
        words: &[u32; 6],
        frame: u64,
        upload: &mut Upload,
        copies: &mut Vec<Copy>,
    ) -> Result<vk::ImageView, String> {
        let fetch = TextureFetch::decode(words);
        if fetch.kind != texture::TYPE_TEXTURE {
            return Err(format!(
                "a fetch constant of type {} where a texture goes",
                fetch.kind
            ));
        }
        if fetch.dimension != texture::DIMENSION_2D {
            return Err(format!("textures of dimension {}", fetch.dimension));
        }
        if fetch.tiled {
            return Err("tiled textures".to_owned());
        }
        let Some((format, texel)) = format_of(fetch.format) else {
            return Err(format!("texture format {:#04X}", fetch.format));
        };
        let key = TextureKey {
            base: fetch.base,
            format: fetch.format,
            endian: fetch.endian,
            width: fetch.width,
            height: fetch.height,
            pitch: fetch.pitch.max(fetch.width),
            swizzle: fetch.swizzle,
        };
        let texture = match self.textures.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let extent = vk::Extent2D {
                    width: key.width,
                    height: key.height,
                };
                let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
                let image = Image::new(device, types, format, extent, usage, components(&fetch))
                    .map_err(|err| format!("a texture image could not be made: {err}"))?;
                entry.insert(Texture { image, used: 0 })
            }
        };
        if texture.used != frame {
            let len = key.pitch as usize * key.height as usize * texel as usize;
            let address = view_address(PHYSICAL_VIEW_64K, key.base)
                .filter(|_| key.base as u64 + len as u64 <= PHYSICAL_MEMORY_SIZE as u64)
                .ok_or_else(|| format!("a texture outside physical memory, at {:#X}", key.base))?;
            let (offset, data) = upload.take(len, 16)?;
            kernel::get().memory.read_bytes(address, data);
            texture::unswap(key.endian, data);
            copies.push(Copy {
                image: texture.image.image,
                region: vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .buffer_row_length(key.pitch)
                    .image_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
                    .image_extent(texture.image.extent.into()),
            });
            texture.used = frame;
        }
        Ok(texture.image.view)
    }

    /// The sampler for the fetch constant `words`; with `point`, its point
    /// filtering twin.
    pub fn sampler(
        &mut self,
        device: &ash::Device,
        words: &[u32; 6],
        point: bool,
    ) -> Result<vk::Sampler, String> {
        let fetch = TextureFetch::decode(words);
        let key = SamplerKey {
            clamp: fetch.clamp,
            linear_mag: !point && fetch.mag_filter != 0,
            linear_min: !point && fetch.min_filter != 0,
        };
        if let Some(&sampler) = self.samplers.get(&key) {
            return Ok(sampler);
        }
        let filter = |linear| match linear {
            true => vk::Filter::LINEAR,
            false => vk::Filter::NEAREST,
        };
        let info = vk::SamplerCreateInfo::default()
            .mag_filter(filter(key.linear_mag))
            .min_filter(filter(key.linear_min))
            .mipmap_mode(vk::SamplerMipmapMode::NEAREST)
            .address_mode_u(address_mode(key.clamp[0]))
            .address_mode_v(address_mode(key.clamp[1]))
            .address_mode_w(address_mode(key.clamp[2]))
            // Only the base level is uploaded.
            .max_lod(0.0)
            .border_color(vk::BorderColor::FLOAT_TRANSPARENT_BLACK);
        // SAFETY: a plain creation.
        let sampler = unsafe { device.create_sampler(&info, None) }
            .map_err(|err| format!("a sampler could not be made: {err}"))?;
        self.samplers.insert(key, sampler);
        Ok(sampler)
    }

    /// Destroys the images of textures unused for a while, as of `frame`.
    pub fn evict(&mut self, device: &ash::Device, frame: u64) {
        self.textures.retain(|_, texture| {
            let keep = texture.used + EVICT_AFTER > frame;
            if !keep {
                // SAFETY: not used for many more frames than are in flight.
                unsafe { texture.image.destroy(device) };
            }
            keep
        });
    }

    /// # Safety
    /// The GPU must be done with every texture and sampler.
    pub unsafe fn destroy(&mut self, device: &ash::Device) {
        // SAFETY: as the caller promises.
        unsafe {
            for (_, texture) in self.textures.drain() {
                texture.image.destroy(device);
            }
            for (_, sampler) in self.samplers.drain() {
                device.destroy_sampler(sampler, None);
            }
        }
    }
}

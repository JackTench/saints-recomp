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
//! Supported: 2D, linear or tiled (untiled on upload), base level only, in
//! the formats [`format_of`] knows, DXT ones uploaded compressed and CTX1
//! decoded to 8:8 texels on the way. An empty texture slot reads a stand-in
//! texture of zeros, as the GPU's fetches from one do. A draw using any
//! other kind of texture is skipped.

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
    tiled: bool,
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

/// How a GPU texture format is stored: its Vulkan format, its blocks' size
/// in bytes and in texels a side (1 for uncompressed formats), and whether
/// the blocks are decoded to texels on upload (CTX1, which Vulkan has no
/// match for), rather than uploaded as they are.
#[derive(Clone, Copy, Debug)]
struct Format {
    format: vk::Format,
    block_bytes: u32,
    block_texels: u32,
    ctx1: bool,
}

/// The Vulkan form of a GPU texture format.
fn format_of(format: u32) -> Option<Format> {
    let (format, block_bytes, block_texels) = match format {
        texture::FORMAT_8 => (vk::Format::R8_UNORM, 1, 1),
        texture::FORMAT_8_8 => (vk::Format::R8G8_UNORM, 2, 1),
        texture::FORMAT_8_8_8_8 => (vk::Format::R8G8B8A8_UNORM, 4, 1),
        // DXT2 and DXT4 are the premultiplied-alpha twins of DXT3 and DXT5,
        // with the same blocks; the game's blend handles the alpha.
        texture::FORMAT_DXT1 => (vk::Format::BC1_RGBA_UNORM_BLOCK, 8, 4),
        texture::FORMAT_DXT2_3 => (vk::Format::BC2_UNORM_BLOCK, 16, 4),
        texture::FORMAT_DXT4_5 => (vk::Format::BC3_UNORM_BLOCK, 16, 4),
        texture::FORMAT_CTX1 => (vk::Format::R8G8_UNORM, 8, 4),
        _ => return None,
    };
    Some(Format {
        format,
        block_bytes,
        block_texels,
        ctx1: format == vk::Format::R8G8_UNORM && block_texels == 4,
    })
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
    /// The stand-in for empty texture slots: 1x1, all zeros.
    empty: Option<Texture>,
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
        if fetch.kind == texture::TYPE_EMPTY_TEXTURE {
            return self.empty_view(device, types, frame, upload, copies);
        }
        if fetch.kind != texture::TYPE_TEXTURE {
            return Err(format!(
                "a fetch constant of type {} where a texture goes",
                fetch.kind
            ));
        }
        if fetch.dimension != texture::DIMENSION_2D {
            return Err(format!("textures of dimension {}", fetch.dimension));
        }
        let Some(format) = format_of(fetch.format) else {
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
            tiled: fetch.tiled,
        };
        let texture = match self.textures.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let extent = vk::Extent2D {
                    width: key.width,
                    height: key.height,
                };
                let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST;
                let image = Image::new(
                    device,
                    types,
                    format.format,
                    extent,
                    usage,
                    components(&fetch),
                )
                .map_err(|err| format!("a texture image could not be made: {err}"))?;
                entry.insert(Texture { image, used: 0 })
            }
        };
        if texture.used != frame {
            // In blocks, which are texels for uncompressed formats.
            let blocks = |texels: u32| texels.div_ceil(format.block_texels);
            let (width, height, pitch) = (blocks(key.width), blocks(key.height), blocks(key.pitch));
            let bytes = format.block_bytes as usize;
            let len = if key.tiled {
                texture::tiled_size_2d(pitch, height, format.block_bytes)
            } else {
                pitch as usize * height as usize * bytes
            };
            let address = view_address(PHYSICAL_VIEW_64K, key.base)
                .filter(|_| key.base as u64 + len as u64 <= PHYSICAL_MEMORY_SIZE as u64)
                .ok_or_else(|| format!("a texture outside physical memory, at {:#X}", key.base))?;
            let memory = &kernel::get().memory;
            let (offset, row_blocks) = if format.ctx1 {
                let mut blocks = vec![0; width as usize * height as usize * bytes];
                if key.tiled {
                    let mut tiled = vec![0; len];
                    memory.read_bytes(address, &mut tiled);
                    texture::untile_2d(&tiled, &mut blocks, width, height, pitch, format.block_bytes);
                } else {
                    let row = width as usize * bytes;
                    let mut linear = vec![0; len];
                    memory.read_bytes(address, &mut linear);
                    for (y, out) in blocks.chunks_exact_mut(row).enumerate() {
                        let from = y * pitch as usize * bytes;
                        out.copy_from_slice(&linear[from..from + row]);
                    }
                }
                texture::unswap(key.endian, &mut blocks);
                let texels = 16 * width as usize * height as usize * texture::CTX1_TEXEL_BYTES;
                let mut decoded = vec![0; texels];
                texture::decode_ctx1(&blocks, width, height, &mut decoded);
                let (offset, data) = upload.take(texels, 16)?;
                data.copy_from_slice(&decoded);
                (offset, width)
            } else if key.tiled {
                let mut tiled = vec![0; len];
                memory.read_bytes(address, &mut tiled);
                let mut texels = vec![0; width as usize * height as usize * bytes];
                texture::untile_2d(
                    &tiled,
                    &mut texels,
                    width,
                    height,
                    pitch,
                    format.block_bytes,
                );
                texture::unswap(key.endian, &mut texels);
                let (offset, data) = upload.take(texels.len(), 16)?;
                data.copy_from_slice(&texels);
                (offset, width)
            } else {
                let mut texels = vec![0; len];
                memory.read_bytes(address, &mut texels);
                texture::unswap(key.endian, &mut texels);
                let (offset, data) = upload.take(len, 16)?;
                data.copy_from_slice(&texels);
                (offset, pitch)
            };
            copies.push(Copy {
                image: texture.image.image,
                region: vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    // In texels, even for compressed formats.
                    .buffer_row_length(row_blocks * format.block_texels)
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
    /// The stand-in for an empty texture slot, uploaded for frame `frame`
    /// (once a frame, as textures are, so that it needs no layout of its
    /// own between frames).
    fn empty_view(
        &mut self,
        device: &ash::Device,
        types: &MemoryTypes,
        frame: u64,
        upload: &mut Upload,
        copies: &mut Vec<Copy>,
    ) -> Result<vk::ImageView, String> {
        let empty = match &mut self.empty {
            Some(empty) => empty,
            None => {
                let image = Image::new(
                    device,
                    types,
                    vk::Format::R8G8B8A8_UNORM,
                    vk::Extent2D {
                        width: 1,
                        height: 1,
                    },
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                    vk::ComponentMapping::default(),
                )
                .map_err(|err| format!("a texture image could not be made: {err}"))?;
                self.empty.insert(Texture { image, used: 0 })
            }
        };
        if empty.used != frame {
            let (offset, data) = upload.take(4, 16)?;
            data.fill(0);
            copies.push(Copy {
                image: empty.image.image,
                region: vk::BufferImageCopy::default()
                    .buffer_offset(offset)
                    .image_subresource(vk::ImageSubresourceLayers {
                        aspect_mask: vk::ImageAspectFlags::COLOR,
                        mip_level: 0,
                        base_array_layer: 0,
                        layer_count: 1,
                    })
                    .image_extent(empty.image.extent.into()),
            });
            empty.used = frame;
        }
        Ok(empty.image.view)
    }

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
            if let Some(empty) = self.empty.take() {
                empty.image.destroy(device);
            }
            for (_, sampler) in self.samplers.drain() {
                device.destroy_sampler(sampler, None);
            }
        }
    }
}

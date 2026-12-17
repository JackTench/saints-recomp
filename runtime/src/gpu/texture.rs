//! The GPU's texture fetch constants: the six words that describe a texture
//! to the shader's texture fetches, which Direct3D copies into a fetch slot
//! when a texture is set (see [`crate::d3d::device::FETCH_CONSTANTS`]).
//!
//! The field layout is the GPU's, as Xenia documents it, and was checked
//! against the intro movie's planes (k_8, linear, 1280x720 and 640x360 with
//! a pitch of 768).

/// A fetch constant's type, in the low two bits of its first word.
pub const TYPE_TEXTURE: u32 = 2;

/// The texture formats the renderer knows. The GPU lays a texel's
/// components out from the low bits up, x first, once the fetch's
/// [`TextureFetch::endian`] swap is undone.
pub const FORMAT_8: u32 = 0x02;
pub const FORMAT_8_8_8_8: u32 = 0x06;
pub const FORMAT_8_8: u32 = 0x0A;
/// Block-compressed, 4x4 texels a block: BC1, BC2 and BC3 on the PC. The
/// blocks are the PC's, with their 16-bit fields byte-swapped (endian 1).
pub const FORMAT_DXT1: u32 = 0x12;
pub const FORMAT_DXT2_3: u32 = 0x13;
pub const FORMAT_DXT4_5: u32 = 0x14;

/// `dimension`: what the texture is.
pub const DIMENSION_2D: u32 = 1;

/// A decoded texture fetch constant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureFetch {
    /// [`TYPE_TEXTURE`] for a texture; vertex fetches are 3.
    pub kind: u32,
    /// Addressing in x, y and z: 0 repeat, 1 mirrored repeat, 2 clamp to the
    /// last texel, 3 mirror once then clamp, 4 clamp half way to the border,
    /// 5 mirror once then that, 6 clamp to the border, 7 mirror once then
    /// that.
    pub clamp: [u32; 3],
    /// Texels from one row to the next (a multiple of 32; for compressed
    /// formats, a quarter as many blocks).
    pub pitch: u32,
    /// Whether the texels are in the GPU's tiled order rather than rows.
    pub tiled: bool,
    pub format: u32,
    /// The byte swap the data is stored with: 0 none, 1 bytes in 16 bits,
    /// 2 bytes in 32 bits, 3 halves in 32 bits.
    pub endian: u32,
    /// The physical address of the base level.
    pub base: u32,
    pub width: u32,
    pub height: u32,
    /// Where each of the result's x, y, z, w comes from, 3 bits each: 0-3
    /// the texel's x-w, 4 zero, 5 one.
    pub swizzle: u32,
    /// Filtering: 0 point, 1 linear (2 and 3 defer to the fetch, and are
    /// taken as linear).
    pub mag_filter: u32,
    pub min_filter: u32,
    /// 1D, 2D, 3D or cube: 0-3.
    pub dimension: u32,
}

impl TextureFetch {
    pub fn decode(words: &[u32; 6]) -> TextureFetch {
        let [w0, w1, w2, w3, _, w5] = *words;
        TextureFetch {
            kind: w0 & 3,
            clamp: [(w0 >> 10) & 7, (w0 >> 13) & 7, (w0 >> 16) & 7],
            pitch: ((w0 >> 22) & 0x1FF) * 32,
            tiled: w0 >> 31 != 0,
            format: w1 & 0x3F,
            endian: (w1 >> 6) & 3,
            base: w1 & 0xFFFF_F000,
            // For 2D textures; other dimensions pack depth here too.
            width: (w2 & 0x1FFF) + 1,
            height: ((w2 >> 13) & 0x1FFF) + 1,
            swizzle: (w3 >> 1) & 0xFFF,
            mag_filter: (w3 >> 19) & 3,
            min_filter: (w3 >> 21) & 3,
            dimension: (w5 >> 9) & 3,
        }
    }

    /// Where result component `i` (x, y, z, w) comes from.
    pub fn swizzle_of(&self, i: u32) -> u32 {
        (self.swizzle >> (i * 3)) & 7
    }
}

/// Undoes the byte swap `endian` (see [`TextureFetch::endian`]) in place.
/// A trailing part too short to swap is left as it is.
pub fn unswap(endian: u32, data: &mut [u8]) {
    match endian {
        1 => data
            .as_chunks_mut::<2>()
            .0
            .iter_mut()
            .for_each(|c| c.swap(0, 1)),
        2 => data
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .for_each(|c| c.reverse()),
        3 => data.as_chunks_mut::<4>().0.iter_mut().for_each(|c| {
            c.swap(0, 2);
            c.swap(1, 3);
        }),
        _ => {}
    }
}

/// Where block (`x`, `y`) of a tiled 2D texture is, in blocks from its
/// start: the XDK's `XGAddress2DTiledOffset`. `pitch` is the row length in
/// blocks (padded to 32 here) and `log2_bytes` the log2 of a block's bytes.
///
/// The texture is laid out in 32x32-block macro tiles, row by row, each
/// split into smaller tiles interleaved so that neighbouring blocks share
/// memory banks.
pub fn tiled_offset_2d(x: u32, y: u32, pitch: u32, log2_bytes: u32) -> u32 {
    let aligned_pitch = pitch.next_multiple_of(32);
    let macro_tile = ((x >> 5) + (y >> 5) * (aligned_pitch >> 5)) << (log2_bytes + 7);
    let micro = ((x & 7) + ((y & 6) << 2)) << log2_bytes;
    let offset = macro_tile
        + ((micro & !15) << 1)
        + (micro & 15)
        + ((y & 8) << (3 + log2_bytes))
        + ((y & 1) << 4);
    (((offset & !511) << 3)
        + ((offset & 448) << 2)
        + (offset & 63)
        + ((y & 16) << 7)
        + (((((y & 8) >> 2) + (x >> 3)) & 3) << 6))
        >> log2_bytes
}

/// The bytes a tiled 2D texture of `pitch` x `height` blocks takes: whole
/// macro tiles of 32x32 blocks.
pub fn tiled_size_2d(pitch: u32, height: u32, bytes_per_block: u32) -> usize {
    pitch.next_multiple_of(32) as usize
        * height.next_multiple_of(32) as usize
        * bytes_per_block as usize
}

/// Writes the `width` x `height` blocks of the tiled texture `tiled` (of
/// row length `pitch` blocks) into `linear`, row after row, `width` blocks
/// a row. Blocks are `bytes_per_block` bytes, a power of two.
pub fn untile_2d(
    tiled: &[u8],
    linear: &mut [u8],
    width: u32,
    height: u32,
    pitch: u32,
    bytes_per_block: u32,
) {
    let log2_bytes = bytes_per_block.trailing_zeros();
    let size = bytes_per_block as usize;
    for y in 0..height {
        for x in 0..width {
            let from = tiled_offset_2d(x, y, pitch, log2_bytes) as usize * size;
            let to = (y as usize * width as usize + x as usize) * size;
            linear[to..to + size].copy_from_slice(&tiled[from..from + size]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiling_places_each_block_once() {
        // Every block size the GPU has, on a texture of 2x2 macro tiles:
        // every block lands somewhere different, inside the texture.
        for log2_bytes in 0..=4 {
            let (pitch, height) = (64, 64);
            let mut seen = vec![false; (pitch * height) as usize];
            for y in 0..height {
                for x in 0..pitch {
                    let offset = tiled_offset_2d(x, y, pitch, log2_bytes) as usize;
                    assert!(offset < seen.len(), "({x}, {y}), log2 {log2_bytes}");
                    assert!(!seen[offset], "({x}, {y}) again, log2 {log2_bytes}");
                    seen[offset] = true;
                }
            }
        }
        // With 4 bytes or more a block, each macro tile takes its own run
        // of 32x32 blocks; a row shorter than one is padded to one.
        assert_eq!(tiled_offset_2d(32, 0, 64, 2), 1024);
        assert_eq!(tiled_offset_2d(0, 32, 20, 3), 1024);
    }

    #[test]
    fn untiling_puts_blocks_in_rows() {
        let (width, height, pitch) = (40, 8, 64);
        let mut tiled = vec![0; tiled_size_2d(pitch, height, 2)];
        // Each block holds its own linear index.
        for y in 0..height {
            for x in 0..width {
                let at = tiled_offset_2d(x, y, pitch, 1) as usize * 2;
                tiled[at..at + 2].copy_from_slice(&((y * width + x) as u16).to_le_bytes());
            }
        }
        let mut linear = vec![0; (width * height * 2) as usize];
        untile_2d(&tiled, &mut linear, width, height, pitch, 2);
        for (i, block) in linear.chunks_exact(2).enumerate() {
            assert_eq!(u16::from_le_bytes([block[0], block[1]]) as usize, i);
        }
    }

    #[test]
    fn the_movies_luma_plane_decodes() {
        // Fetch slot 0 as the intro movie draws, read in the running game.
        let fetch = TextureFetch::decode(&[
            0x0A02_4802,
            0x113B_1002,
            0x0059_E4FF,
            0x0028_1400,
            0x0000_0003,
            0x0000_0200,
        ]);
        assert_eq!(fetch.kind, TYPE_TEXTURE);
        assert_eq!(fetch.clamp, [2, 2, 2]);
        assert_eq!((fetch.pitch, fetch.tiled), (1280, false));
        assert_eq!((fetch.format, fetch.endian), (FORMAT_8, 0));
        assert_eq!(fetch.base, 0x113B_1000);
        assert_eq!((fetch.width, fetch.height), (1280, 720));
        // x from x three times, w one.
        assert_eq!([0, 1, 2, 3].map(|i| fetch.swizzle_of(i)), [0, 0, 0, 5]);
        assert_eq!((fetch.mag_filter, fetch.min_filter), (1, 1));
        assert_eq!(fetch.dimension, DIMENSION_2D);
    }

    #[test]
    fn swaps_undo() {
        let original = [1, 2, 3, 4, 5, 6, 7, 8];
        for (endian, swapped) in [
            (0, [1, 2, 3, 4, 5, 6, 7, 8]),
            (1, [2, 1, 4, 3, 6, 5, 8, 7]),
            (2, [4, 3, 2, 1, 8, 7, 6, 5]),
            (3, [3, 4, 1, 2, 7, 8, 5, 6]),
        ] {
            let mut data = original;
            unswap(endian, &mut data);
            assert_eq!(data, swapped, "endian {endian}");
        }
    }
}

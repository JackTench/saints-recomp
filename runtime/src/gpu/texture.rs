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
    /// Texels (blocks, for compressed formats) from one row to the next.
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

#[cfg(test)]
mod tests {
    use super::*;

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

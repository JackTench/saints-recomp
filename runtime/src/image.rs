//! Loading the game's executable image into guest memory.
//!
//! The image is `default.pe`, which the build scripts unpack from
//! `default.xex`: already laid out as the console loads it, so loading is a
//! single copy to its base address. It is the image the code was recompiled
//! from, so its size must match the recompiled code's.

use std::fs;
use std::io;
use std::path::Path;

use crate::layout::{PPC_IMAGE_BASE, PPC_IMAGE_SIZE};
use crate::memory::GuestMemory;

/// Commits the image's range of guest memory and copies the image in.
pub fn load(memory: &GuestMemory, path: &Path) -> io::Result<()> {
    let data = fs::read(path)
        .map_err(|err| io::Error::new(err.kind(), format!("reading {}: {err}", path.display())))?;

    if data.len() != PPC_IMAGE_SIZE as usize {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "{} is {:#X} bytes, but the code was recompiled from an image of {PPC_IMAGE_SIZE:#X}: \
                 rerun the build script",
                path.display(),
                data.len()
            ),
        ));
    }
    if !data.starts_with(b"MZ") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} is not a PE image (no MZ header)", path.display()),
        ));
    }

    memory.commit(PPC_IMAGE_BASE, PPC_IMAGE_SIZE)?;
    // SAFETY: just committed, and no guest code runs before the image loads.
    unsafe { memory.write_bytes(PPC_IMAGE_BASE, &data) };
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The image the build scripts unpack, if they have been run.
    fn extracted_image() -> Option<PathBuf> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted/default.pe");
        path.is_file().then_some(path)
    }

    #[test]
    fn loads_the_game_image() {
        // build.rs already requires the build scripts' output (build/recomp),
        // which comes with extracted/default.pe.
        let path = extracted_image().expect("extracted/default.pe: run the build script first");
        let memory = GuestMemory::reserve().unwrap();
        load(&memory, &path).unwrap();

        // SAFETY: the image range was committed by load; no guest threads.
        unsafe {
            // "MZ" at the image base.
            assert_eq!(memory.read_u32(PPC_IMAGE_BASE) >> 16, 0x4D5A);
            // The entry point from the XEX header (0x827178B0, XenonRecomp's
            // _xstart) starts with mflr r12.
            assert_eq!(memory.read_u32(0x8271_78B0), 0x7D88_02A6);
        }
    }

    #[test]
    fn rejects_an_image_of_the_wrong_size() {
        let path =
            std::env::temp_dir().join(format!("saints-recomp-test-{}.pe", std::process::id()));
        fs::write(&path, b"MZ too small").unwrap();
        let memory = GuestMemory::reserve().unwrap();
        let result = load(&memory, &path);
        fs::remove_file(&path).unwrap();
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

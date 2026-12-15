mod image;
mod layout;
mod memory;

use std::io;
use std::path::PathBuf;

use layout::{FUNCTION_TABLE_BASE, FUNCTION_TABLE_SIZE, PPC_IMAGE_BASE, PPC_IMAGE_SIZE};
use memory::GuestMemory;

/// Usage: runtime [game-directory]
///
/// The game directory holds the extracted disc and `default.pe`; it defaults
/// to `extracted`, where the build scripts put it (relative to the current
/// directory, so run from the repository root).
fn main() {
    let game_dir = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("extracted"));

    if let Err(err) = run(&game_dir) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run(game_dir: &std::path::Path) -> io::Result<()> {
    let memory = GuestMemory::reserve()
        .map_err(|err| io::Error::new(err.kind(), format!("reserving guest memory: {err}")))?;
    println!("Guest memory: 4 GiB reserved at {:p}", memory.base());

    image::load(&memory, &game_dir.join("default.pe"))?;
    println!(
        "Image:          {PPC_IMAGE_BASE:#010X}-{:#010X}",
        PPC_IMAGE_BASE + PPC_IMAGE_SIZE
    );

    // Filled in once the recompiled code is linked; until then every slot is
    // null.
    memory.commit(FUNCTION_TABLE_BASE, FUNCTION_TABLE_SIZE)?;
    println!(
        "Function table: {FUNCTION_TABLE_BASE:#010X}-{:#010X}",
        FUNCTION_TABLE_BASE + FUNCTION_TABLE_SIZE
    );
    Ok(())
}

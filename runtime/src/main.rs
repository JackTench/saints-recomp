mod function_table;
mod image;
mod layout;
mod memory;

use std::io;
use std::path::PathBuf;

use clap::Parser;

use layout::{FUNCTION_TABLE_BASE, FUNCTION_TABLE_SIZE, PPC_IMAGE_BASE, PPC_IMAGE_SIZE};
use memory::GuestMemory;

#[derive(Parser)]
struct Args {
    /// Game directory holding the extracted disc and `default.pe`.
    ///
    /// Defaults to `extracted`, where the build scripts put it (relative to
    /// the current directory, so run from the repository root).
    #[arg(default_value = "extracted")]
    game_dir: PathBuf,
}

fn main() {
    let args = Args::parse();

    if let Err(err) = run(&args.game_dir) {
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

    let functions = function_table::fill(&memory)?;
    println!(
        "Function table: {FUNCTION_TABLE_BASE:#010X}-{:#010X}, {functions} functions",
        FUNCTION_TABLE_BASE + FUNCTION_TABLE_SIZE
    );
    Ok(())
}

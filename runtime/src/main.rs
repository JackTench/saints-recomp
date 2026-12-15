mod context;
mod crash;
mod function_table;
mod image;
mod kernel;
mod layout;
mod memory;
mod xex;

use std::io;
use std::path::{Path, PathBuf};

use clap::Parser;

use kernel::thread::Start;
use layout::{FUNCTION_TABLE_BASE, FUNCTION_TABLE_SIZE, PPC_IMAGE_BASE, PPC_IMAGE_SIZE};
use memory::GuestMemory;
use xex::Xex;

#[derive(Parser)]
struct Args {
    /// Game directory holding the extracted disc and `default.pe`.
    ///
    /// Defaults to `extracted`, where the build scripts put it (relative to
    /// the current directory, so run from the repository root).
    #[arg(default_value = "extracted")]
    game_dir: PathBuf,

    /// Log every kernel and XAM call the game makes to stderr.
    #[arg(long)]
    trace_imports: bool,
}

fn main() {
    let args = Args::parse();
    kernel::abi::set_tracing(args.trace_imports);

    if let Err(err) = run(&args.game_dir) {
        eprintln!("error: {err}");
        std::process::exit(1);
    }
}

fn run(game_dir: &Path) -> io::Result<()> {
    let xex = Xex::read(&game_dir.join("default.xex"))?;
    if xex.image_base != PPC_IMAGE_BASE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "default.xex loads at {:#010X}, but the code was recompiled for {PPC_IMAGE_BASE:#010X}: \
                 rerun the build script",
                xex.image_base
            ),
        ));
    }

    let memory = GuestMemory::reserve()
        .map_err(|err| io::Error::new(err.kind(), format!("reserving guest memory: {err}")))?;
    println!("Guest memory:   4 GiB reserved at {:p}", memory.base());

    image::load(&memory, &game_dir.join("default.pe"))?;
    println!(
        "Image:          {PPC_IMAGE_BASE:#010X}-{:#010X}",
        PPC_IMAGE_BASE + PPC_IMAGE_SIZE
    );

    let functions = function_table::fill(&memory)?;
    let imports = kernel::import_functions();
    crash::install(
        memory.base(),
        function_table::functions().filter(|(_, host)| !imports.contains(host)),
    );
    println!(
        "Function table: {FUNCTION_TABLE_BASE:#010X}-{:#010X}, {functions} functions",
        FUNCTION_TABLE_BASE + FUNCTION_TABLE_SIZE
    );

    let kernel = kernel::start(memory, xex)?;
    let entry = kernel.xex.entry_point;
    println!("Entry point:    {entry:#010X}");

    let (_, main_thread) = kernel::thread::spawn(
        kernel,
        Start {
            entry,
            stack_size: kernel.xex.stack_size,
            args: [0, 0],
        },
    )?;
    main_thread
        .join()
        .map_err(|_| io::Error::other("the main guest thread panicked"))?;
    println!("The game's main thread returned.");
    Ok(())
}

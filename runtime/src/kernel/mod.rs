//! The Xbox 360 kernel and XAM, as the game sees them: the imports it calls,
//! the structures they keep in guest memory, and the state behind them.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::atomic::AtomicU32;
use std::sync::{Mutex, OnceLock};

use crate::layout::{STACK_REGION_BASE, STACK_REGION_SIZE, SYSTEM_REGION_BASE, SYSTEM_REGION_SIZE};
use crate::memory::GuestMemory;
use crate::xex::Xex;

// with_imports!, from the recompiled code's list of imports (see build.rs).
include!(concat!(env!("OUT_DIR"), "/imports.rs"));

pub mod abi;
mod achievement;
mod audio;
mod cache;
mod config;
mod content;
mod dispatcher;
mod enumerator;
mod file;
mod gpu;
mod handles;
mod heap;
mod input;
mod irql;
mod loader;
mod modules;
mod net;
mod notify;
mod objects;
mod overlapped;
mod physical;
mod profile;
mod rtl;
mod spinlock;
mod statistics;
mod status;
mod string;
mod sync;
mod table;
pub mod thread;
mod threading;
mod time;
mod title;
mod user;
mod variables;
mod vfs;
mod video;
mod vm;
mod xma;
mod xmsg;

use heap::Heap;

pub struct Kernel {
    pub memory: GuestMemory,
    pub xex: Xex,
    /// Guest thread stacks.
    stacks: Heap,
    /// The runtime's own structures in guest memory.
    system: Heap,
    /// The game's virtual allocations.
    vm: vm::Heaps,
    /// The game's physical allocations.
    physical: Heap,
    module: OnceLock<Module>,
    next_thread_id: AtomicU32,
    /// Live guest threads, by id.
    threads: Mutex<HashMap<u32, thread::ThreadInfo>>,
    /// Which dynamic TLS slots are allocated.
    tls_slots: Mutex<Vec<bool>>,
    /// What the game's handles refer to.
    handles: handles::Handles,
    /// The file namespace: devices and the links to them.
    files: vfs::Namespace,
    /// The GPU, as the video driver has set it up.
    gpu: gpu::Gpu,
}

/// The game's module, as the kernel describes it in guest memory.
pub struct Module {
    /// Module handle: the address of its loader data.
    pub handle: u32,
    /// The XEX header, as `RtlImageXexHeaderField` reads it.
    pub header: u32,
}

static KERNEL: OnceLock<Kernel> = OnceLock::new();

/// Host addresses of the functions the recompiled code calls for imports:
/// runtime code, which the function table also maps their thunks to.
pub fn import_functions() -> Vec<usize> {
    table::exports::addresses()
}

/// The kernel, once started. Imports reach it through here: the recompiled
/// code passes them only the guest registers.
pub fn get() -> &'static Kernel {
    KERNEL.get().expect("the kernel has not been started")
}

/// Starts the kernel over guest memory holding the loaded image and its
/// function table, and does the loader's work, so the entry point can run.
/// The game's files are in `game_dir` (the disc) and `data_dir` (where it
/// writes).
pub fn start(
    memory: GuestMemory,
    xex: Xex,
    game_dir: &Path,
    data_dir: &Path,
) -> io::Result<&'static Kernel> {
    let files = vfs::Namespace::new(game_dir, data_dir)?;
    let gpu = gpu::Gpu::new(&memory)?;
    let kernel = Kernel {
        memory,
        stacks: Heap::new("stack", STACK_REGION_BASE, STACK_REGION_SIZE, 0x1000),
        system: Heap::new("system", SYSTEM_REGION_BASE, SYSTEM_REGION_SIZE, 0x1000),
        vm: vm::Heaps::new(),
        physical: physical::heap(),
        module: OnceLock::new(),
        next_thread_id: AtomicU32::new(1),
        threads: Mutex::new(HashMap::new()),
        tls_slots: Mutex::new(vec![false; xex.tls.unwrap_or_default().slot_count as usize]),
        handles: handles::Handles::new(),
        files,
        gpu,
        xex,
    };
    if KERNEL.set(kernel).is_err() {
        return Err(io::Error::other("the kernel has already been started"));
    }
    let kernel = get();

    xma::start(kernel)?;
    let module = loader::describe_module(kernel)?;
    kernel.module.set(module).unwrap_or_else(|_| unreachable!());
    loader::resolve_imports(kernel)?;
    Ok(kernel)
}

impl Kernel {
    pub fn module(&self) -> &Module {
        self.module
            .get()
            .expect("the module is described before anything asks for it")
    }
}

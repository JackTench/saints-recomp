//! Guest threads. Each runs on a host thread of its own, with its own
//! context, guest stack, and the per-thread blocks the console keeps in guest
//! memory: the processor control region (PCR) that r13 points at, the kernel
//! thread object (KTHREAD), and thread-local storage.
//!
//! Offsets in these blocks are the ones the game's code reads directly (it
//! inlines GetCurrentThreadId, GetLastError and TLS access), or else Xenia's.

use std::io;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use super::Kernel;
use crate::context::{PPCContext, Reg};
use crate::function_table;

/// Processor control region: per thread here, as the game only reads the
/// fields that differ per thread.
mod pcr {
    pub const SIZE: u32 = 0x2D8;
    /// The thread's static TLS block.
    pub const TLS: u32 = 0x000;
    /// The PCR's own address.
    pub const SELF: u32 = 0x030;
    /// Highest address of the stack, and lowest.
    pub const STACK_BASE: u32 = 0x070;
    pub const STACK_LIMIT: u32 = 0x074;
    /// The KTHREAD.
    pub const CURRENT_THREAD: u32 = 0x100;
    /// u8: the hardware thread (0-5) this one runs on.
    pub const CURRENT_CPU: u32 = 0x10C;
}

/// Kernel thread object.
mod kthread {
    pub const SIZE: u32 = 0xAB0;
    /// u8: the dispatcher header's object type.
    pub const TYPE: u32 = 0x000;
    pub const THREAD_ID: u32 = 0x14C;
    /// Zero at creation, then the game's own (inlined Get/SetLastError),
    /// and Winsock's errors (WSAGetLastError reads it).
    pub const LAST_ERROR: u32 = 0x160;
}

/// Stack of the host thread a guest thread runs on. The recompiled code needs
/// far more than the guest stack: every guest call is a host call too.
const HOST_STACK_SIZE: usize = 16 << 20;

/// Space left above the initial stack pointer, for a caller's frame that
/// guest code may write into (the parameter save area).
const STACK_TOP_RESERVE: u32 = 0x100;

/// Where a new guest thread starts.
pub struct Start {
    pub entry: u32,
    pub stack_size: u32,
    /// r3 and r4 at entry.
    pub args: [u64; 2],
    /// Whether it waits to be resumed before running.
    pub suspended: bool,
    /// The hardware thread (0-5) its PCR reports from the start.
    pub processor: u8,
}

/// A guest thread just created.
pub struct Spawned {
    pub id: u32,
    pub kthread: u32,
    /// The host thread, which ends when the entry returns.
    pub host: JoinHandle<()>,
}

/// A thread's suspend count: it runs guest code only while the count is 0.
/// Only a thread created suspended is ever above 0 here, until resumed;
/// suspending a running thread is not supported.
pub struct Suspension {
    count: Mutex<u32>,
    resumed: Condvar,
}

impl Suspension {
    fn new(count: u32) -> Suspension {
        Suspension {
            count: Mutex::new(count),
            resumed: Condvar::new(),
        }
    }

    fn wait_until_resumed(&self) {
        let _count = self
            .resumed
            .wait_while(self.count.lock().unwrap(), |count| *count > 0)
            .unwrap();
    }

    /// Takes one off the count, if it is above 0, and returns what it was.
    pub fn resume(&self) -> u32 {
        let mut count = self.count.lock().unwrap();
        let previous = *count;
        if previous > 0 {
            *count -= 1;
            if *count == 0 {
                self.resumed.notify_all();
            }
        }
        previous
    }
}

/// Creates a guest thread and starts it running `start.entry`, at once or,
/// if `start.suspended`, once resumed.
pub fn spawn(kernel: &'static Kernel, start: Start) -> io::Result<Spawned> {
    let entry = function_table::lookup(&kernel.memory, start.entry).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "no recompiled function at thread entry {:#010X}",
                start.entry
            ),
        )
    })?;
    let args = start.args;
    spawn_with(
        kernel,
        start.stack_size,
        start.suspended,
        start.processor,
        move |ctx| {
            ctx.r3 = Reg(args[0]);
            ctx.r4 = Reg(args[1]);
            // SAFETY: a recompiled function, called as the recompiled code
            // calls one: with a context set up for a fresh guest thread and the
            // base of guest memory, which lives as long as the kernel.
            unsafe { entry(ctx, kernel.memory.base()) };
        },
    )
}

/// Creates a guest thread of the runtime's own, which runs `body` at once:
/// host code that can call guest functions with [`call`], as a guest thread
/// with its own stack and blocks.
pub fn spawn_host(
    kernel: &'static Kernel,
    stack_size: u32,
    body: impl FnOnce(&mut PPCContext) + Send + 'static,
) -> io::Result<Spawned> {
    spawn_with(kernel, stack_size, false, 0, body)
}

/// Calls the guest function at `function` with `args` in r3 onwards, on the
/// guest thread whose context `ctx` is, and returns r3.
pub fn call(kernel: &Kernel, ctx: &mut PPCContext, function: u32, args: &[u64]) -> u64 {
    let Some(entry) = function_table::lookup(&kernel.memory, function) else {
        eprintln!("error: calling {function:#010X}, where no recompiled function starts");
        std::process::abort();
    };
    let registers = [
        &mut ctx.r3,
        &mut ctx.r4,
        &mut ctx.r5,
        &mut ctx.r6,
        &mut ctx.r7,
        &mut ctx.r8,
        &mut ctx.r9,
        &mut ctx.r10,
    ];
    assert!(args.len() <= registers.len(), "too many arguments");
    for (register, &arg) in registers.into_iter().zip(args) {
        *register = Reg(arg);
    }
    // SAFETY: a recompiled function, called as the recompiled code calls
    // one: on a guest thread's own context, with the base of guest memory,
    // which lives as long as the kernel. It returns with r1 and r13 as
    // they were.
    unsafe { entry(ctx, kernel.memory.base()) };
    ctx.r3.0
}

/// Creates a guest thread, whose host thread runs `body` on its fresh
/// context, at once or, if `suspended`, once resumed. Its PCR reports
/// hardware thread `processor` before it runs.
fn spawn_with(
    kernel: &'static Kernel,
    stack_size: u32,
    suspended: bool,
    processor: u8,
    body: impl FnOnce(&mut PPCContext) + Send + 'static,
) -> io::Result<Spawned> {
    let id = kernel.next_thread_id.fetch_add(1, Ordering::Relaxed);
    let blocks = ThreadBlocks::create(kernel, id, stack_size)?;
    kernel
        .memory
        .store_u8(blocks.pcr + pcr::CURRENT_CPU, processor);
    let suspension = Arc::new(Suspension::new(suspended as u32));
    kernel.threads.lock().unwrap().insert(
        id,
        ThreadInfo {
            pcr: blocks.pcr,
            tls: blocks.tls,
            kthread: blocks.kthread,
            suspension: suspension.clone(),
            base_priority: 0,
            disable_boost: false,
        },
    );
    let kthread = blocks.kthread;

    let handle = std::thread::Builder::new()
        .name(format!("guest {id}"))
        .stack_size(HOST_STACK_SIZE)
        .spawn(move || {
            suspension.wait_until_resumed();
            // Here, so the context takes this host thread's FP control word.
            let mut ctx = PPCContext::new();
            ctx.r1 = Reg(u64::from(blocks.stack_top - STACK_TOP_RESERVE));
            ctx.r13 = Reg(u64::from(blocks.pcr));
            crate::crash::set_thread_context(&*ctx);
            // The thread ends when the body returns, or when it ends itself
            // (exit), which unwinds to here.
            let ended = std::panic::catch_unwind(AssertUnwindSafe(|| body(&mut ctx)));
            crate::crash::set_thread_context(std::ptr::null());
            if let Err(payload) = ended
                && !payload.is::<Exit>()
            {
                std::panic::resume_unwind(payload);
            }
            super::dispatcher::thread_ended(&kernel.memory, kthread);
        })?;
    Ok(Spawned {
        id,
        kthread,
        host: handle,
    })
}

/// What a guest thread that ends itself unwinds with, out of the guest code
/// it is running, to where its host thread started it.
struct Exit;

/// Ends the calling guest thread at once, as if its entry had returned: it
/// never returns. Its host thread unwinds through the recompiled code that
/// called this, which holds nothing that needs dropping.
pub fn exit() -> ! {
    // resume_unwind, not panic: no panic message, nor the panic hook.
    std::panic::resume_unwind(Box::new(Exit))
}

/// The hardware threads there are, one bit each in an affinity mask.
pub const HARDWARE_THREADS: u32 = 6;

/// Moves the guest thread whose KTHREAD is at `kthread` onto the hardware
/// threads in `affinity` (one bit each, not 0), and returns the bit of the
/// one it was on, or None if there is no such thread. It stays where it is
/// if that is in the mask, else it moves to the lowest one. Only the
/// hardware thread its PCR reports changes: host threads are not pinned.
pub fn set_affinity(kernel: &Kernel, kthread: u32, affinity: u32) -> Option<u32> {
    let pcr = {
        let threads = kernel.threads.lock().unwrap();
        threads
            .values()
            .find(|thread| thread.kthread == kthread)?
            .pcr
    };
    let mem = &kernel.memory;
    let current = mem.load_u8(pcr + pcr::CURRENT_CPU) as u32;
    if affinity & (1 << current) == 0 {
        mem.store_u8(pcr + pcr::CURRENT_CPU, affinity.trailing_zeros() as u8);
    }
    Some(1 << current)
}

/// Makes the guest thread whose context `ctx` is report hardware thread
/// `cpu` (0-5) from now on, as when a handler is run for an interrupt on
/// that CPU. Host threads are not pinned.
pub fn set_current_cpu(kernel: &Kernel, ctx: &PPCContext, cpu: u32) {
    kernel
        .memory
        .store_u8(ctx.r13.u32() + pcr::CURRENT_CPU, cpu as u8);
}

/// The suspend count of the guest thread whose KTHREAD is at `kthread`.
pub fn suspension_of(kernel: &Kernel, kthread: u32) -> Option<Arc<Suspension>> {
    let threads = kernel.threads.lock().unwrap();
    threads
        .values()
        .find(|thread| thread.kthread == kthread)
        .map(|thread| thread.suspension.clone())
}

/// A guest thread's blocks in guest memory.
struct ThreadBlocks {
    pcr: u32,
    tls: u32,
    kthread: u32,
    stack_top: u32,
}

impl ThreadBlocks {
    fn create(kernel: &Kernel, id: u32, stack_size: u32) -> io::Result<ThreadBlocks> {
        let mem = &kernel.memory;

        let stack_bottom = kernel.stacks.alloc(mem, stack_size, 0)?;
        let stack_top = stack_bottom + stack_size.next_multiple_of(0x1000);

        // TLS: the static block, with the image's initial data, and the
        // dynamic slots (KeTlsAlloc) in the words just below it.
        let tls = kernel.xex.tls.unwrap_or_default();
        let slots_size = (tls.slot_count * 4).next_multiple_of(16);
        let tls_block = kernel.system.alloc(mem, slots_size + tls.data_size, 0)?;
        let tls_static = tls_block + slots_size;
        let mut data = vec![0; tls.raw_data_size.min(tls.data_size) as usize];
        mem.read_bytes(tls.raw_data_address, &mut data);
        mem.write_bytes(tls_static, &data);

        let kthread = kernel.system.alloc(mem, kthread::SIZE, 0)?;
        // A dispatcher object, unsignalled until the thread ends (its
        // header's size field is left 0: the object is too big for it).
        mem.store_u8(kthread + kthread::TYPE, super::dispatcher::kind::THREAD);
        let wait_list = kthread + super::dispatcher::header::WAIT_LIST;
        mem.store_u32(wait_list, wait_list);
        mem.store_u32(wait_list + 4, wait_list);
        mem.store_u32(kthread + kthread::THREAD_ID, id);

        let pcr = kernel.system.alloc(mem, pcr::SIZE, 0)?;
        mem.store_u32(pcr + pcr::TLS, tls_static);
        mem.store_u32(pcr + pcr::SELF, pcr);
        mem.store_u32(pcr + pcr::STACK_BASE, stack_top);
        mem.store_u32(pcr + pcr::STACK_LIMIT, stack_bottom);
        mem.store_u32(pcr + pcr::CURRENT_THREAD, kthread);
        mem.store_u8(pcr + pcr::CURRENT_CPU, 0);

        Ok(ThreadBlocks {
            pcr,
            tls: tls_static,
            kthread,
            stack_top,
        })
    }
}

/// The calling guest thread's KTHREAD, read from the PCR its r13 points at.
pub fn current_kthread(mem: &crate::memory::GuestMemory, ctx: &PPCContext) -> u32 {
    mem.load_u32(ctx.r13.u32() + pcr::CURRENT_THREAD)
}

/// Sets the calling guest thread's last error, as SetLastError does (and
/// Winsock, for WSAGetLastError).
pub fn set_last_error(mem: &crate::memory::GuestMemory, ctx: &PPCContext, error: u32) {
    mem.store_u32(current_kthread(mem, ctx) + kthread::LAST_ERROR, error);
}

/// The calling guest thread's static TLS block, read from its PCR. Dynamic
/// TLS slot `n` is the word at `- (n + 1) * 4` from it.
pub fn current_tls(mem: &crate::memory::GuestMemory, ctx: &PPCContext) -> u32 {
    mem.load_u32(ctx.r13.u32() + pcr::TLS)
}

/// Guest address of dynamic TLS slot `index` for the thread whose static
/// TLS block is at `tls`.
pub fn tls_slot(tls: u32, index: u32) -> u32 {
    tls - (index + 1) * 4
}

/// A live guest thread, as the kernel keeps track of it.
pub struct ThreadInfo {
    pub pcr: u32,
    pub tls: u32,
    pub kthread: u32,
    pub suspension: Arc<Suspension>,
    /// As `KeSetBasePriorityThread` last set it.
    pub base_priority: i32,
    /// As `KeSetDisableBoostThread` last set it.
    pub disable_boost: bool,
}

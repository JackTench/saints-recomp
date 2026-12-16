//! Reports crashes: a fault in guest code (or in the runtime) prints what it
//! was, where in guest memory, and where in the game, before the program
//! dies. Without this a fault on Windows ends the process with no output.
//!
//! The report gives the recompiled function the host PC is in, if it is in
//! one, and the faulting thread's guest return address (lr), which every `bl`
//! updates: the caller of the import that faulted, when the PC is in the
//! runtime's own code.
//! After reporting, the fault goes on to whatever handled it before (Rust's
//! stack overflow report, or the system's default), so the process still
//! ends as it would have.

use std::cell::Cell;
use std::fmt::{self, Write};
use std::ptr;
use std::sync::OnceLock;

use crate::context::PPCContext;
use crate::memory::GUEST_MEMORY_SIZE;

thread_local! {
    /// The context of the guest thread running on this host thread.
    static CONTEXT: Cell<*const PPCContext> = const { Cell::new(ptr::null()) };
}

struct Info {
    /// Host address of guest memory.
    guest_base: usize,
    /// Every recompiled function as (host address, guest address), by host
    /// address.
    functions: Vec<(usize, u32)>,
}

static INFO: OnceLock<Info> = OnceLock::new();

/// Installs the crash reporter for guest memory at `guest_base` and the
/// recompiled functions, as (guest address, host address).
pub fn install(guest_base: *mut u8, functions: impl Iterator<Item = (u32, usize)>) {
    let mut functions: Vec<(usize, u32)> = functions.map(|(guest, host)| (host, guest)).collect();
    functions.sort_unstable();
    if INFO
        .set(Info {
            guest_base: guest_base as usize,
            functions,
        })
        .is_ok()
    {
        sys::install();
    }
}

/// Records that the calling host thread runs the guest thread with this
/// context, until it ends.
pub fn set_thread_context(ctx: *const PPCContext) {
    CONTEXT.with(|c| c.set(ctx));
}

/// Writes the report into a fixed buffer: the handlers may not allocate.
fn report(out: &mut Buffer, what: &str, pc: Option<usize>, address: Option<(usize, Option<bool>)>) {
    let thread = std::thread::current();
    let _ = write!(
        out,
        "\nfatal: {what} on thread '{}'",
        thread.name().unwrap_or("unnamed")
    );
    let Some(info) = INFO.get() else {
        out.push("\n");
        return;
    };

    if let Some((address, write)) = address {
        let access = match write {
            Some(true) => "writing",
            Some(false) => "reading",
            None => "accessing",
        };
        let _ = write!(out, "\n       {access} host {address:#X}");
        if let Some(offset) = address.checked_sub(info.guest_base) {
            match crate::layout::guest_address(offset) {
                Some(guest) => {
                    let _ = write!(out, " = guest {guest:#010X}");
                }
                None if offset < GUEST_MEMORY_SIZE + crate::layout::HOST_TAIL_SIZE => {
                    out.push(" (in guest memory, at no guest address)");
                }
                None => {}
            }
        }
    }
    if let Some(pc) = pc {
        let _ = write!(out, "\n       host pc {pc:#X}");
        // The function with the highest start at or below the PC, if another
        // starts after it: recompiled code is contiguous, and the runtime's
        // own code lies outside it.
        let index = info.functions.partition_point(|&(host, _)| host <= pc);
        if index > 0 && index < info.functions.len() {
            let (host, guest) = info.functions[index - 1];
            let _ = write!(out, ", in recompiled sub_{guest:08X} + {:#X}", pc - host);
        } else {
            out.push(", not in recompiled code");
        }
    }
    let ctx = CONTEXT.with(|c| c.get());
    if ctx.is_null() {
        out.push("\n       not a guest thread");
    } else {
        // SAFETY: set by the guest thread's own host thread, which is the one
        // reporting, while its context is alive.
        let lr = unsafe { (*ctx).lr };
        let _ = write!(out, "\n       guest lr {:#010X}", lr as u32);
    }
    out.push("\n");
}

struct Buffer {
    bytes: [u8; 1024],
    len: usize,
}

impl Buffer {
    fn new() -> Buffer {
        Buffer {
            bytes: [0; 1024],
            len: 0,
        }
    }

    fn push(&mut self, s: &str) {
        let n = s.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl fmt::Write for Buffer {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.push(s);
        Ok(())
    }
}

#[cfg(unix)]
mod sys {
    use super::{Buffer, report};
    use std::mem;
    use std::ptr;
    use std::sync::Mutex;

    const SIGNALS: [libc::c_int; 4] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE];

    /// The actions installed before ours, which ours hands each fault on to.
    static PREVIOUS: Mutex<Vec<(libc::c_int, libc::sigaction)>> = Mutex::new(Vec::new());

    pub fn install() {
        let mut previous = PREVIOUS.lock().unwrap();
        for signal in SIGNALS {
            // SAFETY: a zeroed sigaction is valid; we fill in the handler,
            // flags and an empty mask. SA_ONSTACK runs it on the alternate
            // stack Rust gives every thread, so it works on stack overflow.
            unsafe {
                let mut action: libc::sigaction = mem::zeroed();
                action.sa_sigaction = handler as *const () as usize;
                action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
                libc::sigemptyset(&mut action.sa_mask);
                let mut old: libc::sigaction = mem::zeroed();
                if libc::sigaction(signal, &action, &mut old) == 0 {
                    previous.push((signal, old));
                }
            }
        }
    }

    extern "C" fn handler(
        signal: libc::c_int,
        info: *mut libc::siginfo_t,
        ucontext: *mut libc::c_void,
    ) {
        let what = match signal {
            libc::SIGSEGV => "segmentation fault (SIGSEGV)",
            libc::SIGBUS => "bus error (SIGBUS)",
            libc::SIGILL => "illegal instruction (SIGILL)",
            libc::SIGFPE => "arithmetic exception (SIGFPE)",
            _ => "signal",
        };
        // SAFETY: the kernel passes a valid siginfo for SA_SIGINFO handlers.
        let address = unsafe { (*info).si_addr() } as usize;
        let mut out = Buffer::new();
        report(&mut out, what, pc(ucontext), Some((address, None)));
        // SAFETY: write(2) is async-signal-safe; the buffer is ours.
        unsafe { libc::write(2, out.as_bytes().as_ptr().cast(), out.len) };

        // Hand the fault on: put the previous action back and return, which
        // runs the faulting instruction again, and it faults into that.
        // try_lock: the lock is only held during install, before any guest
        // code runs, but a signal handler must never block.
        if let Ok(previous) = PREVIOUS.try_lock() {
            for (s, old) in previous.iter() {
                if *s == signal {
                    // SAFETY: restoring an action sigaction gave us.
                    unsafe { libc::sigaction(signal, old, ptr::null_mut()) };
                    return;
                }
            }
        }
        // SAFETY: as a last resort, the default action, which ends the
        // process when the instruction faults again.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn pc(ucontext: *mut libc::c_void) -> Option<usize> {
        // SAFETY: the kernel passes a valid ucontext for SA_SIGINFO handlers.
        let uc = unsafe { &*(ucontext as *const libc::ucontext_t) };
        Some(uc.uc_mcontext.gregs[libc::REG_RIP as usize] as usize)
    }

    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    fn pc(ucontext: *mut libc::c_void) -> Option<usize> {
        // SAFETY: as above.
        let uc = unsafe { &*(ucontext as *const libc::ucontext_t) };
        Some(uc.uc_mcontext.pc as usize)
    }

    #[cfg(not(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    )))]
    fn pc(_ucontext: *mut libc::c_void) -> Option<usize> {
        None
    }
}

#[cfg(windows)]
mod sys {
    use super::{Buffer, report};
    use std::fmt::Write as _;
    use std::io::Write as _;
    use windows_sys::Win32::Foundation::{
        EXCEPTION_ACCESS_VIOLATION, EXCEPTION_ILLEGAL_INSTRUCTION, EXCEPTION_INT_DIVIDE_BY_ZERO,
        EXCEPTION_PRIV_INSTRUCTION, EXCEPTION_STACK_OVERFLOW,
    };
    use windows_sys::Win32::System::Diagnostics::Debug::{
        EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS, SetUnhandledExceptionFilter,
    };

    pub fn install() {
        // SAFETY: installs a process-wide filter; filter is a valid one for
        // the program's whole life.
        unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    }

    /// Runs for any exception nothing else handles, on the faulting thread,
    /// just before the process ends.
    unsafe extern "system" fn filter(pointers: *const EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes valid exception pointers.
        let record = unsafe { &*(*pointers).ExceptionRecord };
        let code = record.ExceptionCode;
        let what = match code {
            EXCEPTION_ACCESS_VIOLATION => "access violation",
            EXCEPTION_ILLEGAL_INSTRUCTION => "illegal instruction",
            EXCEPTION_PRIV_INSTRUCTION => "privileged instruction",
            EXCEPTION_INT_DIVIDE_BY_ZERO => "integer division by zero",
            EXCEPTION_STACK_OVERFLOW => "stack overflow",
            _ => "unhandled exception",
        };
        // For access violations: [0] is 0 for a read, 1 for a write, 8 for
        // executing; [1] is the address.
        let address =
            (code == EXCEPTION_ACCESS_VIOLATION && record.NumberParameters >= 2).then(|| {
                (
                    record.ExceptionInformation[1],
                    Some(record.ExceptionInformation[0] == 1),
                )
            });
        let mut out = Buffer::new();
        report(
            &mut out,
            what,
            Some(record.ExceptionAddress as usize),
            address,
        );
        let _ = writeln!(out, "       exception code {:#010X}", code as u32);
        let _ = std::io::stderr().write_all(out.as_bytes());
        EXCEPTION_CONTINUE_SEARCH
    }
}

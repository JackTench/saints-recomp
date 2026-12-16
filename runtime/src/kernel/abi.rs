//! How imports are called: the guest's calling convention, seen from Rust.
//!
//! The recompiled code calls an import as it calls any guest function, with
//! the guest registers in a `PPCContext`. Integer and pointer arguments are in
//! r3-r10, then on the stack; the result goes in r3. The [`imports!`] macro
//! turns a Rust function with typed arguments into one that takes the
//! context, and traces the call when `--trace-imports` is on.

use std::fmt::Write;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::context::PPCContext;
use crate::memory::GuestMemory;

static TRACE: AtomicBool = AtomicBool::new(false);

/// Logs every import call (name, arguments, result, caller) to stderr.
pub fn set_tracing(on: bool) {
    TRACE.store(on, Ordering::Relaxed);
}

pub fn tracing() -> bool {
    TRACE.load(Ordering::Relaxed)
}

/// What an import's body works with: the calling thread's registers and
/// guest memory.
pub struct Cx<'a> {
    pub ctx: &'a mut PPCContext,
    pub mem: &'static GuestMemory,
}

impl<'a> Cx<'a> {
    pub fn new(ctx: &'a mut PPCContext) -> Cx<'a> {
        Cx {
            ctx,
            mem: &super::get().memory,
        }
    }

    /// The raw 64-bit value of integer argument `index` (from 0).
    pub fn arg(&self, index: usize) -> u64 {
        match index {
            0..8 => self.ctx.gpr(3 + index).0,
            // The ninth argument on is in the caller's parameter save area,
            // one 8-byte big-endian slot each from r1 + 0x50; 32-bit values
            // are the low word, at + 4. (As Xenia reads them.)
            _ => {
                let slot = self.ctx.r1.u32() + 0x50 + (index as u32 - 8) * 8;
                self.mem.load_u64(slot)
            }
        }
    }
}

/// A type an import can take as an argument.
pub trait Arg: Sized {
    fn from_reg(value: u64) -> Self;
    fn trace(&self, out: &mut String);
}

/// A type an import can return in r3.
pub trait Ret {
    fn into_reg(self) -> Option<u64>;
}

macro_rules! int_abi {
    ($($t:ty),*) => {$(
        impl Arg for $t {
            fn from_reg(value: u64) -> Self {
                value as $t
            }
            fn trace(&self, out: &mut String) {
                let _ = write!(out, "{:#X}", self);
            }
        }
        impl Ret for $t {
            fn into_reg(self) -> Option<u64> {
                // Zero-extended, as the console's kernel returns 32-bit
                // results; the guest compares their low word.
                Some(self as u64)
            }
        }
    )*};
}
int_abi!(u8, u16, u32, u64);

impl Arg for i32 {
    fn from_reg(value: u64) -> Self {
        value as i32
    }
    fn trace(&self, out: &mut String) {
        let _ = write!(out, "{self}");
    }
}

impl Ret for i32 {
    fn into_reg(self) -> Option<u64> {
        Some(self as u32 as u64)
    }
}

impl Arg for bool {
    fn from_reg(value: u64) -> Self {
        value as u32 != 0
    }
    fn trace(&self, out: &mut String) {
        let _ = write!(out, "{self}");
    }
}

impl Ret for bool {
    fn into_reg(self) -> Option<u64> {
        Some(self as u64)
    }
}

/// A guest pointer to a NUL-terminated string, traced as its text.
#[derive(Clone, Copy)]
pub struct CStrPtr(pub u32);

impl Arg for CStrPtr {
    fn from_reg(value: u64) -> Self {
        CStrPtr(value as u32)
    }
    fn trace(&self, out: &mut String) {
        let _ = write!(out, "{:#X}", self.0);
        if self.0 != 0 {
            let text = super::string::read_c_string(&super::get().memory, self.0);
            let _ = write!(out, " {:?}", String::from_utf8_lossy(&text));
        }
    }
}

/// A guest pointer to an `ANSI_STRING`, traced as its text.
#[derive(Clone, Copy)]
pub struct AnsiStringPtr(pub u32);

impl Arg for AnsiStringPtr {
    fn from_reg(value: u64) -> Self {
        AnsiStringPtr(value as u32)
    }
    fn trace(&self, out: &mut String) {
        let _ = write!(out, "{:#X}", self.0);
        if self.0 != 0 {
            let text = super::string::read_ansi_string(&super::get().memory, self.0);
            let _ = write!(out, " {:?}", String::from_utf8_lossy(&text));
        }
    }
}

/// A guest pointer to an `OBJECT_ATTRIBUTES`, traced with the object's root
/// directory and name.
#[derive(Clone, Copy)]
pub struct ObjectAttributesPtr(pub u32);

impl Arg for ObjectAttributesPtr {
    fn from_reg(value: u64) -> Self {
        ObjectAttributesPtr(value as u32)
    }
    fn trace(&self, out: &mut String) {
        let _ = write!(out, "{:#X}", self.0);
        if self.0 != 0 {
            let mem = &super::get().memory;
            let attributes = super::objects::ObjectAttributes::read(mem, self.0);
            if attributes.root_directory != 0 {
                let _ = write!(out, " root={:#X}", attributes.root_directory);
            }
            if attributes.name != 0 {
                let text = super::string::read_ansi_string(mem, attributes.name);
                let _ = write!(out, " {:?}", String::from_utf8_lossy(&text));
            }
        }
    }
}

impl Ret for () {
    fn into_reg(self) -> Option<u64> {
        None
    }
}

/// Stores an import's result and, when tracing, logs the call.
pub fn finish(cx: &mut Cx, name: &str, args: &[(&str, &dyn Fn(&mut String))], result: impl Ret) {
    let value = result.into_reg();
    if let Some(value) = value {
        cx.ctx.r3.0 = value;
    }
    trace(cx, name, args, value);
}

/// When tracing, logs a call to an import, with its result if it has one.
pub fn trace(cx: &Cx, name: &str, args: &[(&str, &dyn Fn(&mut String))], value: Option<u64>) {
    if tracing() {
        let mut line = String::new();
        let _ = write!(line, "[{}] {name}(", thread_label());
        for (i, (arg, trace)) in args.iter().enumerate() {
            if i > 0 {
                line.push_str(", ");
            }
            let _ = write!(line, "{arg}=");
            trace(&mut line);
        }
        line.push(')');
        if let Some(value) = value {
            let _ = write!(line, " = {value:#X}");
        }
        let _ = write!(line, " from {:#010X}", cx.ctx.lr as u32);
        eprintln!("{line}");
    }
}

/// What every import without an implementation does: report the call and
/// stop the program.
pub fn unimplemented(name: &str, ctx: &PPCContext) -> ! {
    let args: Vec<String> = (3..=10)
        .map(|r| format!("r{r}={:#X}", ctx.gpr(r).0))
        .collect();
    eprintln!(
        "error: unimplemented import {name} on [{}], called from {:#010X}\n       {}",
        thread_label(),
        ctx.lr as u32,
        args.join(" ")
    );
    std::process::abort();
}

fn thread_label() -> String {
    std::thread::current().name().unwrap_or("host").to_string()
}

/// Defines imports from functions with typed arguments. Each becomes a
/// function that takes the guest context, reads the arguments from it in
/// order, runs the body, stores the result in r3 and traces the call:
///
/// ```ignore
/// imports! {
///     fn KeTlsGetValue(cx, index: u32) -> u32 { ... }
/// }
/// ```
///
/// `cx` names the [`Cx`] the body can use. The function's name must be the
/// import's, and it must be listed in kernel/table.rs to take effect.
macro_rules! imports {
    ($(
        $(#[$attr:meta])*
        fn $name:ident($cx:ident $(, $arg:ident: $ty:ty)* $(,)?) $(-> $ret:ty)? { $($body:tt)* }
    )*) => {$(
        $(#[$attr])*
        #[allow(non_snake_case, unused_assignments, unused_variables)]
        pub fn $name(ctx: &mut $crate::context::PPCContext, _base: *mut u8) {
            #[allow(unused_mut)]
            let mut $cx = $crate::kernel::abi::Cx::new(ctx);
            #[allow(unused_mut, unused_variables)]
            let mut index = 0;
            $(
                let $arg = <$ty as $crate::kernel::abi::Arg>::from_reg($cx.arg(index));
                index += 1;
            )*
            #[allow(unused_mut, clippy::redundant_closure_call)]
            let result = (|$cx: &mut $crate::kernel::abi::Cx| $(-> $ret)? { $($body)* })(&mut $cx);
            $crate::kernel::abi::finish(
                &mut $cx,
                stringify!($name),
                &[$((
                    stringify!($arg),
                    &|out: &mut String| $crate::kernel::abi::Arg::trace(&$arg, out),
                )),*],
                result,
            );
        }
    )*};
}
pub(crate) use imports;

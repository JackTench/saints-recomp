//! The guest CPU state: a mirror of XenonRecomp's `PPCContext`
//! (ppc_context.h), which every recompiled function takes by reference.
//!
//! The layout must match the C++ exactly. It is the full context, with every
//! register in it: build.rs refuses recompiled code built with any of the
//! optimisations that move registers out of the context, and a test checks
//! the offsets against the C++ compiler's.

#[cfg(not(target_endian = "little"))]
compile_error!("Reg reads a C++ union's narrow members as its low bits: little-endian hosts only");

/// A recompiled function, as the function table holds it: XenonRecomp's
/// `PPCFunc`. The C++ takes the context by reference, which has the ABI of a
/// pointer; the second argument is the host address of guest memory.
/// A recompiled function. "C-unwind": a guest thread that ends itself
/// (`ExTerminateThread`) unwinds out through the recompiled code.
pub type GuestFn = unsafe extern "C-unwind" fn(ctx: &mut PPCContext, base: *mut u8);

/// A 64-bit integer or floating-point register (`PPCRegister`). The C++ union
/// reads its narrower members from its first bytes: the low bits here.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Reg(pub u64);

impl Reg {
    pub fn u32(self) -> u32 {
        self.0 as u32
    }
}

/// `PPCXERRegister`: one byte per flag.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Xer {
    pub so: u8,
    pub ov: u8,
    pub ca: u8,
}

/// `PPCCRRegister`: one condition register field, a byte per bit.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct CrField {
    pub lt: u8,
    pub gt: u8,
    pub eq: u8,
    pub so: u8,
}

/// `PPCFPSCRRegister`: the host's floating-point control word (MXCSR on
/// x86-64, FPCR on AArch64), which the recompiled code caches here and
/// writes back when the guest changes rounding or denormal handling.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Fpscr {
    pub csr: u32,
}

/// A 128-bit vector register (`PPCVRegister`).
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default)]
pub struct VReg(pub [u8; 16]);

/// `PPCContext`, with every optional register present. The GPRs are in the
/// C++ order: r3 first, then r0..r31 without it.
#[repr(C, align(64))]
pub struct PPCContext {
    pub r3: Reg,
    pub r0: Reg,
    pub r1: Reg,
    pub r2: Reg,
    pub r4: Reg,
    pub r5: Reg,
    pub r6: Reg,
    pub r7: Reg,
    pub r8: Reg,
    pub r9: Reg,
    pub r10: Reg,
    pub r11: Reg,
    pub r12: Reg,
    pub r13: Reg,
    pub r14: Reg,
    pub r15: Reg,
    pub r16: Reg,
    pub r17: Reg,
    pub r18: Reg,
    pub r19: Reg,
    pub r20: Reg,
    pub r21: Reg,
    pub r22: Reg,
    pub r23: Reg,
    pub r24: Reg,
    pub r25: Reg,
    pub r26: Reg,
    pub r27: Reg,
    pub r28: Reg,
    pub r29: Reg,
    pub r30: Reg,
    pub r31: Reg,
    /// The guest return address, kept up to date by every `bl`, though the
    /// recompiled code returns with host returns.
    pub lr: u64,
    pub ctr: Reg,
    pub xer: Xer,
    pub reserved: Reg,
    pub msr: u32,
    pub cr: [CrField; 8],
    pub fpscr: Fpscr,
    pub f: [Reg; 32],
    pub v: [VReg; 128],
}

impl PPCContext {
    /// A context as the C++ constructs one (all zero but the MSR), with the
    /// calling host thread's floating-point control word. Create it on the
    /// thread that will run it.
    pub fn new() -> Box<PPCContext> {
        // SAFETY: every field is a plain integer or an array of them, for
        // which all zero bits is a valid value.
        let mut ctx: Box<PPCContext> = unsafe { Box::new_zeroed().assume_init() };
        // The C++ default member initializer.
        ctx.msr = 0x200A000;
        // The recompiled code ORs flags into this cached copy and writes it to
        // the host control register: it must start as the real value, or the
        // first write clears the host's exception masks.
        ctx.fpscr.csr = host_fp_control();
        ctx
    }

    /// GPR `n` (0-31).
    pub fn gpr(&self, n: usize) -> Reg {
        match n {
            0 => self.r0,
            1 => self.r1,
            2 => self.r2,
            3 => self.r3,
            4 => self.r4,
            5 => self.r5,
            6 => self.r6,
            7 => self.r7,
            8 => self.r8,
            9 => self.r9,
            10 => self.r10,
            11 => self.r11,
            12 => self.r12,
            13 => self.r13,
            14 => self.r14,
            15 => self.r15,
            16 => self.r16,
            17 => self.r17,
            18 => self.r18,
            19 => self.r19,
            20 => self.r20,
            21 => self.r21,
            22 => self.r22,
            23 => self.r23,
            24 => self.r24,
            25 => self.r25,
            26 => self.r26,
            27 => self.r27,
            28 => self.r28,
            29 => self.r29,
            30 => self.r30,
            31 => self.r31,
            _ => panic!("no GPR r{n}"),
        }
    }
}

/// The calling thread's floating-point control word, as
/// `PPCFPSCRRegister::getcsr` reads it.
fn host_fp_control() -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        let mut csr: u32 = 0;
        // SAFETY: stmxcsr only stores the control register to the pointer.
        unsafe {
            std::arch::asm!("stmxcsr [{}]", in(reg) &mut csr, options(nostack, preserves_flags))
        };
        csr
    }
    #[cfg(target_arch = "aarch64")]
    {
        let fpcr: u64;
        // SAFETY: reading FPCR has no side effects.
        unsafe { std::arch::asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack)) };
        fpcr as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{CStr, c_char};
    use std::mem::{align_of, offset_of, size_of};

    #[repr(C)]
    struct Field {
        name: *const c_char,
        offset: usize,
    }

    #[repr(C)]
    struct ContextLayout {
        size: usize,
        align: usize,
        fields: *const Field,
    }

    // From runtime/native/context.cpp.
    unsafe extern "C" {
        fn saints_recomp_context_layout() -> *const ContextLayout;
    }

    /// The offset of the named register in the Rust mirror.
    fn rust_offset(name: &str) -> usize {
        let indexed = |prefix: &str| name.strip_prefix(prefix)?.parse::<usize>().ok();
        if let Some(n) = indexed("v") {
            return offset_of!(PPCContext, v) + n * size_of::<VReg>();
        }
        if let Some(n) = indexed("f") {
            return offset_of!(PPCContext, f) + n * size_of::<Reg>();
        }
        if let Some(n) = indexed("cr") {
            return offset_of!(PPCContext, cr) + n * size_of::<CrField>();
        }
        macro_rules! gprs {
            ($($r:ident)*) => {
                match name {
                    $(stringify!($r) => return offset_of!(PPCContext, $r),)*
                    _ => {}
                }
            };
        }
        gprs!(r0 r1 r2 r3 r4 r5 r6 r7 r8 r9 r10 r11 r12 r13 r14 r15 r16 r17 r18
              r19 r20 r21 r22 r23 r24 r25 r26 r27 r28 r29 r30 r31);
        match name {
            "lr" => offset_of!(PPCContext, lr),
            "ctr" => offset_of!(PPCContext, ctr),
            "xer" => offset_of!(PPCContext, xer),
            "reserved" => offset_of!(PPCContext, reserved),
            "msr" => offset_of!(PPCContext, msr),
            "fpscr" => offset_of!(PPCContext, fpscr),
            _ => panic!("the C++ layout lists {name}, which the Rust mirror does not have"),
        }
    }

    #[test]
    fn matches_the_cpp_layout() {
        // SAFETY: a pointer to a static, whose field list ends with a null
        // name; the names are string literals.
        let layout = unsafe { &*saints_recomp_context_layout() };
        assert_eq!(size_of::<PPCContext>(), layout.size, "size");
        assert_eq!(align_of::<PPCContext>(), layout.align, "alignment");

        let mut checked = 0;
        let mut field = layout.fields;
        loop {
            // SAFETY: as above; we stop at the terminator.
            let entry = unsafe { &*field };
            if entry.name.is_null() {
                break;
            }
            // SAFETY: as above.
            let name = unsafe { CStr::from_ptr(entry.name) }.to_str().unwrap();
            assert_eq!(rust_offset(name), entry.offset, "offset of {name}");
            checked += 1;
            // SAFETY: not past the terminator.
            field = unsafe { field.add(1) };
        }
        assert!(checked > 20);
    }

    #[test]
    fn new_context_has_the_cpp_defaults() {
        let ctx = PPCContext::new();
        assert_eq!(ctx.msr, 0x200A000);
        assert_eq!(ctx.r1, Reg(0));
        // Real control words are never zero: x86-64 masks every exception by
        // default, and the test harness does not change that.
        #[cfg(target_arch = "x86_64")]
        assert_eq!(ctx.fpscr.csr & 0x1F80, 0x1F80);
    }
}

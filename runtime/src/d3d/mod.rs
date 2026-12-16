//! The runtime's replacement for parts of the game's statically linked
//! Direct3D, hooked into the recompiled code.
//!
//! # Hooking a guest function
//!
//! XenonRecomp emits every guest function as `__imp__sub_XXXXXXXX`, with a
//! weak alias `sub_XXXXXXXX` that every call site and the function table use.
//! Defining `sub_XXXXXXXX` here, as a strong symbol, replaces the function
//! everywhere; the hook can still run the original as `__imp__sub_XXXXXXXX`.
//! [`guest_hook!`] declares both halves.
//!
//! The addresses come from the D3D survey (Ghidra and the recompiled code);
//! each hook says what it found there.

/// Replaces the guest function at a fixed address (given as XenonRecomp
/// spells it in symbol names: upper-case hex, no `0x`) with a Rust function,
/// and declares the recompiled original so the hook can call it:
///
/// ```ignore
/// guest_hook! {
///     /// What the function is.
///     "825D11B8" => fn init_vertex_shader(ctx, base) calls original_init {
///         ...
///         unsafe { original_init(ctx, base) };
///     }
/// }
/// ```
macro_rules! guest_hook {
    (
        $(#[$meta:meta])*
        $address:literal => fn $name:ident($ctx:ident, $base:ident) calls $original:ident $body:block
    ) => {
        unsafe extern "C-unwind" {
            #[link_name = concat!("__imp__sub_", $address)]
            fn $original(ctx: &mut $crate::context::PPCContext, base: *mut u8);
        }

        $(#[$meta])*
        #[unsafe(export_name = concat!("sub_", $address))]
        extern "C-unwind" fn $name($ctx: &mut $crate::context::PPCContext, $base: *mut u8) $body
    };
}

pub mod capture;
pub mod census;
pub mod device;
pub mod draws;
pub mod shaders;
pub mod spirv;
pub mod wait;

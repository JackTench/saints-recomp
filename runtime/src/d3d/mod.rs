//! The runtime's replacement for parts of the game's statically linked
//! Direct3D, hooked into the recompiled code.
//!
//! The functions are replaced with [`guest_hook!`] (see [`crate::hook`]).
//! The addresses come from the D3D survey (Ghidra and the recompiled code);
//! each hook says what it found there.

pub mod capture;
pub mod census;
mod command_buffers;
mod constants;
pub mod device;
pub mod draws;
pub mod shaders;
pub mod spirv;
pub mod wait;

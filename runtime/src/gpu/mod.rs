//! The GPU, as the runtime models it: the command processor that reads the
//! commands Direct3D writes (see [`command_processor`]), the packet format
//! (see [`pm4`]), the registers (see [`registers`]), the texture fetch
//! constants shaders sample through (see [`texture`]) and the display's
//! vertical blank (see [`vblank`]), which paces frames.
//!
//! Nothing draws yet: the command processor carries out what the CPU waits
//! on (register and memory writes, fences, the read pointer) and skips
//! drawing.

pub mod command_processor;
pub mod pm4;
pub mod registers;
pub mod texture;
pub mod vblank;

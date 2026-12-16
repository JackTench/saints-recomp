//! The GPU, as the runtime models it: the command processor that reads the
//! commands Direct3D writes (see [`command_processor`]), the packet format
//! (see [`pm4`]) and the registers (see [`registers`]).
//!
//! Nothing draws yet: the command processor carries out what the CPU waits
//! on (register and memory writes, fences, the read pointer) and skips
//! drawing.

pub mod command_processor;
pub mod pm4;
pub mod registers;

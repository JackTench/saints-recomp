mod memory;

use memory::{GUEST_MEMORY_SIZE, GuestMemory};

fn main() {
    let memory = match GuestMemory::reserve() {
        Ok(memory) => memory,
        Err(err) => {
            eprintln!("error: could not reserve {GUEST_MEMORY_SIZE:#x} bytes of guest memory: {err}");
            std::process::exit(1);
        }
    };
    println!(
        "Guest memory: {GUEST_MEMORY_SIZE:#x} bytes reserved at {:p}",
        memory.base()
    );
}

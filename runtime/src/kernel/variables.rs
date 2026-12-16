//! The kernel's exported variables the game imports: the loader puts each
//! one's guest address in the image's import slot for it. Contents follow
//! Xenia's.

use std::io;
use std::time::{Duration, Instant};

use super::Kernel;
use crate::xex::ImportLibrary;

/// Creates the variable with this ordinal in `library` and returns its guest
/// address.
pub fn create(kernel: &'static Kernel, library: &ImportLibrary, ordinal: u16) -> io::Result<u32> {
    let mem = &kernel.memory;
    let alloc = |size: u32| kernel.system.alloc(mem, size, 0);
    let unknown = || {
        io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "the game imports variable {ordinal:#06X} from {}, which the runtime does not provide",
                library.name
            ),
        )
    };
    if library.name != "xboxkrnl.exe" {
        return Err(unknown());
    }

    let address = match ordinal {
        // ExThreadObjectType: identifies thread objects to
        // ObReferenceObjectByHandle; only its address matters.
        0x001B => {
            let object_type = alloc(0x40)?;
            let _ = super::objects::THREAD_OBJECT_TYPE.set(object_type);
            object_type
        }
        // KeDebugMonitorData, KeCertMonitorData: no debugger.
        0x0059 | 0x0266 => alloc(0x100)?,
        // KeTimeStampBundle: kept current by a host thread.
        0x00AD => {
            let bundle = alloc(TimeStampBundle::SIZE)?;
            TimeStampBundle::start(kernel, bundle)?;
            bundle
        }
        // XboxKrnlVersion: {u16 major, minor, build; u8 approval, qfe}, as the
        // version the game was built against.
        0x0158 => {
            let version = alloc(8)?;
            let v = library.version;
            mem.store_u16(version, (v >> 28) as u16);
            mem.store_u16(version + 2, ((v >> 24) & 0xF) as u16);
            mem.store_u16(version + 4, ((v >> 8) & 0xFFFF) as u16);
            mem.store_u8(version + 6, 0x80);
            mem.store_u8(version + 7, (v & 0xFF) as u8);
            version
        }
        // XexExecutableModuleHandle: holds the module handle.
        0x0193 => {
            let slot = alloc(4)?;
            mem.store_u32(slot, kernel.module().handle);
            slot
        }
        // ExLoadedCommandLine: the title's command line, quoted.
        0x01AE => {
            let line = alloc(0x400)?;
            mem.write_bytes(line, b"\"default.xex\"\0");
            line
        }
        // VdGlobalDevice: Direct3D's device pointer, which it sets itself.
        0x01BE => alloc(4)?,
        // VdGpuClockInMHz.
        0x01C0 => {
            let clock = alloc(4)?;
            mem.store_u32(clock, 500);
            clock
        }
        // VdHSIOCalibrationLock: a critical section, free.
        0x01C1 => {
            let lock = alloc(0x1C)?;
            super::rtl::init_critical_section(mem, lock, 0);
            lock
        }
        _ => return Err(unknown()),
    };
    Ok(address)
}

/// `KE_TIME_STAMP_BUNDLE`: `{u64 interrupt time, u64 system time,
/// u32 tick count, u32 padding}`, which the console's kernel updates every
/// millisecond and the game reads without a call.
struct TimeStampBundle;

impl TimeStampBundle {
    const SIZE: u32 = 0x18;
    const PERIOD: Duration = Duration::from_millis(1);

    fn start(kernel: &'static Kernel, bundle: u32) -> io::Result<()> {
        let boot = Instant::now();
        Self::update(kernel, bundle, boot);
        std::thread::Builder::new()
            .name("timestamps".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(Self::PERIOD);
                    Self::update(kernel, bundle, boot);
                }
            })?;
        Ok(())
    }

    fn update(kernel: &Kernel, bundle: u32, boot: Instant) {
        let mem = &kernel.memory;
        let uptime = boot.elapsed();
        // 100 ns units since boot, and system time.
        let interrupt_time = (uptime.as_nanos() / 100) as u64;
        mem.store_u64(bundle, interrupt_time);
        mem.store_u64(bundle + 8, super::time::system_time());
        mem.store_u32(bundle + 16, uptime.as_millis() as u32);
    }
}

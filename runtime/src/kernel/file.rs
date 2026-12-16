//! Files: the Nt* file imports, over host files found through the namespace
//! (see [`super::vfs`]).
//!
//! I/O completes before the call returns, as for a file opened for
//! synchronous I/O, whatever the open options. Completion by event or APC
//! is not supported yet: a call asking for one stops the program.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::abi::{AnsiStringPtr, Cx, ObjectAttributesPtr, imports};
use super::dispatcher::set_event;
use super::handles::Object;
use super::objects::ObjectAttributes;
use super::status;
use super::string::read_ansi_string;
use super::time::to_system_time;
use super::vfs::{self, Location};

/// `ACCESS_MASK` bits that write a file's data.
mod access {
    pub const WRITE_DATA: u32 = 0x0000_0002;
    pub const APPEND_DATA: u32 = 0x0000_0004;
    pub const WRITE_EA: u32 = 0x0000_0010;
    pub const WRITE_ATTRIBUTES: u32 = 0x0000_0100;
    pub const DELETE: u32 = 0x0001_0000;
    pub const GENERIC_ALL: u32 = 0x1000_0000;
    pub const GENERIC_WRITE: u32 = 0x4000_0000;

    /// Bits that write the data.
    pub const WRITES_DATA: u32 = WRITE_DATA | APPEND_DATA | GENERIC_WRITE | GENERIC_ALL;
    /// Bits that change the file in any way.
    pub const MODIFIES: u32 = WRITES_DATA | WRITE_EA | WRITE_ATTRIBUTES | DELETE;
}

/// `CreateDisposition`: what to do when the file does or does not exist.
mod disposition {
    pub const SUPERSEDE: u32 = 0;
    pub const OPEN: u32 = 1;
    pub const CREATE: u32 = 2;
    pub const OPEN_IF: u32 = 3;
    pub const OVERWRITE: u32 = 4;
    pub const OVERWRITE_IF: u32 = 5;
}

/// `CreateOptions` bits.
mod options {
    pub const DIRECTORY_FILE: u32 = 0x0000_0001;
    pub const NON_DIRECTORY_FILE: u32 = 0x0000_0040;
    pub const DELETE_ON_CLOSE: u32 = 0x0000_1000;
}

/// What an open did, in the I/O status block's information.
mod opened {
    pub const SUPERSEDED: u32 = 0;
    pub const OPENED: u32 = 1;
    pub const CREATED: u32 = 2;
    pub const OVERWRITTEN: u32 = 3;
}

/// `FILE_ATTRIBUTE_*`.
mod attribute {
    pub const READONLY: u32 = 0x01;
    pub const DIRECTORY: u32 = 0x10;
    pub const NORMAL: u32 = 0x80;
}

/// `IO_STATUS_BLOCK`: the status, then a count whose meaning depends on the
/// call (bytes moved, or what an open did).
mod io_status {
    pub const STATUS: u32 = 0x00;
    pub const INFORMATION: u32 = 0x04;
}

/// `FILE_INFORMATION_CLASS` values.
mod class {
    pub const BASIC: u32 = 4;
    pub const STANDARD: u32 = 5;
    pub const DISPOSITION: u32 = 13;
    pub const POSITION: u32 = 14;
    pub const ALLOCATION: u32 = 19;
    pub const END_OF_FILE: u32 = 20;
    pub const NETWORK_OPEN: u32 = 34;
}

/// `FILE_DIRECTORY_INFORMATION`, the one class a directory query returns on
/// the console, with an 8-bit name.
mod directory_entry {
    pub const NEXT_ENTRY_OFFSET: u32 = 0x00;
    pub const FILE_INDEX: u32 = 0x04;
    /// Four system times: creation, last access, last write, change.
    pub const TIMES: u32 = 0x08;
    pub const END_OF_FILE: u32 = 0x28;
    pub const ALLOCATION_SIZE: u32 = 0x30;
    pub const ATTRIBUTES: u32 = 0x38;
    pub const FILE_NAME_LENGTH: u32 = 0x3C;
    pub const FILE_NAME: u32 = 0x40;
}

/// The root directory handle that names the DOS devices directory (`\??\`),
/// where drive letters are: a name relative to it is resolved as absolute.
const DOS_DEVICES_DIRECTORY: u32 = 0xFFFF_FFFD;

/// A byte offset meaning "at the file's current position".
const USE_FILE_POINTER_POSITION: u64 = 0xFFFF_FFFF_FFFF_FFFE;
/// A byte offset meaning "at the end of the file", for writes.
const WRITE_TO_END_OF_FILE: u64 = 0xFFFF_FFFF_FFFF_FFFF;

/// How much of a read or write goes through the runtime's buffer at once.
const CHUNK: usize = 1 << 20;

/// An open file or directory.
pub struct File {
    pub location: Location,
    host: PathBuf,
    /// The host file, for a file; a directory has none.
    data: Option<fs::File>,
    /// Whether the handle may write the data.
    can_write: bool,
    /// Whether writes go to the end, as for a handle that may only append.
    append_only: bool,
    delete_on_close: AtomicBool,
    state: Mutex<State>,
}

struct State {
    position: u64,
    /// The directory query under way, if any.
    scan: Option<Scan>,
}

/// A directory query: the names that match its mask, as the directory held
/// them when it started, and how far through it is.
struct Scan {
    names: Vec<String>,
    next: usize,
}

/// What a query reports about a file.
struct Info {
    /// Creation, last access, last write, change.
    times: [u64; 4],
    size: u64,
    allocation_size: u64,
    attributes: u32,
    directory: bool,
}

impl File {
    fn is_directory(&self) -> bool {
        self.data.is_none()
    }

    fn info(&self) -> Result<Info, u32> {
        info_of(&self.host, &self.location.device)
    }
}

impl Drop for File {
    fn drop(&mut self) {
        if self.delete_on_close.load(Ordering::Relaxed) {
            let result = if self.is_directory() {
                fs::remove_dir(&self.host)
            } else {
                fs::remove_file(&self.host)
            };
            if let Err(err) = result {
                eprintln!("warning: deleting {} on close: {err}", self.host.display());
            }
        }
    }
}

fn info_of(path: &std::path::Path, device: &vfs::Device) -> Result<Info, u32> {
    let metadata = fs::metadata(path).map_err(|err| io_status(&err))?;
    let write = metadata.modified().map(to_system_time).unwrap_or(0);
    let access = metadata.accessed().map(to_system_time).unwrap_or(write);
    let creation = metadata.created().map(to_system_time).unwrap_or(write);
    let directory = metadata.is_dir();
    let size = if directory { 0 } else { metadata.len() };
    let attributes = if directory {
        attribute::DIRECTORY
    } else if !device.writable {
        attribute::READONLY
    } else {
        attribute::NORMAL
    };
    Ok(Info {
        times: [creation, access, write, write],
        size,
        allocation_size: size.next_multiple_of(device.cluster_size as u64),
        attributes,
        directory,
    })
}

/// The NTSTATUS for a host I/O error.
fn io_status(err: &io::Error) -> u32 {
    match err.kind() {
        io::ErrorKind::NotFound => status::OBJECT_NAME_NOT_FOUND,
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            status::ACCESS_DENIED
        }
        io::ErrorKind::AlreadyExists => status::OBJECT_NAME_COLLISION,
        io::ErrorKind::StorageFull => status::DISK_FULL,
        io::ErrorKind::DirectoryNotEmpty => status::DIRECTORY_NOT_EMPTY,
        io::ErrorKind::NotADirectory => status::NOT_A_DIRECTORY,
        io::ErrorKind::IsADirectory => status::FILE_IS_A_DIRECTORY,
        _ => {
            eprintln!("warning: host I/O error: {err}");
            status::UNSUCCESSFUL
        }
    }
}

/// Opens or creates the file at `location`, as `NtCreateFile` does. Returns
/// the file and what was done (`opened::*`).
fn open(
    location: Location,
    desired_access: u32,
    disposition: u32,
    create_options: u32,
) -> Result<(File, u32), u32> {
    let device = location.device.clone();
    let host = vfs::host_path(&location);
    if super::abi::tracing() {
        eprintln!("    {} is {}", location.display(), host.path.display());
    }
    let modifies =
        desired_access & access::MODIFIES != 0 || create_options & options::DELETE_ON_CLOSE != 0;
    if modifies && !device.writable {
        return Err(status::ACCESS_DENIED);
    }
    let want_directory = create_options & options::DIRECTORY_FILE != 0;
    let want_file = create_options & options::NON_DIRECTORY_FILE != 0;
    let can_write = desired_access & access::WRITES_DATA != 0;

    let mut open_options = fs::OpenOptions::new();
    open_options.read(true).write(can_write);
    let (directory, information) = if host.exists {
        let directory = fs::metadata(&host.path)
            .map_err(|err| io_status(&err))?
            .is_dir();
        if want_directory && !directory {
            return Err(status::NOT_A_DIRECTORY);
        }
        if want_file && directory {
            return Err(status::FILE_IS_A_DIRECTORY);
        }
        let information = match disposition {
            disposition::CREATE => return Err(status::OBJECT_NAME_COLLISION),
            disposition::OPEN | disposition::OPEN_IF => opened::OPENED,
            disposition::SUPERSEDE | disposition::OVERWRITE | disposition::OVERWRITE_IF => {
                if directory {
                    return Err(status::FILE_IS_A_DIRECTORY);
                }
                if !device.writable {
                    return Err(status::ACCESS_DENIED);
                }
                open_options.write(true).truncate(true);
                if disposition == disposition::SUPERSEDE {
                    opened::SUPERSEDED
                } else {
                    opened::OVERWRITTEN
                }
            }
            _ => return Err(status::INVALID_PARAMETER),
        };
        (directory, information)
    } else {
        match disposition {
            disposition::OPEN | disposition::OVERWRITE => {
                return Err(if host.parent_exists {
                    status::OBJECT_NAME_NOT_FOUND
                } else {
                    status::OBJECT_PATH_NOT_FOUND
                });
            }
            disposition::SUPERSEDE
            | disposition::CREATE
            | disposition::OPEN_IF
            | disposition::OVERWRITE_IF => {}
            _ => return Err(status::INVALID_PARAMETER),
        }
        if !host.parent_exists {
            return Err(status::OBJECT_PATH_NOT_FOUND);
        }
        if !device.writable {
            return Err(status::ACCESS_DENIED);
        }
        if want_directory {
            fs::create_dir(&host.path).map_err(|err| io_status(&err))?;
        } else {
            open_options.write(true).create_new(true);
        }
        (want_directory, opened::CREATED)
    };

    let data = if directory {
        None
    } else {
        Some(
            open_options
                .open(&host.path)
                .map_err(|err| io_status(&err))?,
        )
    };
    let file = File {
        location,
        host: host.path,
        data,
        can_write,
        append_only: desired_access & access::APPEND_DATA != 0
            && desired_access & (access::WRITE_DATA | access::GENERIC_WRITE | access::GENERIC_ALL)
                == 0,
        delete_on_close: AtomicBool::new(create_options & options::DELETE_ON_CLOSE != 0),
        state: Mutex::new(State {
            position: 0,
            scan: None,
        }),
    };
    Ok((file, information))
}

/// Fills in the I/O status block at `io_status_block` (if not null) and
/// returns `result`, for the import to return.
fn complete(cx: &Cx, io_status_block: u32, result: u32, information: u32) -> u32 {
    if io_status_block != 0 {
        cx.mem
            .store_u32(io_status_block + io_status::STATUS, result);
        cx.mem
            .store_u32(io_status_block + io_status::INFORMATION, information);
    }
    result
}

/// Stops on a call that asks to be told of completion by event or APC,
/// which nothing here does yet.
fn refuse_async(cx: &Cx, function: &str, event: u32, apc_routine: u32) {
    if event != 0 || apc_routine != 0 {
        eprintln!(
            "error: {function} with completion by event ({event:#X}) or APC ({apc_routine:#X}), \
             which is not supported yet, called from {:#010X}",
            cx.ctx.lr as u32
        );
        std::process::abort();
    }
}

/// The event a read or write signals when it completes (if `event` is not
/// 0), or the status to fail the call with if `event` is not an event's
/// handle. Stops on completion by APC, which nothing here does yet.
fn completion_event(
    cx: &Cx,
    function: &str,
    event: u32,
    apc_routine: u32,
) -> Result<Option<u32>, u32> {
    if apc_routine != 0 {
        eprintln!(
            "error: {function} with completion by APC ({apc_routine:#X}), which is not \
             supported yet, called from {:#010X}",
            cx.ctx.lr as u32
        );
        std::process::abort();
    }
    if event == 0 {
        return Ok(None);
    }
    match super::get().handles.get(event) {
        Some(Object::Dispatcher(address)) => Ok(Some(address)),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// Signals a read or write's completion event, if it has one. The I/O is
/// done before the call returns, so the call returns its own status rather
/// than STATUS_PENDING, as NT may for I/O that finishes at once; the I/O
/// status block holds the same.
fn signal_completion(cx: &Cx, event: Option<u32>) {
    if let Some(event) = event {
        set_event(cx.mem, event);
    }
}

/// Stops on an information class nothing here handles yet.
fn refuse_class(cx: &Cx, function: &str, class: u32) -> ! {
    eprintln!(
        "error: {function} with information class {class}, which is not supported yet, \
         called from {:#010X}",
        cx.ctx.lr as u32
    );
    std::process::abort();
}

/// The open file `handle` names, or the status to fail with.
fn file_of(handle: u32) -> Result<std::sync::Arc<File>, u32> {
    match super::get().handles.get(handle) {
        Some(Object::File(file)) => Ok(file),
        Some(_) => Err(status::OBJECT_TYPE_MISMATCH),
        None => Err(status::INVALID_HANDLE),
    }
}

/// NtReadFile's read from an open file, its I/O status block filled in.
fn read_file(
    cx: &Cx,
    file: &File,
    io_status_block: u32,
    buffer: u32,
    length: u32,
    byte_offset_ptr: u32,
) -> u32 {
    let Some(data) = &file.data else {
        return complete(cx, io_status_block, status::INVALID_DEVICE_REQUEST, 0);
    };
    let mut state = file.state.lock().unwrap();
    let offset = start_offset(cx, byte_offset_ptr, &state);
    match read_inwrite_guest(cx, data, buffer, length, offset) {
        Ok(0) if length > 0 => complete(cx, io_status_block, status::END_OF_FILE, 0),
        Ok(count) => {
            state.position = offset + count as u64;
            complete(cx, io_status_block, status::SUCCESS, count)
        }
        Err(err) => complete(cx, io_status_block, io_status(&err), 0),
    }
}

/// NtWriteFile's write to an open file, its I/O status block filled in.
fn write_file(
    cx: &Cx,
    file: &File,
    io_status_block: u32,
    buffer: u32,
    length: u32,
    byte_offset_ptr: u32,
) -> u32 {
    let Some(data) = &file.data else {
        return complete(cx, io_status_block, status::INVALID_DEVICE_REQUEST, 0);
    };
    if !file.can_write {
        return complete(cx, io_status_block, status::ACCESS_DENIED, 0);
    }
    let mut state = file.state.lock().unwrap();
    let mut offset = start_offset(cx, byte_offset_ptr, &state);
    if file.append_only || offset == WRITE_TO_END_OF_FILE {
        offset = match data.metadata() {
            Ok(metadata) => metadata.len(),
            Err(err) => return complete(cx, io_status_block, io_status(&err), 0),
        };
    }
    match write_read_guest(cx, data, buffer, length, offset) {
        Ok(()) => {
            state.position = offset + length as u64;
            complete(cx, io_status_block, status::SUCCESS, length)
        }
        Err(err) => complete(cx, io_status_block, io_status(&err), 0),
    }
}

/// The offset a read or write starts at: the one at `byte_offset_ptr`, or
/// the file's position.
fn start_offset(cx: &Cx, byte_offset_ptr: u32, state: &State) -> u64 {
    if byte_offset_ptr == 0 {
        return state.position;
    }
    match cx.mem.load_u64(byte_offset_ptr) {
        USE_FILE_POINTER_POSITION => state.position,
        offset => offset,
    }
}

#[cfg(unix)]
fn read_at(file: &fs::File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, offset)
}

#[cfg(windows)]
fn read_at(file: &fs::File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
}

#[cfg(unix)]
fn write_at(file: &fs::File, buffer: &[u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::write_at(file, buffer, offset)
}

#[cfg(windows)]
fn write_at(file: &fs::File, buffer: &[u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_write(file, buffer, offset)
}

/// Reads up to `length` bytes at `offset` into guest memory at `buffer`.
/// Returns how many it read: fewer at the end of the file.
fn read_inwrite_guest(
    cx: &Cx,
    file: &fs::File,
    buffer: u32,
    length: u32,
    offset: u64,
) -> io::Result<u32> {
    let mut chunk = vec![0; (length as usize).min(CHUNK)];
    let mut total = 0u32;
    while total < length {
        let want = ((length - total) as usize).min(CHUNK);
        let count = match read_at(file, &mut chunk[..want], offset + total as u64) {
            Ok(0) => break,
            Ok(count) => count,
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        cx.mem.write_bytes(buffer + total, &chunk[..count]);
        total += count as u32;
    }
    Ok(total)
}

/// Writes `length` bytes of guest memory at `buffer` to `offset`.
fn write_read_guest(
    cx: &Cx,
    file: &fs::File,
    buffer: u32,
    length: u32,
    offset: u64,
) -> io::Result<()> {
    let mut chunk = vec![0; (length as usize).min(CHUNK)];
    let mut total = 0u32;
    while total < length {
        let want = ((length - total) as usize).min(CHUNK);
        cx.mem.read_bytes(buffer + total, &mut chunk[..want]);
        let mut done = 0;
        while done < want {
            match write_at(
                file,
                &chunk[done..want],
                offset + total as u64 + done as u64,
            ) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(count) => done += count,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => return Err(err),
            }
        }
        total += want as u32;
    }
    Ok(())
}

/// Writes the four times, at `address`, as the basic and network-open
/// information classes and directory entries lay them out.
fn store_times(cx: &Cx, address: u32, times: &[u64; 4]) {
    for (i, time) in times.iter().enumerate() {
        cx.mem.store_u64(address + i as u32 * 8, *time);
    }
}

/// Shared by `NtCreateFile` and `NtOpenFile`.
fn create_file(
    cx: &Cx,
    handle_ptr: u32,
    desired_access: u32,
    object_attributes: u32,
    io_status_block: u32,
    disposition: u32,
    create_options: u32,
) -> u32 {
    let kernel = super::get();
    let attributes = ObjectAttributes::read(cx.mem, object_attributes);
    let name = if attributes.name == 0 {
        String::new()
    } else {
        String::from_utf8_lossy(&read_ansi_string(cx.mem, attributes.name)).into_owned()
    };
    let location = match attributes.root_directory {
        0 | DOS_DEVICES_DIRECTORY => kernel.files.resolve(&name),
        root => file_of(root).and_then(|root| root.location.join(&name)),
    };
    let opened =
        location.and_then(|location| open(location, desired_access, disposition, create_options));
    match opened {
        Ok((file, information)) => {
            let handle = kernel
                .handles
                .insert(Object::File(std::sync::Arc::new(file)));
            cx.mem.store_u32(handle_ptr, handle);
            complete(cx, io_status_block, status::SUCCESS, information)
        }
        Err(result) => complete(cx, io_status_block, result, 0),
    }
}

imports! {
    /// Opens or creates a file or directory, and stores its handle at
    /// `handle_ptr`. Share access is not enforced: the host's files are the
    /// game's alone.
    fn NtCreateFile(
        cx,
        handle_ptr: u32,
        desired_access: u32,
        object_attributes: ObjectAttributesPtr,
        io_status_block: u32,
        allocation_size_ptr: u32,
        file_attributes: u32,
        share_access: u32,
        creation_disposition: u32,
        create_options: u32,
    ) -> u32 {
        create_file(
            cx,
            handle_ptr,
            desired_access,
            object_attributes.0,
            io_status_block,
            creation_disposition,
            create_options,
        )
    }

    /// Opens an existing file or directory.
    fn NtOpenFile(
        cx,
        handle_ptr: u32,
        desired_access: u32,
        object_attributes: ObjectAttributesPtr,
        io_status_block: u32,
        share_access: u32,
        open_options: u32,
    ) -> u32 {
        create_file(
            cx,
            handle_ptr,
            desired_access,
            object_attributes.0,
            io_status_block,
            disposition::OPEN,
            open_options,
        )
    }

    /// Returns the next entry of a directory that matches `file_mask` (taken
    /// from the first call, or one that restarts the scan): one entry per
    /// call, as the console's kernel returns them.
    fn NtQueryDirectoryFile(
        cx,
        file_handle: u32,
        event: u32,
        apc_routine: u32,
        apc_context: u32,
        io_status_block: u32,
        file_information: u32,
        length: u32,
        file_mask: AnsiStringPtr,
        restart_scan: bool,
    ) -> u32 {
        refuse_async(cx, "NtQueryDirectoryFile", event, apc_routine);
        let file = match file_of(file_handle) {
            Ok(file) => file,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        if !file.is_directory() {
            return complete(cx, io_status_block, status::INVALID_PARAMETER, 0);
        }
        if length < directory_entry::FILE_NAME {
            return complete(cx, io_status_block, status::INFO_LENGTH_MISMATCH, 0);
        }
        let mut state = file.state.lock().unwrap();
        if restart_scan || state.scan.is_none() {
            let mask = if file_mask.0 == 0 {
                Vec::new()
            } else {
                read_ansi_string(cx.mem, file_mask.0)
            };
            let mask = if mask.is_empty() { "*".to_string() } else { String::from_utf8_lossy(&mask).into_owned() };
            let mut names: Vec<String> = match fs::read_dir(&file.host) {
                Ok(entries) => entries
                    .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
                    .filter(|name| vfs::matches_mask(name, &mask))
                    .collect(),
                Err(err) => return complete(cx, io_status_block, io_status(&err), 0),
            };
            names.sort();
            state.scan = Some(Scan { names, next: 0 });
        }
        let scan = state.scan.as_mut().unwrap_or_else(|| unreachable!());
        // The next entry still there (one may have gone since the scan began).
        let found = loop {
            let Some(name) = scan.names.get(scan.next) else {
                break None;
            };
            match info_of(&file.host.join(name), &file.location.device) {
                Ok(info) => break Some((name.clone(), info)),
                Err(_) => scan.next += 1,
            }
        };
        let Some((name, info)) = found else {
            let result = if scan.next == 0 { status::NO_SUCH_FILE } else { status::NO_MORE_FILES };
            return complete(cx, io_status_block, result, 0);
        };

        let entry = file_information;
        let needed = directory_entry::FILE_NAME + name.len() as u32;
        let fits = needed <= length;
        let name_bytes = &name.as_bytes()[..(length - directory_entry::FILE_NAME).min(name.len() as u32) as usize];
        cx.mem.fill(entry, directory_entry::FILE_NAME, 0);
        cx.mem.store_u32(entry + directory_entry::NEXT_ENTRY_OFFSET, 0);
        cx.mem.store_u32(entry + directory_entry::FILE_INDEX, 0);
        store_times(cx, entry + directory_entry::TIMES, &info.times);
        cx.mem.store_u64(entry + directory_entry::END_OF_FILE, info.size);
        cx.mem.store_u64(entry + directory_entry::ALLOCATION_SIZE, info.allocation_size);
        cx.mem.store_u32(entry + directory_entry::ATTRIBUTES, info.attributes);
        cx.mem.store_u32(entry + directory_entry::FILE_NAME_LENGTH, name.len() as u32);
        cx.mem.write_bytes(entry + directory_entry::FILE_NAME, name_bytes);
        if !fits {
            // The entry stays next, for a call with room for its name.
            return complete(cx, io_status_block, status::BUFFER_OVERFLOW, length);
        }
        scan.next += 1;
        complete(cx, io_status_block, status::SUCCESS, needed)
    }

    /// Reads from a file, at `byte_offset_ptr`'s offset or its position, and
    /// moves its position past what was read. With an event, the read is
    /// done the same way, then signals it.
    fn NtReadFile(
        cx,
        file_handle: u32,
        event: u32,
        apc_routine: u32,
        apc_context: u32,
        io_status_block: u32,
        buffer: u32,
        length: u32,
        byte_offset_ptr: u32,
    ) -> u32 {
        let event = match completion_event(cx, "NtReadFile", event, apc_routine) {
            Ok(event) => event,
            Err(result) => return result,
        };
        let file = match file_of(file_handle) {
            Ok(file) => file,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        let result = read_file(cx, &file, io_status_block, buffer, length, byte_offset_ptr);
        signal_completion(cx, event);
        result
    }

    /// Writes to a file, at `byte_offset_ptr`'s offset or its position, and
    /// moves its position past what was written. With an event, the write
    /// is done the same way, then signals it.
    fn NtWriteFile(
        cx,
        file_handle: u32,
        event: u32,
        apc_routine: u32,
        apc_context: u32,
        io_status_block: u32,
        buffer: u32,
        length: u32,
        byte_offset_ptr: u32,
    ) -> u32 {
        let event = match completion_event(cx, "NtWriteFile", event, apc_routine) {
            Ok(event) => event,
            Err(result) => return result,
        };
        let file = match file_of(file_handle) {
            Ok(file) => file,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        let result = write_file(cx, &file, io_status_block, buffer, length, byte_offset_ptr);
        signal_completion(cx, event);
        result
    }

    fn NtFlushBuffersFile(cx, file_handle: u32, io_status_block: u32) -> u32 {
        let file = match file_of(file_handle) {
            Ok(file) => file,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        let result = match &file.data {
            Some(data) if file.can_write => data.sync_data().map_or_else(|err| io_status(&err), |()| status::SUCCESS),
            _ => status::SUCCESS,
        };
        complete(cx, io_status_block, result, 0)
    }

    fn NtQueryInformationFile(
        cx,
        file_handle: u32,
        io_status_block: u32,
        file_information: u32,
        length: u32,
        information_class: u32,
    ) -> u32 {
        let file = match file_of(file_handle) {
            Ok(file) => file,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        let size = match information_class {
            class::BASIC => 0x28,
            class::STANDARD => 0x18,
            class::POSITION => 0x08,
            class::NETWORK_OPEN => 0x38,
            _ => refuse_class(cx, "NtQueryInformationFile", information_class),
        };
        if length < size {
            return complete(cx, io_status_block, status::INFO_LENGTH_MISMATCH, 0);
        }
        let info = match file.info() {
            Ok(info) => info,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        let out = file_information;
        cx.mem.fill(out, size, 0);
        match information_class {
            class::BASIC => {
                store_times(cx, out, &info.times);
                cx.mem.store_u32(out + 0x20, info.attributes);
            }
            class::STANDARD => {
                cx.mem.store_u64(out, info.allocation_size);
                cx.mem.store_u64(out + 0x08, info.size);
                cx.mem.store_u32(out + 0x10, 1);
                cx.mem.store_u8(out + 0x14, file.delete_on_close.load(Ordering::Relaxed) as u8);
                cx.mem.store_u8(out + 0x15, info.directory as u8);
            }
            class::POSITION => {
                cx.mem.store_u64(out, file.state.lock().unwrap().position);
            }
            class::NETWORK_OPEN => {
                store_times(cx, out, &info.times);
                cx.mem.store_u64(out + 0x20, info.allocation_size);
                cx.mem.store_u64(out + 0x28, info.size);
                cx.mem.store_u32(out + 0x30, info.attributes);
            }
            _ => unreachable!(),
        }
        complete(cx, io_status_block, status::SUCCESS, size)
    }

    fn NtSetInformationFile(
        cx,
        file_handle: u32,
        io_status_block: u32,
        file_information: u32,
        length: u32,
        information_class: u32,
    ) -> u32 {
        let file = match file_of(file_handle) {
            Ok(file) => file,
            Err(result) => return complete(cx, io_status_block, result, 0),
        };
        let size = match information_class {
            class::DISPOSITION => 0x01,
            class::POSITION | class::ALLOCATION | class::END_OF_FILE => 0x08,
            _ => refuse_class(cx, "NtSetInformationFile", information_class),
        };
        if length < size {
            return complete(cx, io_status_block, status::INFO_LENGTH_MISMATCH, 0);
        }
        let result = match information_class {
            class::POSITION => {
                file.state.lock().unwrap().position = cx.mem.load_u64(file_information);
                status::SUCCESS
            }
            class::END_OF_FILE => match &file.data {
                Some(data) if file.can_write => data
                    .set_len(cx.mem.load_u64(file_information))
                    .map_or_else(|err| io_status(&err), |()| status::SUCCESS),
                Some(_) => status::ACCESS_DENIED,
                None => status::INVALID_PARAMETER,
            },
            // Space is not reserved ahead on the host.
            class::ALLOCATION if file.can_write => status::SUCCESS,
            class::ALLOCATION => status::ACCESS_DENIED,
            class::DISPOSITION if file.location.device.writable => {
                let delete = cx.mem.load_u8(file_information) != 0;
                file.delete_on_close.store(delete, Ordering::Relaxed);
                status::SUCCESS
            }
            class::DISPOSITION => status::ACCESS_DENIED,
            _ => unreachable!(),
        };
        complete(cx, io_status_block, result, 0)
    }

    /// Makes `link` (such as `\??\save:`) name `target`.
    fn ObCreateSymbolicLink(cx, link: AnsiStringPtr, target: AnsiStringPtr) -> u32 {
        let link = String::from_utf8_lossy(&read_ansi_string(cx.mem, link.0)).into_owned();
        let target = String::from_utf8_lossy(&read_ansi_string(cx.mem, target.0)).into_owned();
        super::get().files.create_link(&link, &target);
        status::SUCCESS
    }

    fn ObDeleteSymbolicLink(cx, link: AnsiStringPtr) -> u32 {
        let link = String::from_utf8_lossy(&read_ansi_string(cx.mem, link.0)).into_owned();
        if super::get().files.delete_link(&link) {
            status::SUCCESS
        } else {
            status::OBJECT_NAME_NOT_FOUND
        }
    }
}

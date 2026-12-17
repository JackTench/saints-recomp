//! The XEX2 header of `default.xex`: what the console's loader knows about the
//! executable beyond its image. Only the header is read; it is neither
//! encrypted nor compressed. tools/xex-unpacker parses the same format.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

/// Optional header keys. The low byte gives the size of the data: 0 or 1 for
/// a value held in the header entry itself, 0xFF for data that starts with
/// its own size, else the size in 4-byte words.
pub mod key {
    pub const RESOURCE_INFO: u32 = 0x0000_02FF;
    pub const IMPORT_LIBRARIES: u32 = 0x0001_03FF;
    pub const ENTRY_POINT: u32 = 0x0001_0100;
    pub const IMAGE_BASE_ADDRESS: u32 = 0x0001_0201;
    pub const TLS_INFO: u32 = 0x0002_0104;
    pub const DEFAULT_STACK_SIZE: u32 = 0x0002_0200;
    pub const EXECUTION_INFO: u32 = 0x0004_0006;
}

/// Stack size the console gives a title's main thread when its header sets
/// none.
const DEFAULT_STACK_SIZE: u32 = 0x4_0000;

pub struct Xex {
    /// The whole header, from the magic to where the PE data starts: what the
    /// console keeps in memory for `RtlImageXexHeaderField`.
    pub header: Vec<u8>,
    /// Optional headers in header order, as (key, value): the value is the
    /// data itself or its offset in `header`, as the key's low byte says.
    pub optional: Vec<(u32, u32)>,
    pub entry_point: u32,
    pub image_base: u32,
    pub stack_size: u32,
    pub tls: Option<TlsInfo>,
    pub import_libraries: Vec<ImportLibrary>,
    /// The title ID, from the execution info; 0 if there is none.
    pub title_id: u32,
    /// The resources in the image, such as the title's XDBF (named by its
    /// title ID in hex), which lists its achievements.
    pub resources: Vec<Resource>,
}

/// A resource the header lists: a named block of the image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    pub name: String,
    /// Where it is, once the image is loaded, and how many bytes.
    pub address: u32,
    pub size: u32,
}

/// Thread-local storage the image declares.
#[derive(Clone, Copy, Debug, Default)]
pub struct TlsInfo {
    /// Dynamic slots for KeTlsAlloc.
    pub slot_count: u32,
    /// Initial contents of each thread's static TLS, in the image.
    pub raw_data_address: u32,
    /// Size of each thread's static TLS; past `raw_data_size` it is zeroed.
    pub data_size: u32,
    pub raw_data_size: u32,
}

pub struct ImportLibrary {
    pub name: String,
    /// major.minor.build.qfe, packed as 4.4.16.8 bits.
    pub version: u32,
    /// Guest addresses of this library's import records. Each holds
    /// `type << 24 | library << 16 | ordinal` until the loader resolves it.
    pub records: Vec<u32>,
}

impl Xex {
    /// Reads the header of the XEX at `path`.
    pub fn read(path: &Path) -> io::Result<Xex> {
        let context =
            |err: io::Error| io::Error::new(err.kind(), format!("{}: {err}", path.display()));
        let mut file = File::open(path).map_err(context)?;
        let mut fixed = [0u8; 0x18];
        file.read_exact(&mut fixed).map_err(context)?;
        if &fixed[0..4] != b"XEX2" {
            return Err(context(invalid("not an XEX2 file".into())));
        }
        let header_size = be32(&fixed, 0x08).unwrap() as usize;
        if !(0x18..=16 << 20).contains(&header_size) {
            return Err(context(invalid(format!(
                "bad header size {header_size:#X}"
            ))));
        }
        let mut header = fixed.to_vec();
        header.resize(header_size, 0);
        file.read_exact(&mut header[0x18..]).map_err(context)?;
        Xex::parse(header).map_err(context)
    }

    fn parse(header: Vec<u8>) -> io::Result<Xex> {
        let count = read32(&header, 0x14, "optional header count")?;
        let mut optional = Vec::new();
        for i in 0..count as usize {
            let at = 0x18 + i * 8;
            optional.push((
                read32(&header, at, "optional header")?,
                read32(&header, at + 4, "optional header")?,
            ));
        }

        let mut xex = Xex {
            header,
            optional,
            entry_point: 0,
            image_base: 0,
            stack_size: DEFAULT_STACK_SIZE,
            tls: None,
            import_libraries: Vec::new(),
            title_id: 0,
            resources: Vec::new(),
        };
        xex.entry_point = xex
            .value(key::ENTRY_POINT)
            .ok_or_else(|| invalid("no entry point".into()))?;
        xex.image_base = xex
            .value(key::IMAGE_BASE_ADDRESS)
            .ok_or_else(|| invalid("no image base".into()))?;
        if let Some(size) = xex.value(key::DEFAULT_STACK_SIZE) {
            xex.stack_size = size;
        }
        if let Some(at) = xex.data_offset(key::TLS_INFO) {
            let field = |n: usize| read32(&xex.header, at + n * 4, "TLS info");
            xex.tls = Some(TlsInfo {
                slot_count: field(0)?,
                raw_data_address: field(1)?,
                data_size: field(2)?,
                raw_data_size: field(3)?,
            });
        }
        if let Some(at) = xex.data_offset(key::IMPORT_LIBRARIES) {
            xex.import_libraries = parse_import_libraries(&xex.header, at)?;
        }
        // `{u32 media ID, u32 version, u32 base version, u32 title ID, ...}`.
        if let Some(at) = xex.data_offset(key::EXECUTION_INFO) {
            xex.title_id = read32(&xex.header, at + 0x0C, "execution info")?;
        }
        if let Some(at) = xex.data_offset(key::RESOURCE_INFO) {
            xex.resources = parse_resources(&xex.header, at)?;
        }
        Ok(xex)
    }

    /// The resource called `name`, if the image has one.
    pub fn resource(&self, name: &str) -> Option<&Resource> {
        self.resources.iter().find(|r| r.name == name)
    }

    /// The raw value of optional header `key`: the data itself for keys
    /// whose data fits in the entry, else the data's offset in the header.
    pub fn value(&self, key: u32) -> Option<u32> {
        self.optional
            .iter()
            .find(|&&(k, _)| k == key)
            .map(|&(_, v)| v)
    }

    /// Offset in the header of optional header `key`'s data, for keys whose
    /// data does not fit in the entry.
    fn data_offset(&self, key: u32) -> Option<usize> {
        debug_assert!(key & 0xFF > 1, "{key:#X} is held in its entry");
        self.value(key).map(|v| v as usize)
    }
}

/// `{u32 size, resources...}`; each resource is `{char name[8], u32 address,
/// u32 size}`, the name padded with NULs.
fn parse_resources(header: &[u8], at: usize) -> io::Result<Vec<Resource>> {
    let what = "resource info";
    let size = read32(header, at, what)? as usize;
    let entries = header
        .get(at + 4..at + size.max(4))
        .ok_or_else(|| invalid("resource info runs past the header".into()))?;
    Ok(entries
        .chunks_exact(16)
        .map(|entry| {
            let name = &entry[..8];
            let len = name.iter().position(|&b| b == 0).unwrap_or(8);
            Resource {
                name: String::from_utf8_lossy(&name[..len]).into_owned(),
                address: be32(entry, 8).unwrap(),
                size: be32(entry, 12).unwrap(),
            }
        })
        .collect())
}

/// `{u32 size, u32 names size, u32 name count, names..., libraries...}`;
/// each library is `{u32 size, u8 digest[20], u32 id, u32 version,
/// u32 min version, u16 name index, u16 record count, u32 records[]}`.
fn parse_import_libraries(header: &[u8], at: usize) -> io::Result<Vec<ImportLibrary>> {
    let what = "import libraries";
    let size = read32(header, at, what)? as usize;
    let names_size = read32(header, at + 4, what)? as usize;
    let name_count = read32(header, at + 8, what)? as usize;
    let names_start = at + 12;
    let names_bytes = header
        .get(names_start..names_start + names_size)
        .ok_or_else(|| invalid("import library names run past the header".into()))?;

    // NUL-terminated, each padded to 4 bytes.
    let mut names = Vec::new();
    let mut off = 0;
    while off < names_size && names.len() < name_count {
        let len = names_bytes[off..]
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(names_size - off);
        names.push(String::from_utf8_lossy(&names_bytes[off..off + len]).into_owned());
        off = (off + len + 1).next_multiple_of(4);
    }

    let mut libraries = Vec::new();
    let end = at + size;
    let mut p = names_start + names_size;
    while p + 0x28 <= end {
        let lib_size = read32(header, p, what)? as usize;
        let name_index = (read16(header, p + 0x24, what)? & 0xFF) as usize;
        let record_count = read16(header, p + 0x26, what)? as usize;
        if lib_size < 0x28 || p + lib_size > end || 0x28 + record_count * 4 > lib_size {
            return Err(invalid(format!(
                "bad import library at header offset {p:#X}"
            )));
        }
        let records = (0..record_count)
            .map(|i| read32(header, p + 0x28 + i * 4, what))
            .collect::<io::Result<_>>()?;
        libraries.push(ImportLibrary {
            name: names
                .get(name_index)
                .cloned()
                .unwrap_or_else(|| "<unnamed>".into()),
            version: read32(header, p + 0x1C, what)?,
            records,
        });
        p += lib_size;
    }
    Ok(libraries)
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        bytes.get(at..at + 4)?.try_into().unwrap(),
    ))
}

fn read32(bytes: &[u8], at: usize, what: &str) -> io::Result<u32> {
    be32(bytes, at).ok_or_else(|| invalid(format!("{what} at {at:#X} runs past the header")))
}

fn read16(bytes: &[u8], at: usize, what: &str) -> io::Result<u16> {
    bytes
        .get(at..at + 2)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| invalid(format!("{what} at {at:#X} runs past the header")))
}

fn invalid(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::PPC_IMAGE_BASE;

    #[test]
    fn reads_the_game_header() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../extracted/default.xex");
        let xex = Xex::read(&path).expect("extracted/default.xex: run the build script first");

        // As xex-unpacker reports them.
        assert_eq!(xex.entry_point, 0x8271_78B0);
        assert_eq!(xex.image_base, PPC_IMAGE_BASE);
        assert_eq!(xex.stack_size, 256 * 1024);
        let tls = xex.tls.expect("TLS info");
        assert_eq!(
            (tls.slot_count, tls.raw_data_address, tls.data_size),
            (64, 0x840C_0600, 7748)
        );

        let names: Vec<&str> = xex
            .import_libraries
            .iter()
            .map(|l| l.name.as_str())
            .collect();
        assert_eq!(names, ["xboxkrnl.exe", "xam.xex"]);
        let records: Vec<usize> = xex
            .import_libraries
            .iter()
            .map(|l| l.records.len())
            .collect();
        assert_eq!(records, [266, 204]);

        // The title's XDBF, named by its title ID.
        assert_eq!(xex.title_id, 0x5451_07D1);
        assert_eq!(
            xex.resource("545107D1"),
            Some(&Resource {
                name: "545107D1".into(),
                address: 0x840D_0000,
                size: 0x8_250C,
            })
        );
        // 2.0.3215.0: 2 << 28 | 0 << 24 | 3215 << 8 | 0.
        assert_eq!(xex.import_libraries[0].version, 0x200C_8F00);
    }
}

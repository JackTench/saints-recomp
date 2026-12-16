//! The game's shaders, as SPIR-V: the library the build compiled
//! (`build/spirv/`, see tools/shader-recomp), and which of it each shader
//! object the game creates is.
//!
//! The build names each shader by the XXH64 hash of the XDK container it was
//! translated from. The game never hands D3D a hash or a name, only the
//! container's bytes, so the hooks here hash those bytes as the game creates
//! each shader and look the result up. A shader object's guest address then
//! leads to its SPIR-V ([`shader_for`]), which is what the renderer will
//! need at draw time.
//!
//! The game creates shaders in two ways (D3D survey):
//! - Direct3D's own `CreateVertexShader` (0x825D1280) and `CreatePixelShader`
//!   (0x825D0FA0), for the loose shaders in misc.vpp.
//! - The effect loader (0x82249E10), for every shader in an `.fxo` effect, with
//!   D3D's creation code inlined into it.
//!
//! Both vertex shader paths finish with the same initialiser, which is hooked.
//! Pixel shaders from D3D's function are hashed there; those the effect
//! loader builds itself are hashed the first time they are set, the one D3D
//! call every pixel shader goes through before it is drawn with.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

use xxhash_rust::xxh64::xxh64;

use super::spirv::Reflection;
use crate::kernel;

/// The SPIR-V magic number, as the first word of every module.
const SPIRV_MAGIC: u32 = 0x0723_0203;

/// XDK shader container magic numbers (the first word of the header).
const VERTEX_CONTAINER: u32 = 0x102A_0E01;
const PIXEL_CONTAINER: u32 = 0x102A_0E00;

/// Container header fields: the sizes of its two parts. The virtual part
/// (header, constant table, shader info) is followed by the physical part,
/// the microcode.
const CONTAINER_VIRTUAL_SIZE: u32 = 0x04;
const CONTAINER_PHYSICAL_SIZE: u32 = 0x08;

/// No container in the game comes near this; anything larger is not one.
const CONTAINER_MAX_SIZE: u32 = 1 << 20;

/// D3D shader objects (D3D survey). A vertex shader object keeps a copy of
/// the container's virtual part at +0x250, a pixel shader object at +0x38;
/// the microcode is copied to physical memory, its address at +0x18 for a
/// pixel shader.
const VERTEX_OBJECT_HEADER: u32 = 0x250;
const PIXEL_OBJECT_HEADER: u32 = 0x38;
const PIXEL_OBJECT_MICROCODE: u32 = 0x18;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    Vertex,
    Pixel,
}

impl Stage {
    fn container_magic(self) -> u32 {
        match self {
            Stage::Vertex => VERTEX_CONTAINER,
            Stage::Pixel => PIXEL_CONTAINER,
        }
    }

    /// The stage's part of a SPIR-V file name: `<hash>.vs.spv`.
    fn file_suffix(self) -> &'static str {
        match self {
            Stage::Vertex => ".vs.spv",
            Stage::Pixel => ".ps.spv",
        }
    }
}

impl fmt::Display for Stage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Stage::Vertex => "vertex",
            Stage::Pixel => "pixel",
        })
    }
}

/// One compiled shader.
pub struct Spirv {
    pub stage: Stage,
    pub words: Vec<u32>,
    /// Its bindings and inputs.
    pub reflection: Reflection,
}

/// Every shader the build compiled, by container hash.
pub struct Library {
    shaders: HashMap<u64, Spirv>,
    /// Every shader shader-recomp saw, compiled or skipped: the files it
    /// came from (index.txt). Only for messages.
    sources: HashMap<u64, Vec<String>>,
}

impl Library {
    /// Reads every `<hash>.vs.spv` and `<hash>.ps.spv` in `dir`. Other files
    /// are ignored; a file with a shader's name that is not SPIR-V is an
    /// error.
    pub fn load(dir: &Path) -> io::Result<Library> {
        let entries = fs::read_dir(dir).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "reading shaders from {}: {err} (the build script compiles them there; \
                     pass --shader-dir if they are elsewhere)",
                    dir.display()
                ),
            )
        })?;
        let mut shaders = HashMap::new();
        for entry in entries {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some((hash, stage)) = parse_name(name) else {
                continue;
            };
            let invalid = |what: &str| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{}: {what}", path.display()),
                )
            };
            let bytes = fs::read(&path)?;
            if bytes.len() % 4 != 0 || bytes.len() < 20 {
                return Err(invalid("not a SPIR-V module (bad size)"));
            }
            let words: Vec<u32> = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .map(|w| u32::from_le_bytes(*w))
                .collect();
            if words[0] != SPIRV_MAGIC {
                return Err(invalid("not a SPIR-V module (bad magic number)"));
            }
            let reflection = Reflection::read(&words);
            let spirv = Spirv {
                stage,
                words,
                reflection,
            };
            if shaders.insert(hash, spirv).is_some() {
                return Err(invalid("a second shader with the same hash"));
            }
        }
        let sources = read_index(&dir.join(INDEX_NAME))?;
        if shaders.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("no shaders in {} (run the build script)", dir.display()),
            ));
        }
        Ok(Library { shaders, sources })
    }

    /// A shader's name for messages: the file it came from (and how many
    /// others it is identical to), else its hash.
    pub fn name(&self, hash: u64) -> String {
        match self.sources.get(&hash).map(Vec::as_slice) {
            Some([first]) => first.clone(),
            Some([first, rest @ ..]) => format!("{first} (+{} identical)", rest.len()),
            _ => format!("{hash:016x}"),
        }
    }

    pub fn get(&self, hash: u64) -> Option<&Spirv> {
        self.shaders.get(&hash)
    }

    /// Every shader and its hash, in no particular order.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &Spirv)> {
        self.shaders.iter().map(|(&hash, spirv)| (hash, spirv))
    }

    /// How many shaders there are.
    pub fn len(&self) -> usize {
        self.shaders.len()
    }

    /// How many shaders there are of a stage.
    pub fn count(&self, stage: Stage) -> usize {
        self.shaders.values().filter(|s| s.stage == stage).count()
    }

    /// The SPIR-V's total size in bytes.
    pub fn bytes(&self) -> usize {
        self.shaders.values().map(|s| s.words.len() * 4).sum()
    }
}

/// shader-recomp's list of every shader, beside the SPIR-V.
const INDEX_NAME: &str = "index.txt";

/// Reads index.txt: per line, tab-separated, a hash, `vs` or `ps`,
/// `translated` or `skipped`, then the source files. `#` starts a comment.
/// Missing is not an error (a SPIR-V directory from an older build): shaders
/// are then named by hash.
fn read_index(path: &Path) -> io::Result<HashMap<u64, Vec<String>>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(err) => {
            return Err(io::Error::new(
                err.kind(),
                format!("{}: {err}", path.display()),
            ));
        }
    };
    let mut sources = HashMap::new();
    for (number, line) in text.lines().enumerate() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split('\t');
        let hash = fields.next().and_then(|h| u64::from_str_radix(h, 16).ok());
        let (Some(hash), Some(_stage), Some(_status)) = (hash, fields.next(), fields.next()) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("{}:{}: not an index line", path.display(), number + 1),
            ));
        };
        sources.insert(hash, fields.map(str::to_owned).collect());
    }
    Ok(sources)
}

/// `<16 hex digits>.vs.spv` or `.ps.spv`: the hash and stage.
fn parse_name(name: &str) -> Option<(u64, Stage)> {
    [Stage::Vertex, Stage::Pixel].into_iter().find_map(|stage| {
        let hex = name.strip_suffix(stage.file_suffix())?;
        (hex.len() == 16)
            .then(|| u64::from_str_radix(hex, 16).ok())
            .flatten()
            .map(|hash| (hash, stage))
    })
}

static LIBRARY: OnceLock<Library> = OnceLock::new();
static TRACE: AtomicBool = AtomicBool::new(false);

/// Loads the library from `dir`, for the hooks to look shaders up in.
/// `trace` logs every shader object as it is identified.
pub fn init(dir: &Path, trace: bool) -> io::Result<&'static Library> {
    let loaded = Library::load(dir)?;
    TRACE.store(trace, Ordering::Relaxed);
    LIBRARY
        .set(loaded)
        .map_err(|_| io::Error::other("the shader library is already loaded"))?;
    Ok(library())
}

pub fn library() -> &'static Library {
    LIBRARY
        .get()
        .expect("the shader library is loaded at startup")
}

/// A shader object the game created, as identified.
#[derive(Clone, Copy, Debug)]
pub struct Shader {
    pub stage: Stage,
    /// XXH64 of its container, the library's key.
    pub hash: u64,
    /// Guest address of its microcode. A pixel shader is identified again
    /// when set if this has changed: the object's memory was reused.
    microcode: u32,
}

impl Shader {
    /// Its SPIR-V, unless the build had none: shader-recomp skips a shader
    /// it cannot translate.
    pub fn spirv(&self) -> Option<&'static Spirv> {
        library().get(self.hash).filter(|s| s.stage == self.stage)
    }
}

#[derive(Default)]
struct Registry {
    /// By guest object address.
    objects: HashMap<u32, Shader>,
    /// Hashes already reported as missing from the library, so each is
    /// reported once.
    reported: HashSet<u64>,
}

static REGISTRY: LazyLock<Mutex<Registry>> = LazyLock::new(Mutex::default);

/// The shader object at guest address `object`, if one was created there.
pub fn shader_for(object: u32) -> Option<Shader> {
    REGISTRY.lock().unwrap().objects.get(&object).copied()
}

/// Records that the object at `object` is `shader`, and reports it if the
/// library has no SPIR-V for it.
fn register(object: u32, shader: Shader, how: &str) {
    let found = shader.spirv().is_some();
    let mut registry = REGISTRY.lock().unwrap();
    registry.objects.insert(object, shader);
    if TRACE.load(Ordering::Relaxed) {
        eprintln!(
            "shaders: {how} {} shader {object:#010X}: {:016x} {}{}",
            shader.stage,
            shader.hash,
            library().name(shader.hash),
            if found { "" } else { " (no SPIR-V)" }
        );
    } else if !found && registry.reported.insert(shader.hash) {
        eprintln!(
            "warning: shaders: no SPIR-V for {} shader {:016x}, {} (shader-recomp skipped it, \
             or the build is out of date); it will not draw",
            shader.stage,
            shader.hash,
            library().name(shader.hash)
        );
    }
}

/// Hashes the container whose virtual part is at `header` and microcode at
/// `microcode` (which is `header + virtual size` for a container as the
/// game loaded it, or a separate copy in an object). None, reported, if
/// `header` does not hold a container header of `stage`.
fn hash_container(stage: Stage, header: u32, microcode: u32) -> Option<u64> {
    let memory = &kernel::get().memory;
    let magic = memory.load_u32(header);
    let virtual_size = memory.load_u32(header + CONTAINER_VIRTUAL_SIZE);
    let physical_size = memory.load_u32(header + CONTAINER_PHYSICAL_SIZE);
    if magic != stage.container_magic()
        || !(0x18..=CONTAINER_MAX_SIZE).contains(&virtual_size)
        || physical_size > CONTAINER_MAX_SIZE
    {
        eprintln!(
            "warning: shaders: the {stage} shader at {header:#010X} has no container header \
             (magic {magic:#010X}, sizes {virtual_size:#X} + {physical_size:#X}); not identified"
        );
        return None;
    }
    let mut bytes = vec![0; (virtual_size + physical_size) as usize];
    let (virtual_part, physical_part) = bytes.split_at_mut(virtual_size as usize);
    memory.read_bytes(header, virtual_part);
    memory.read_bytes(microcode, physical_part);
    Some(xxh64(&bytes, 0))
}

guest_hook! {
    /// D3D's vertex shader initialiser, `(object, microcode)`, which both
    /// creation paths call once they have copied the container's virtual
    /// part into the object and its microcode to physical memory: before the
    /// effect loader binds a vertex declaration, which rewrites both.
    "825D11B8" => fn init_vertex_shader(ctx, base) calls original_init_vertex_shader {
        let object = ctx.r3.u32();
        let microcode = ctx.r4.u32();
        if let Some(hash) = hash_container(Stage::Vertex, object + VERTEX_OBJECT_HEADER, microcode) {
            let shader = Shader { stage: Stage::Vertex, hash, microcode };
            register(object, shader, "created");
        }
        // SAFETY: the recompiled original, with the guest state it was called with.
        unsafe { original_init_vertex_shader(ctx, base) };
    }
}

guest_hook! {
    /// D3D's `CreatePixelShader(container)`, returning the object (or 0).
    "825D0FA0" => fn create_pixel_shader(ctx, base) calls original_create_pixel_shader {
        let container = ctx.r3.u32();
        let virtual_size = kernel::get().memory.load_u32(container + CONTAINER_VIRTUAL_SIZE);
        let hash = hash_container(Stage::Pixel, container, container.wrapping_add(virtual_size));
        // SAFETY: as above.
        unsafe { original_create_pixel_shader(ctx, base) };
        let object = ctx.r3.u32();
        if let (Some(hash), true) = (hash, object != 0) {
            let microcode = kernel::get().memory.load_u32(object + PIXEL_OBJECT_MICROCODE);
            register(object, Shader { stage: Stage::Pixel, hash, microcode }, "created");
        }
    }
}

guest_hook! {
    /// D3D's `SetPixelShader(device, shader)`. The game's renderer inlines
    /// only setting none (0); every other pixel shader is set here.
    "825D1090" => fn set_pixel_shader(ctx, base) calls original_set_pixel_shader {
        let object = ctx.r4.u32();
        if object != 0 {
            let microcode = kernel::get().memory.load_u32(object + PIXEL_OBJECT_MICROCODE);
            let known = shader_for(object)
                .is_some_and(|s| s.stage == Stage::Pixel && s.microcode == microcode);
            if !known
                && let Some(hash) =
                    hash_container(Stage::Pixel, object + PIXEL_OBJECT_HEADER, microcode)
            {
                register(object, Shader { stage: Stage::Pixel, hash, microcode }, "set");
            }
        }
        // SAFETY: as above.
        unsafe { original_set_pixel_shader(ctx, base) };
    }
}

/// A shader as a draw found it set on the device.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ShaderSet {
    None,
    Known(u64),
    /// An object the shader hooks never identified.
    Unidentified(u32),
}

impl ShaderSet {
    pub fn of(object: u32, stage: Stage) -> ShaderSet {
        match object {
            0 => ShaderSet::None,
            _ => match shader_for(object) {
                Some(shader) if shader.stage == stage => ShaderSet::Known(shader.hash),
                _ => ShaderSet::Unidentified(object),
            },
        }
    }

    /// Its name for messages.
    pub fn describe(self) -> String {
        match self {
            ShaderSet::None => "none".to_owned(),
            ShaderSet::Known(hash) => {
                let library = library();
                let missing = if library.get(hash).is_some() {
                    ""
                } else {
                    " [no SPIR-V]"
                };
                format!("{}{missing}", library.name(hash))
            }
            ShaderSet::Unidentified(object) => format!("unidentified object {object:#010X}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert_eq!(
            parse_name("f7dcbbaeadc02406.ps.spv"),
            Some((0xf7dc_bbae_adc0_2406, Stage::Pixel))
        );
        assert_eq!(
            parse_name("004cdb14742d215b.vs.spv"),
            Some((0x004c_db14_742d_215b, Stage::Vertex))
        );
        assert_eq!(parse_name("xenos.hlsli"), None);
        assert_eq!(parse_name("f7dcbbaeadc02406.ps.log"), None);
        assert_eq!(parse_name("f7dcbbaeadc0240.ps.spv"), None);
    }

    #[test]
    fn hash_matches_shader_recomp() {
        // shader-recomp's XXH64, checked against xxhsum: "abc".
        assert_eq!(xxh64(b"abc", 0), 0x44bc_2cf5_ad77_0999);
    }
}

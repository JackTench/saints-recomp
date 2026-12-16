//! The file namespace: how the game's paths become host paths.
//!
//! A path names a device (`\Device\Cdrom0`) or a symbolic link to one (`d:`,
//! `game:`), then a path on it. Each device is a host directory:
//!
//! - `\Device\Cdrom0`, the disc: the game directory, read-only.
//! - `\Device\Harddisk0\Partition1`, the hard drive: `hdd` in the runtime's
//!   data directory (see [`crate::hostfs`]), where saves and other content
//!   will live.
//!
//! The console's file systems ignore case and the host's may not, so each
//! component is looked up in its host directory ignoring ASCII case.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use super::status;

pub const CDROM: &str = r"\Device\Cdrom0";
pub const HARDDISK: &str = r"\Device\Harddisk0\Partition1";

/// The prefix of a name in the DOS devices directory, where the game's
/// drive letters and other links live; a link is found with or without it.
const DOS_DEVICES: &str = r"\??\";

/// The most links one path can go through, against a link loop.
const MAX_LINK_DEPTH: usize = 8;

/// A device: a host directory the game sees as a drive.
pub struct Device {
    /// The device's object name, such as `\Device\Cdrom0`.
    pub name: String,
    pub root: PathBuf,
    pub writable: bool,
    /// The file system's allocation unit, in bytes, which sizes on it are
    /// reported in multiples of.
    pub cluster_size: u32,
}

/// A path resolved to a device: the device, and the components of the path on
/// it, as the game spelled them (lookups ignore case).
#[derive(Clone)]
pub struct Location {
    pub device: Arc<Device>,
    pub components: Vec<String>,
}

impl Location {
    /// The path as the console's kernel names it, for messages.
    pub fn display(&self) -> String {
        let mut path = self.device.name.clone();
        for component in &self.components {
            path.push('\\');
            path.push_str(component);
        }
        path
    }

    /// The location of `relative`, a path below this one.
    pub fn join(&self, relative: &str) -> Result<Location, u32> {
        let mut location = self.clone();
        push_components(&mut location.components, relative)?;
        Ok(location)
    }
}

/// Where a location is on the host.
pub struct HostPath {
    pub path: PathBuf,
    /// Whether the location exists, so `path` is its exact host name.
    pub exists: bool,
    /// Whether its parent directory exists, so it can be created at `path`.
    pub parent_exists: bool,
}

pub struct Namespace {
    devices: Vec<Arc<Device>>,
    /// Symbolic links: name (lowercase, without `\??\`) and target.
    links: Mutex<Vec<(String, String)>>,
}

impl Namespace {
    /// The namespace over the game directory (the disc) and the runtime's
    /// data directory (the hard drive).
    pub fn new(game_dir: &Path, data_dir: &Path) -> io::Result<Namespace> {
        let harddisk = data_dir.join("hdd");
        fs::create_dir_all(&harddisk).map_err(|err| {
            io::Error::new(
                err.kind(),
                format!(
                    "creating the hard drive directory {}: {err}",
                    harddisk.display()
                ),
            )
        })?;
        let devices = vec![
            Arc::new(Device {
                name: CDROM.to_string(),
                root: game_dir.to_path_buf(),
                writable: false,
                cluster_size: 0x800,
            }),
            Arc::new(Device {
                name: HARDDISK.to_string(),
                root: harddisk,
                writable: true,
                cluster_size: 0x4000,
            }),
        ];
        // The links the console sets up for a disc title.
        let links = vec![
            ("d:".to_string(), CDROM.to_string()),
            ("game:".to_string(), CDROM.to_string()),
        ];
        Ok(Namespace {
            devices,
            links: Mutex::new(links),
        })
    }

    /// Makes `name` (such as `\??\save:`) a link to `target`, replacing any
    /// link of that name.
    pub fn create_link(&self, name: &str, target: &str) {
        let name = link_key(name);
        let target = target.trim_end_matches('\\').to_string();
        let mut links = self.links.lock().unwrap();
        links.retain(|(existing, _)| *existing != name);
        links.push((name, target));
    }

    /// Removes the link `name`. Returns whether there was one.
    pub fn delete_link(&self, name: &str) -> bool {
        let name = link_key(name);
        let mut links = self.links.lock().unwrap();
        let before = links.len();
        links.retain(|(existing, _)| *existing != name);
        links.len() != before
    }

    /// Resolves `path` through links to a location on a device. Fails with
    /// the NTSTATUS to return: a path on no device is a missing path.
    pub fn resolve(&self, path: &str) -> Result<Location, u32> {
        let mut path = path.to_string();
        for _ in 0..=MAX_LINK_DEPTH {
            if let Some(rest) = strip_prefix_ignore_case(&path, DOS_DEVICES) {
                path = rest.to_string();
            }
            if let Some(device) = self.devices.iter().find(|d| prefix_of(&path, &d.name)) {
                let mut location = Location {
                    device: device.clone(),
                    components: Vec::new(),
                };
                push_components(&mut location.components, &path[device.name.len()..])?;
                return Ok(location);
            }
            let links = self.links.lock().unwrap();
            let Some((name, target)) = links.iter().find(|(name, _)| prefix_of(&path, name)) else {
                break;
            };
            path = format!("{target}{}", &path[name.len()..]);
        }
        eprintln!("warning: no device for path {path:?}");
        Err(status::OBJECT_PATH_NOT_FOUND)
    }
}

/// Where `location` is on the host: each component found in its directory
/// ignoring case, as far as they exist.
pub fn host_path(location: &Location) -> HostPath {
    let mut path = location.device.root.clone();
    let count = location.components.len();
    for (i, component) in location.components.iter().enumerate() {
        match find_ignore_case(&path, component) {
            Some(name) => path.push(name),
            None => {
                path.push(component);
                return HostPath {
                    path,
                    exists: false,
                    parent_exists: i + 1 == count,
                };
            }
        }
    }
    HostPath {
        path,
        exists: true,
        parent_exists: true,
    }
}

/// The name in host directory `dir` that is `name` ignoring ASCII case: the
/// exact name if there is one, else the first such in sorted order.
fn find_ignore_case(dir: &Path, name: &str) -> Option<String> {
    if fs::symlink_metadata(dir.join(name)).is_ok() {
        return Some(name.to_string());
    }
    let mut matches: Vec<String> = fs::read_dir(dir)
        .ok()?
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|entry| entry.eq_ignore_ascii_case(name))
        .collect();
    matches.sort();
    matches.into_iter().next()
}

/// Adds the components of `relative` (separated by `\`) to `components`,
/// dropping empty ones and `.`, and taking `..` as the parent. Fails on a
/// `..` above the device's root, or a component the host could take as more
/// than one (such as one holding `/`).
fn push_components(components: &mut Vec<String>, relative: &str) -> Result<(), u32> {
    for component in relative.split('\\') {
        match component {
            "" | "." => {}
            ".." => {
                components.pop().ok_or(status::OBJECT_PATH_SYNTAX_BAD)?;
            }
            _ if component.contains(['/', '\0']) || component.contains(':') => {
                return Err(status::OBJECT_NAME_INVALID);
            }
            _ => components.push(component.to_string()),
        }
    }
    Ok(())
}

/// Whether `path` starts with `prefix`, ignoring case, at a component
/// boundary.
fn prefix_of(path: &str, prefix: &str) -> bool {
    strip_prefix_ignore_case(path, prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))
}

fn strip_prefix_ignore_case<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let head = path.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| &path[prefix.len()..])
}

/// The key a link is stored under: lowercase, without `\??\` or a trailing
/// `\`.
fn link_key(name: &str) -> String {
    let name = strip_prefix_ignore_case(name, DOS_DEVICES).unwrap_or(name);
    name.trim_end_matches('\\').to_ascii_lowercase()
}

/// Whether file name `name` matches `mask`, ignoring case, as directory
/// queries match: `*` matches any run of characters and `?` any one. The
/// DOS forms `<`, `>` and `"` count as `*`, `?` and `.`.
pub fn matches_mask(name: &str, mask: &str) -> bool {
    let name: Vec<u8> = name.bytes().map(|b| b.to_ascii_lowercase()).collect();
    let mask: Vec<u8> = mask
        .bytes()
        .map(|b| match b {
            b'<' => b'*',
            b'>' => b'?',
            b'"' => b'.',
            _ => b.to_ascii_lowercase(),
        })
        .collect();
    // Greedy matching with backtracking to the last `*`.
    let (mut n, mut m) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while n < name.len() {
        if m < mask.len() && (mask[m] == b'?' || mask[m] == name[n]) {
            n += 1;
            m += 1;
        } else if m < mask.len() && mask[m] == b'*' {
            star = Some((m, n));
            m += 1;
        } else if let Some((star_m, star_n)) = star {
            m = star_m + 1;
            n = star_n + 1;
            star = Some((star_m, star_n + 1));
        } else {
            return false;
        }
    }
    mask[m..].iter().all(|&b| b == b'*')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn namespace(game: &Path, data: &Path) -> Namespace {
        Namespace::new(game, data).unwrap()
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("saints-recomp-vfs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_links_and_devices() {
        let root = scratch("resolve");
        let ns = namespace(&root.join("game"), &root.join("data"));
        let location = ns.resolve(r"d:\packfiles\misc.vpp_xbox2").unwrap();
        assert_eq!(location.device.name, CDROM);
        assert_eq!(location.components, ["packfiles", "misc.vpp_xbox2"]);
        let location = ns.resolve(r"\??\GAME:\data\.\x\..\audio\").unwrap();
        assert_eq!(location.display(), r"\Device\Cdrom0\data\audio");
        let location = ns.resolve(r"\device\harddisk0\partition1").unwrap();
        assert_eq!(location.device.name, HARDDISK);
        assert!(location.components.is_empty());
        assert_eq!(
            ns.resolve(r"dvd:\x").err(),
            Some(status::OBJECT_PATH_NOT_FOUND)
        );
        // A device name must end at a component boundary.
        assert!(ns.resolve(r"\Device\Cdrom01\x").is_err());
        assert_eq!(
            ns.resolve(r"d:\..").err(),
            Some(status::OBJECT_PATH_SYNTAX_BAD)
        );
        ns.create_link(r"\??\save:", &format!(r"{HARDDISK}\Content\"));
        let location = ns.resolve(r"save:\game.dat").unwrap();
        assert_eq!(
            location.display(),
            r"\Device\Harddisk0\Partition1\Content\game.dat"
        );
        assert!(ns.delete_link("SAVE:"));
        assert!(ns.resolve(r"save:\game.dat").is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn finds_host_files_ignoring_case() {
        let root = scratch("case");
        let game = root.join("game");
        fs::create_dir_all(game.join("PackFiles")).unwrap();
        fs::write(
            game.join("PackFiles")
                .join("cs_drugTraffic_museum.vpp_xbox2"),
            b"",
        )
        .unwrap();
        let ns = namespace(&game, &root.join("data"));

        let found = host_path(
            &ns.resolve(r"d:\packfiles\CS_DRUGTRAFFIC_MUSEUM.VPP_XBOX2")
                .unwrap(),
        );
        assert!(found.exists);
        assert_eq!(
            found.path,
            game.join("PackFiles")
                .join("cs_drugTraffic_museum.vpp_xbox2")
        );

        let missing = host_path(&ns.resolve(r"d:\packfiles\new.bin").unwrap());
        assert!(!missing.exists && missing.parent_exists);
        assert_eq!(missing.path, game.join("PackFiles").join("new.bin"));

        let no_parent = host_path(&ns.resolve(r"d:\nowhere\new.bin").unwrap());
        assert!(!no_parent.exists && !no_parent.parent_exists);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn matches_masks() {
        assert!(matches_mask("misc.vpp_xbox2", "misc.vpp_xbox2"));
        assert!(matches_mask("MISC.vpp_xbox2", "misc.VPP_XBOX2"));
        assert!(!matches_mask("misc.vpp_xbox2", "misc.vpp"));
        assert!(matches_mask("anything", "*"));
        assert!(matches_mask("a.b.c", "*.c"));
        assert!(matches_mask("abc", "a?c"));
        assert!(!matches_mask("ac", "a?c"));
        assert!(matches_mask("cs_x.vpp_xbox2", "cs_*.vpp_*"));
        assert!(!matches_mask("cs_x.vpp_xbox2", "cs_*.pvsx"));
        assert!(matches_mask("file.txt", "<.txt"));
        assert!(matches_mask("", "*"));
        assert!(!matches_mask("", "?"));
    }
}

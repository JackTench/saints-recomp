//! Builds the recompiled game code (build/recomp/, from build.sh or build.ps1)
//! into a static library with CMake and Clang, and links it into the runtime.
//!
//! The CMake build lives in build/runtime-native/ at the repository root, not
//! in Cargo's target directory, so it is shared by every Cargo profile (and
//! rust-analyzer) and stays incremental: only changed generated files are
//! recompiled. It is always an optimised build, because the generated code is
//! unusably slow, and its stack frames too large, at -O0.
//!
//! Tools are found the way the build scripts find them:
//! - Linux/macOS: cmake and clang++ on PATH, with Ninja when it is installed.
//! - Windows: the newest Visual Studio with the C++ and Clang tools (via
//!   vswhere), its Visual Studio generator with the ClangCL toolset, and the
//!   CMake bundled with it (else the one on PATH). Neither needs a developer
//!   prompt.
//!
//! Set CMAKE to use a particular cmake executable.

use std::env;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest_dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest_dir.parent().expect("runtime/ has a parent directory");

    let native_dir = manifest_dir.join("native");
    let recomp_dir = root.join("build").join("recomp");
    let simde_dir = root.join("thirdparty/XenonRecomp/thirdparty/simde");
    let build_dir = root.join("build").join("runtime-native");

    println!("cargo:rerun-if-changed={}", native_dir.display());
    // A directory is scanned for changes to any file in it. XenonRecomp only
    // rewrites files whose contents changed.
    println!("cargo:rerun-if-changed={}", recomp_dir.display());
    println!("cargo:rerun-if-env-changed=CMAKE");

    if !recomp_dir.join("ppc_func_mapping.cpp").is_file() {
        panic!(
            "no recompiled code in {}: run ./build.sh (or build.ps1) first",
            recomp_dir.display()
        );
    }

    // cargo build and rust-analyzer can run this script at the same time;
    // only one may drive the shared build directory. The lock is outside it,
    // because the directory may be deleted and configured again.
    fs::create_dir_all(root.join("build")).unwrap();
    let lock = File::create(root.join("build").join("runtime-native.lock")).unwrap();
    lock.lock().unwrap();

    let toolchain = Toolchain::find();

    let mut configure_args = vec![
        "-S".to_string(),
        cmake_path(&native_dir),
        "-B".to_string(),
        cmake_path(&build_dir),
    ];
    configure_args.extend(toolchain.configure_args.iter().cloned());
    configure_args.push(format!("-DRECOMP_DIR={}", cmake_path(&recomp_dir)));
    configure_args.push(format!("-DSIMDE_DIR={}", cmake_path(&simde_dir)));

    configure(&toolchain.cmake, &build_dir, &configure_args);
    build(&toolchain.cmake, &build_dir);

    println!(
        "cargo:rustc-link-search=native={}",
        build_dir.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=saints_recomp");
    link_cxx_runtime();
}

struct Toolchain {
    cmake: PathBuf,
    /// Generator and compiler selection for the configure step.
    configure_args: Vec<String>,
}

impl Toolchain {
    fn find() -> Toolchain {
        let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap();
        let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap();
        match (target_os.as_str(), target_env.as_str()) {
            ("windows", "msvc") if cfg!(windows) => Toolchain::visual_studio(),
            ("windows", _) => panic!(
                "building the recompiled code for {target_os}/{target_env} is only supported \
                 on Windows with an msvc target"
            ),
            _ => Toolchain::unix(),
        }
    }

    fn unix() -> Toolchain {
        let mut configure_args = Vec::new();
        if has_ninja() {
            configure_args.extend(["-G".to_string(), "Ninja".to_string()]);
        }
        configure_args.push("-DCMAKE_CXX_COMPILER=clang++".to_string());
        configure_args.push("-DCMAKE_BUILD_TYPE=Release".to_string());
        Toolchain {
            cmake: cmake_from_env().unwrap_or_else(|| PathBuf::from("cmake")),
            configure_args,
        }
    }

    /// As build.ps1: the newest complete Visual Studio with the MSVC and
    /// Clang tools, its generator with the ClangCL toolset, and its CMake.
    fn visual_studio() -> Toolchain {
        let vs = find_visual_studio();
        let major = vs.version.first().copied().unwrap_or(0);
        let year = match major {
            16 => "2019",
            17 => "2022",
            18 => "2026",
            _ => panic!(
                "unsupported Visual Studio version {} at {}",
                vs.version_text,
                vs.path.display()
            ),
        };

        let bundled = vs
            .path
            .join(r"Common7\IDE\CommonExtensions\Microsoft\CMake\CMake\bin\cmake.exe");
        let cmake = cmake_from_env()
            .or_else(|| bundled.is_file().then_some(bundled))
            .unwrap_or_else(|| PathBuf::from("cmake"));

        Toolchain {
            cmake,
            configure_args: vec![
                "-G".to_string(),
                format!("Visual Studio {major} {year}"),
                format!(
                    "-DCMAKE_GENERATOR_INSTANCE={},version={}",
                    cmake_path(&vs.path),
                    vs.version_text
                ),
                "-T".to_string(),
                "ClangCL".to_string(),
            ],
        }
    }
}

struct VisualStudio {
    path: PathBuf,
    version_text: String,
    version: Vec<u64>,
}

fn find_visual_studio() -> VisualStudio {
    const COMPONENTS: [&str; 3] = [
        "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
        "Microsoft.VisualStudio.Component.VC.Llvm.Clang",
        "Microsoft.VisualStudio.Component.VC.Llvm.ClangToolset",
    ];
    const MISSING: &str = "Visual Studio with \"Desktop development with C++\" and \
                           \"C++ Clang tools for Windows\" not found (run build.ps1 for details)";

    let program_files =
        env::var_os("ProgramFiles(x86)").unwrap_or_else(|| r"C:\Program Files (x86)".into());
    let vswhere = PathBuf::from(program_files).join(r"Microsoft Visual Studio\Installer\vswhere.exe");
    if !vswhere.is_file() {
        panic!("{MISSING}: no {}", vswhere.display());
    }

    let output = Command::new(&vswhere)
        .args(["-prerelease", "-products", "*", "-utf8", "-format", "text", "-requires"])
        .args(COMPONENTS)
        .output()
        .unwrap_or_else(|err| panic!("could not run {}: {err}", vswhere.display()));
    if !output.status.success() {
        panic!("{} failed ({})", vswhere.display(), output.status);
    }

    // Text output is "key: value" lines; each instance starts at instanceId.
    let text = String::from_utf8_lossy(&output.stdout);
    let mut instances: Vec<(Option<PathBuf>, Option<String>)> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(": ") else { continue };
        match key {
            "instanceId" => instances.push((None, None)),
            "installationPath" => {
                if let Some(last) = instances.last_mut() {
                    last.0 = Some(PathBuf::from(value.trim()));
                }
            }
            "installationVersion" => {
                if let Some(last) = instances.last_mut() {
                    last.1 = Some(value.trim().to_string());
                }
            }
            _ => {}
        }
    }

    instances
        .into_iter()
        .filter_map(|(path, version)| {
            let version_text = version?;
            let version = version_text
                .split('.')
                .map(|part| part.parse().unwrap_or(0))
                .collect();
            Some(VisualStudio { path: path?, version_text, version })
        })
        .max_by(|a, b| a.version.cmp(&b.version))
        .unwrap_or_else(|| panic!("{MISSING}"))
}

fn cmake_from_env() -> Option<PathBuf> {
    env::var_os("CMAKE").filter(|v| !v.is_empty()).map(PathBuf::from)
}

/// Configures the build directory the first time, and again from scratch
/// whenever the configure arguments change (another Visual Studio, Ninja
/// installed since): CMake cannot switch generator or instance in place.
fn configure(cmake: &Path, build_dir: &Path, args: &[String]) {
    let stamp = build_dir.join("runtime-build-configure.txt");
    let wanted = args.join("\n");
    if build_dir.exists() && fs::read_to_string(&stamp).ok().as_deref() != Some(wanted.as_str()) {
        eprintln!("Configuration changed: deleting {}", build_dir.display());
        fs::remove_dir_all(build_dir).unwrap();
    }
    if build_dir.join("CMakeCache.txt").exists() {
        // CMake reconfigures itself during the build when the CMakeLists or
        // the set of generated files changes.
        return;
    }
    let mut cmd = Command::new(cmake);
    cmd.args(args);
    run(&mut cmd, cmake, "configuring the recompiled code");
    fs::write(&stamp, wanted).unwrap();
}

fn build(cmake: &Path, build_dir: &Path) {
    let mut cmd = Command::new(cmake);
    cmd.arg("--build")
        .arg(build_dir)
        .args(["--config", "Release", "--parallel"]);
    // Cargo's job count (-j), so a limited cargo build stays limited.
    if let Ok(jobs) = env::var("NUM_JOBS") {
        cmd.arg(jobs);
    }
    run(&mut cmd, cmake, "building the recompiled code");
}

fn link_cxx_runtime() {
    let os = env::var("CARGO_CFG_TARGET_OS").unwrap();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap();
    match (os.as_str(), target_env.as_str()) {
        // The MSVC linker picks up the C++ runtime from the objects.
        ("windows", "msvc") => {}
        ("macos", _) => println!("cargo:rustc-link-lib=dylib=c++"),
        _ => println!("cargo:rustc-link-lib=dylib=stdc++"),
    }
}

fn has_ninja() -> bool {
    Command::new("ninja")
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}

/// CMake reads backslashes in -D values as escapes; give it forward slashes.
fn cmake_path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn run(cmd: &mut Command, program: &Path, what: &str) {
    // Cargo parses a build script's stdout for directives; keep CMake's
    // output out of it (Cargo shows stderr if the build fails, or with -vv).
    let status = cmd.stdout(std::io::stderr()).status().unwrap_or_else(|err| {
        panic!(
            "{what}: could not run {}: {err} (install CMake, or set CMAKE to its path)",
            program.display()
        )
    });
    if !status.success() {
        panic!("{what} failed ({status}); see the CMake output above");
    }
}

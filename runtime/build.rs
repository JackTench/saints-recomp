//! Builds the recompiled game code (build/recomp/, from ./build.sh) into a
//! static library with CMake and Clang, and links it into the runtime.
//!
//! The CMake build lives in build/runtime-native/ at the repository root, not
//! in Cargo's target directory, so it is shared by every Cargo profile (and
//! rust-analyzer) and stays incremental: only changed generated files are
//! recompiled. It is always an optimised build, because the generated code is
//! unusably slow, and its stack frames too large, at -O0.

use std::env;
use std::fs::File;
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

    if !recomp_dir.join("ppc_func_mapping.cpp").is_file() {
        panic!(
            "no recompiled code in {}: run ./build.sh (or build.ps1) first",
            recomp_dir.display()
        );
    }

    std::fs::create_dir_all(&build_dir).unwrap();
    // cargo build and rust-analyzer can run this script at the same time;
    // only one may drive the shared build directory.
    let lock = File::create(build_dir.join(".cargo-lock")).unwrap();
    lock.lock().unwrap();

    let windows = env::var("CARGO_CFG_TARGET_OS").unwrap() == "windows";
    configure(&native_dir, &build_dir, &recomp_dir, &simde_dir, windows);
    build(&build_dir);

    println!(
        "cargo:rustc-link-search=native={}",
        build_dir.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=saints_recomp");
    link_cxx_runtime();
}

fn configure(native_dir: &Path, build_dir: &Path, recomp_dir: &Path, simde_dir: &Path, windows: bool) {
    let mut cmd = Command::new("cmake");
    cmd.arg("-S").arg(native_dir).arg("-B").arg(build_dir);

    // The generator can only be chosen when the directory is first
    // configured; prefer Ninja, as build.sh does.
    if !build_dir.join("CMakeCache.txt").exists() && has_ninja() {
        cmd.args(["-G", "Ninja"]);
    }

    let cxx = if windows { "clang-cl" } else { "clang++" };
    cmd.arg(format!("-DCMAKE_CXX_COMPILER={cxx}"))
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg(format!("-DRECOMP_DIR={}", cmake_path(recomp_dir)))
        .arg(format!("-DSIMDE_DIR={}", cmake_path(simde_dir)));

    run(&mut cmd, "configuring the recompiled code");
}

fn build(build_dir: &Path) {
    let mut cmd = Command::new("cmake");
    cmd.arg("--build")
        .arg(build_dir)
        .args(["--config", "Release", "--parallel"]);
    // Cargo's job count (-j), so a limited cargo build stays limited.
    if let Ok(jobs) = env::var("NUM_JOBS") {
        cmd.arg(jobs);
    }
    run(&mut cmd, "building the recompiled code");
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

fn run(cmd: &mut Command, what: &str) {
    // Cargo parses a build script's stdout for directives; keep CMake's
    // output out of it (Cargo shows stderr if the build fails, or with -vv).
    let status = cmd
        .stdout(std::io::stderr())
        .status()
        .unwrap_or_else(|err| panic!("{what}: could not run cmake: {err}"));
    if !status.success() {
        panic!("{what} failed ({status}); see the CMake output above");
    }
}

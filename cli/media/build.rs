// Builds the two C codec libraries moqqy-media uses, from the copies in
// vendor/ (git submodules pinned to release tags), so nothing has to be
// installed but a C compiler and make:
//
//   libvpx  VP8 in and out, VP9 in. libvpx's own configure and make, with
//           its SIMD where the machine has an assembler for it.
//   libopus Opus in and out. Compiled file by file from Opus's own source
//           lists (*.mk), so it needs no CMake.
//
// A small C file (src/shim/vpx_shim.c) wraps libvpx's structs in plain
// functions, so the Rust side declares no libvpx struct layouts.
//
// Set MOQQY_SYSTEM_LIBVPX=1 to link an installed libvpx (pkg-config vpx)
// instead of building it.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=src/shim/vpx_shim.c");
    println!("cargo:rerun-if-env-changed=MOQQY_SYSTEM_LIBVPX");

    let vpx_include = if env::var_os("MOQQY_SYSTEM_LIBVPX").is_some_and(|v| v != "0") {
        let lib = pkg_config::Config::new()
            .atleast_version("1.8")
            .probe("vpx")
            .expect("MOQQY_SYSTEM_LIBVPX is set but pkg-config cannot find libvpx");
        lib.include_paths
    } else {
        vec![build_libvpx(&manifest, &out)]
    };

    let mut shim = cc::Build::new();
    shim.file("src/shim/vpx_shim.c").warnings(false);
    for dir in &vpx_include {
        shim.include(dir);
    }
    shim.compile("moqqy_vpx_shim");

    build_opus(&manifest);
}

fn vendor(manifest: &Path, name: &str) -> PathBuf {
    let dir = manifest.join("vendor").join(name);
    let marker = if name == "libvpx" {
        "configure"
    } else {
        "opus_sources.mk"
    };
    if !dir.join(marker).exists() {
        panic!(
            "\n\nmoqqy-meet-media needs the {name} source in {}.\n\
             It is a git submodule: run\n\n    git submodule update --init --recursive\n\n\
             in the moqqy-meet checkout and build again.\n\n",
            dir.display()
        );
    }
    dir
}

fn have(program: &str, arg: &str) -> bool {
    Command::new(program)
        .arg(arg)
        .output()
        .is_ok_and(|o| o.status.success())
}

/// libvpx's configure name for the Rust target, or None for plain C.
fn vpx_target(target: &str, has_asm: bool) -> &'static str {
    let (arch, os) = (
        env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default(),
        env::var("CARGO_CFG_TARGET_OS").unwrap_or_default(),
    );
    if env::var("HOST").ok().as_deref() != Some(target) {
        return "generic-gnu";
    }
    match (arch.as_str(), os.as_str()) {
        ("aarch64", "macos") => "arm64-darwin20-gcc",
        ("aarch64", "linux") => "arm64-linux-gcc",
        ("x86_64", "macos") if has_asm => "x86_64-darwin20-gcc",
        ("x86_64", "linux") if has_asm => "x86_64-linux-gcc",
        _ => "generic-gnu",
    }
}

/// Configures and makes libvpx in OUT_DIR; returns its include directory.
fn build_libvpx(manifest: &Path, out: &Path) -> PathBuf {
    let src = vendor(manifest, "libvpx");
    println!("cargo:rerun-if-changed={}", src.join("vpx_version.h").display());
    let target = env::var("TARGET").unwrap();
    let build = out.join("libvpx-build");
    let lib = build.join("libvpx.a");
    let stamp = build.join("moqqy-stamp");
    let has_asm = have("nasm", "-v") || have("yasm", "--version");
    let vpx_target = vpx_target(&target, has_asm);
    let wanted = format!("{vpx_target} v1");

    if !(lib.exists() && std::fs::read_to_string(&stamp).ok().as_deref() == Some(&wanted)) {
        let _ = std::fs::remove_dir_all(&build);
        std::fs::create_dir_all(&build).unwrap();
        let compiler = cc::Build::new().get_compiler();
        let mut configure = Command::new("sh");
        configure
            .current_dir(&build)
            .arg(src.join("configure"))
            .arg(format!("--target={vpx_target}"))
            .args([
                "--enable-pic",
                "--enable-static",
                "--disable-shared",
                "--enable-vp8",
                "--disable-vp9-encoder",
                "--enable-vp9-decoder",
                "--enable-realtime-only",
                "--disable-examples",
                "--disable-tools",
                "--disable-docs",
                "--disable-unit-tests",
                "--disable-install-docs",
                "--disable-install-bins",
                "--disable-webm-io",
                "--disable-libyuv",
                "--disable-debug",
                "--disable-debug-libs",
                "--disable-dependency-tracking",
            ])
            .env("CC", compiler.path())
            .env("LD", compiler.path());
        if vpx_target.starts_with("x86") {
            configure.arg(if have("nasm", "-v") { "--as=nasm" } else { "--as=yasm" });
        }
        run(&mut configure, "libvpx configure");
        let jobs = env::var("NUM_JOBS").unwrap_or_else(|_| "4".into());
        let make = if have("gmake", "--version") { "gmake" } else { "make" };
        run(
            Command::new(make)
                .current_dir(&build)
                .arg(format!("-j{jobs}"))
                .arg("libvpx.a")
                .env_remove("MAKEFLAGS")
                .env_remove("MFLAGS"),
            "libvpx make",
        );
        std::fs::write(&stamp, &wanted).unwrap();
    }
    println!("cargo:rustc-link-search=native={}", build.display());
    println!("cargo:rustc-link-lib=static=vpx");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-lib=pthread");
        println!("cargo:rustc-link-lib=m");
    }
    // vpx/*.h live in the source tree; vpx_config.h and friends in the build.
    let include = out.join("libvpx-include");
    let _ = std::fs::remove_dir_all(&include);
    std::fs::create_dir_all(include.join("vpx")).unwrap();
    for entry in std::fs::read_dir(src.join("vpx")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|e| e == "h") {
            std::fs::copy(&path, include.join("vpx").join(path.file_name().unwrap())).unwrap();
        }
    }
    include
}

fn run(cmd: &mut Command, what: &str) {
    let status = cmd.status().unwrap_or_else(|e| panic!("could not start {what}: {e}"));
    if !status.success() {
        panic!("{what} failed with {status}");
    }
}

/// The source files a *.mk list names, e.g. CELT_SOURCES.
fn mk_list(dir: &Path, file: &str, name: &str) -> Vec<PathBuf> {
    let text = std::fs::read_to_string(dir.join(file)).unwrap();
    let mut files = Vec::new();
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.trim().strip_prefix(name) else {
            continue;
        };
        if !rest.trim_start().starts_with('=') {
            continue;
        }
        let mut current = rest.trim_start()[1..].to_string();
        loop {
            let more = current.trim_end().ends_with('\\');
            for word in current.trim_end_matches('\\').split_whitespace() {
                files.push(dir.join(word));
            }
            if !more {
                break;
            }
            current = lines.next().unwrap_or_default().to_string();
        }
        break;
    }
    assert!(!files.is_empty(), "{name} is empty in {file}");
    files
}

fn build_opus(manifest: &Path) {
    let dir = vendor(manifest, "opus");
    let mut files = Vec::new();
    files.extend(mk_list(&dir, "celt_sources.mk", "CELT_SOURCES"));
    files.extend(mk_list(&dir, "silk_sources.mk", "SILK_SOURCES"));
    files.extend(mk_list(&dir, "silk_sources.mk", "SILK_SOURCES_FLOAT"));
    files.extend(mk_list(&dir, "opus_sources.mk", "OPUS_SOURCES"));
    files.extend(mk_list(&dir, "opus_sources.mk", "OPUS_SOURCES_FLOAT"));
    let mut build = cc::Build::new();
    build
        .files(&files)
        .include(dir.join("include"))
        .include(dir.join("celt"))
        .include(dir.join("silk"))
        .include(dir.join("silk/float"))
        .include(&dir)
        .define("OPUS_BUILD", None)
        .define("USE_ALLOCA", None)
        .define("HAVE_LRINTF", "1")
        .define("HAVE_LRINT", "1")
        .define("HAVE_STDINT_H", "1")
        .define("PACKAGE_VERSION", "\"1.5.2\"")
        .warnings(false)
        .opt_level(2);
    build.compile("opus");
}

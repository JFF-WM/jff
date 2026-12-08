//! Two jobs. It tells the binary which build it is (`JFF_REV`, `JFF_BUILT`, shown by `jff --version`),
//! and it builds the `window-stream` encoder (`src/feature/window_stream/encode.c`) against FFmpeg.
//!
//! Needs the FFmpeg development files for libavcodec, libavfilter, libavutil and libswscale
//! (Debian/Ubuntu: `libavcodec-dev libavfilter-dev libavutil-dev libswscale-dev`, Arch: `ffmpeg`,
//! Fedora: `ffmpeg-free-devel`) and `pkg-config`. When they are found it sets `cfg(have_ffmpeg)`,
//! which switches `feature/window_stream/ffi.rs` from its stub (every `window-stream` fails with
//! "requires FFmpeg development headers") to the real encoder. Set `JFF_NO_FFMPEG=1` to build
//! without it on purpose. A jff built without it still runs, only `window-stream` is missing.

use std::env;
use std::path::PathBuf;
use std::process::Command;

const LIBS: [&str; 4] = ["libavcodec", "libavfilter", "libavutil", "libswscale"];
const SOURCE: &str = "src/feature/window_stream/encode.c";

/// The output of a command, trimmed, `None` when it is missing or fails.
fn run(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `JFF_REV` (`abc1234`, with `-dirty` when the tree has changes) and `JFF_BUILT` (local time).
fn build_info() {
    let mut rev = run("git", &["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    if run("git", &["status", "--porcelain"]).is_some_and(|s| !s.is_empty()) {
        rev.push_str("-dirty");
    }
    let built = run("date", &["+%Y-%m-%d %H:%M:%S %z"]).unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=JFF_REV={rev}");
    println!("cargo:rustc-env=JFF_BUILT={built}");
    // the script reruns when a source file changes, so the time and `-dirty` stay current
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/index");
}

fn main() {
    build_info();
    println!("cargo:rustc-check-cfg=cfg(have_ffmpeg)");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={SOURCE}");
    println!("cargo:rerun-if-env-changed=JFF_NO_FFMPEG");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");

    if env::var_os("JFF_NO_FFMPEG").is_some() {
        println!("cargo:warning=JFF_NO_FFMPEG is set: window-stream is built without FFmpeg");
        return;
    }

    // Look the libraries up without emitting link flags yet: the static encoder library must come
    // first on the link line, or a linker that drops unused libraries would drop these.
    let mut includes: Vec<PathBuf> = Vec::new();
    let mut link_paths: Vec<PathBuf> = Vec::new();
    let mut link_libs: Vec<String> = Vec::new();
    for name in LIBS {
        match pkg_config::Config::new().cargo_metadata(false).probe(name) {
            Ok(lib) => {
                includes.extend(lib.include_paths);
                link_paths.extend(lib.link_paths);
                link_libs.extend(lib.libs);
            }
            Err(err) => {
                println!(
                    "cargo:warning=window-stream is NOT built in: {name} development files not found ({err}). \
                     Install the FFmpeg development packages (libavcodec, libavfilter, libavutil, libswscale) and pkg-config."
                );
                return;
            }
        }
    }
    includes.sort();
    includes.dedup();

    cc::Build::new()
        .file(SOURCE)
        .includes(&includes)
        .warnings(false)
        .compile("jff_stream_enc");

    link_paths.sort();
    link_paths.dedup();
    for path in &link_paths {
        println!("cargo:rustc-link-search=native={}", path.display());
    }
    let mut seen = Vec::new();
    for lib in link_libs {
        if !seen.contains(&lib) {
            println!("cargo:rustc-link-lib={lib}");
            seen.push(lib);
        }
    }
    println!("cargo:rustc-cfg=have_ffmpeg");
}

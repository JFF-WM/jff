//! Build script: compiles the two FFmpeg shims and sets `cfg(have_ffmpeg)`.
//!
//!   src/feature/window_stream/encode.c   (encoder, libavcodec/libavfilter/libswscale)
//!   src/feature/phone_cast/decode.c      (decoder, libavcodec/libswscale)
//!
//! Both go into ONE static library, so a C file missing from this list shows up as an
//! "undefined symbol: jff_*" error at link time.

use std::path::PathBuf;
use std::process::Command;

const C_SOURCES: &[&str] = &[
    "src/feature/window_stream/encode.c",
    "src/feature/phone_cast/decode.c",
];

const FFMPEG_LIBS: &[&str] = &["libavcodec", "libavfilter", "libavutil", "libswscale"];

fn main() {
    println!("cargo:rustc-check-cfg=cfg(have_ffmpeg)");
    println!("cargo:rerun-if-changed=build.rs");
    for src in C_SOURCES {
        println!("cargo:rerun-if-changed={src}");
    }
    println!("cargo:rerun-if-changed=.git/HEAD");

    version_info();
    translations();
    ffmpeg();
}

/// `catalogs.rs` lists every `po/*.po` for `src/primitives/i18n.rs`, so a new language is only a
/// new file.
fn translations() {
    println!("cargo:rerun-if-changed=po");
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let mut files: Vec<PathBuf> = std::fs::read_dir(root.join("po"))
        .map(|dir| dir.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default();
    files.retain(|file| file.extension().is_some_and(|e| e == "po"));
    files.sort();
    let mut list = String::from("&[");
    for file in &files {
        let name = file.file_stem().unwrap_or_default().to_string_lossy();
        list += &format!("({name:?}, include_str!({file:?})),");
    }
    list.push(']');
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("catalogs.rs"), list).expect("writing the list of translations");
}

/// `JFF_REV` and `JFF_BUILT`, read with `env!` in `src/app/run.rs`.
fn version_info() {
    let rev = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let built = Command::new("date")
        .args(["-u", "+%Y-%m-%d"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=JFF_REV={rev}");
    println!("cargo:rustc-env=JFF_BUILT={built}");
}

fn ffmpeg() {
    // First pass: only collect include paths, emit nothing. The static library has to be
    // emitted to cargo BEFORE the shared libav* libs it depends on, or the linker drops it.
    let mut includes: Vec<PathBuf> = Vec::new();
    for lib in FFMPEG_LIBS {
        match pkg_config::Config::new().cargo_metadata(false).probe(lib) {
            Ok(l) => includes.extend(l.include_paths),
            Err(e) => {
                println!("cargo:warning=FFmpeg not found ({lib}: {e}); building without window-stream / phone-cast");
                return;
            }
        }
    }
    includes.sort();
    includes.dedup();

    let mut build = cc::Build::new();
    for src in C_SOURCES {
        build.file(src);
    }
    for inc in &includes {
        build.include(inc);
    }
    build
        .warnings(false)
        .opt_level(2)
        .compile("jff_ffmpeg_shims");

    // Second pass: now emit the link directives for libav*.
    for lib in FFMPEG_LIBS {
        pkg_config::Config::new()
            .probe(lib)
            .unwrap_or_else(|e| panic!("{lib}: {e}"));
    }

    println!("cargo:rustc-cfg=have_ffmpeg");
}

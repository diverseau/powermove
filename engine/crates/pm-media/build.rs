//! Links pm-media's native dependencies and generates their bindings.
//!
//! * **FFmpeg**: Powermove's LGPL build (`engine/third_party/ffmpeg/build.sh`)
//!   at `PM_FFMPEG_DIR` (`engine/env.sh` sets it), linked as dylibs. Bindings
//!   come from that build's headers, so struct layouts are exact for the
//!   version that ships.
//! * **dav1d, OpenEXRCore and libjpeg-turbo**: static libraries from
//!   `native/build.sh` (pinned, checksummed sources) at `PM_MEDIA_NATIVE_DIR`,
//!   by default a directory named after the stamp (the checksum of
//!   `native/sources.lock` and `native/build.sh`), so worktrees on different
//!   versions of the script never replace each other's build. When the staged
//!   build is missing, this script runs `native/build.sh` (about a minute;
//!   downloads are cached).
//! * **Apple frameworks**: VideoToolbox, CoreMedia, CoreVideo, CoreFoundation,
//!   ImageIO, CoreGraphics.
//!
//! On Windows FFmpeg is an LGPL shared build (DLLs with MSVC import
//! libraries) and the static libraries come from vcpkg's
//! `x64-windows-static-md` triplet; `engine/scripts/windows/setup.ps1`
//! fetches and builds both into `%LOCALAPPDATA%\powermove-engine`.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::process::Command;

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").expect("HOME"))
}

fn windows() -> bool {
    std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows")
}

/// `%LOCALAPPDATA%\powermove-engine` (Windows setup, engine/scripts/windows).
fn windows_cache() -> PathBuf {
    PathBuf::from(std::env::var("LOCALAPPDATA").expect("LOCALAPPDATA")).join("powermove-engine")
}

fn ffmpeg_dir() -> PathBuf {
    let dir = std::env::var_os("PM_FFMPEG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            if windows() {
                windows_cache().join("ffmpeg")
            } else {
                home().join("Library/Caches/powermove-engine/ffmpeg/out")
            }
        });
    let lib = if windows() {
        "lib/avcodec.lib"
    } else {
        "lib/libavcodec.dylib"
    };
    if !dir.join("include/libavcodec/avcodec.h").is_file() || !dir.join(lib).exists() {
        panic!(
            "pm-media needs Powermove's FFmpeg build at {} (PM_FFMPEG_DIR). Build it with \
             engine/third_party/ffmpeg/build.sh and `source engine/env.sh` \
             (on Windows: engine/scripts/windows/setup.ps1).",
            dir.display()
        );
    }
    dir
}

fn native_dir(manifest: &Path) -> PathBuf {
    if windows() {
        let dir = std::env::var_os("PM_MEDIA_NATIVE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| windows_cache().join("vcpkg/installed/x64-windows-static-md"));
        if !dir.join("lib/dav1d.lib").is_file() {
            panic!(
                "pm-media needs dav1d, OpenEXRCore and TurboJPEG at {} (PM_MEDIA_NATIVE_DIR). \
                 Build them with engine/scripts/windows/setup.ps1.",
                dir.display()
            );
        }
        return dir;
    }
    let native = manifest.join("native");
    let lock = native.join("sources.lock");
    let script = native.join("build.sh");
    println!("cargo:rerun-if-changed={}", lock.display());
    println!("cargo:rerun-if-changed={}", script.display());
    let mut h = Sha256::new();
    h.update(std::fs::read(&lock).expect("native/sources.lock"));
    h.update(std::fs::read(&script).expect("native/build.sh"));
    let target = std::env::var("TARGET").expect("Cargo target");
    let arch = if target.starts_with("x86_64-") {
        "x86_64"
    } else {
        "arm64"
    };
    h.update(arch.as_bytes());
    let stamp: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let cache = home().join("Library/Caches/powermove-engine/media-native");
    let dir = std::env::var_os("PM_MEDIA_NATIVE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| cache.join(format!("out-{}", &stamp[..16])));
    let current = std::fs::read_to_string(dir.join("stamp"))
        .map(|s| s.trim() == stamp)
        .unwrap_or(false);
    if !current {
        println!(
            "cargo:warning=building pm-media native libraries (dav1d, OpenEXRCore, JPEG) into {}",
            dir.display()
        );
        let status = Command::new("bash")
            .arg(&script)
            .env("PM_MEDIA_NATIVE_DIR", &dir)
            .env("PM_MEDIA_NATIVE_ARCH", arch)
            .env(
                "PM_MEDIA_NATIVE_WORK",
                cache.join(format!("work-{}", &stamp[..16])),
            )
            .status()
            .expect("run native/build.sh");
        assert!(
            status.success(),
            "native/build.sh failed; run it by hand to see the log"
        );
        let built = std::fs::read_to_string(dir.join("stamp")).unwrap_or_default();
        assert_eq!(
            built.trim(),
            stamp,
            "native/build.sh wrote a different stamp"
        );
    }
    dir
}

fn bindings(name: &str, header: &str, include: &[&Path], allow: &[&str], out: &Path) {
    let mut b = bindgen::Builder::default()
        .header_contents(&format!("{name}.h"), header)
        .default_enum_style(bindgen::EnumVariation::Consts)
        .prepend_enum_name(false)
        .layout_tests(false)
        .derive_default(true)
        .generate_comments(false)
        .size_t_is_usize(true);
    for dir in include {
        b = b.clang_arg(format!("-I{}", dir.display()));
    }
    for pattern in allow {
        b = b
            .allowlist_function(pattern)
            .allowlist_type(pattern)
            .allowlist_var(pattern);
    }
    b.generate()
        .unwrap_or_else(|e| panic!("bindgen {name}: {e}"))
        .write_to_file(out.join(format!("{name}.rs")))
        .expect("write bindings");
}

fn main() {
    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PM_FFMPEG_DIR");
    println!("cargo:rerun-if-env-changed=PM_MEDIA_NATIVE_DIR");

    // FFmpeg dylibs. Symlinked into OUT_DIR so `cargo test` and `cargo run`
    // put them on the dynamic library path for this crate and its dependents
    // (cargo only does that for search paths inside the target directory).
    let ff = ffmpeg_dir();
    if windows() {
        link_ffmpeg_windows(&ff, &out);
    } else {
        link_ffmpeg_dylibs(&ff, &out);
    }
    let ff_inc = ff.join("include");
    bindings(
        "ffmpeg",
        "#include <libavformat/avformat.h>\n#include <libavcodec/avcodec.h>\n#include <libavutil/avutil.h>\n\
         #include <libavutil/pixdesc.h>\n#include <libavutil/imgutils.h>\n#include <libavutil/buffer.h>\n\
         #include <libavutil/frame.h>\n#include <libavutil/dict.h>\n#include <libavutil/opt.h>\n\
         #include <libavutil/mastering_display_metadata.h>\n#include <libavutil/display.h>\n\
         #include <libavutil/channel_layout.h>\n#include <libavutil/samplefmt.h>\n#include <libavutil/error.h>\n\
         #include <libavutil/log.h>\n#include <libavutil/timecode.h>\n#include <libswscale/swscale.h>\n",
        &[&ff_inc],
        &[
            "av_.*",
            "avformat_.*",
            "avcodec_.*",
            "avio_.*",
            "AV.*",
            "FF_.*",
            "LIBAV.*",
            "sws_.*",
            "Sws.*",
            "SWS_.*",
        ],
        &out,
    );

    // dav1d and OpenEXRCore, static.
    let native = native_dir(&manifest);
    println!(
        "cargo:rustc-link-search=native={}",
        native.join("lib").display()
    );
    println!("cargo:rustc-link-lib=static=dav1d");
    println!("cargo:rustc-link-lib=static=OpenEXRCore-3_5");
    println!("cargo:rustc-link-lib=static=turbojpeg");
    if windows() {
        // vcpkg builds OpenEXRCore against libdeflate, zstd and OpenJPH, and
        // TurboJPEG against libspng and zlib; MSVC's C++ runtime comes in
        // through the objects' default libraries.
        for lib in ["deflatestatic", "zstd", "openjph.0.32", "spng_static", "libzs"] {
            println!("cargo:rustc-link-lib=static={lib}");
        }
    } else {
        println!("cargo:rustc-link-lib=dylib=c++");
    }
    if std::env::var("TARGET").is_ok_and(|target| target.starts_with("x86_64-apple-darwin")) {
        // OpenEXR's Intel target clones use clang's CPU dispatch helpers.
        // Rust's final link suppresses default C libraries; retain the runtime
        // explicitly rather than leaving hidden RIP-relative symbols to dyld.
        let runtime = Command::new("clang")
            .arg("--print-file-name=libclang_rt.osx.a")
            .output()
            .expect("locate clang's Darwin runtime");
        assert!(runtime.status.success(), "clang runtime lookup failed");
        let runtime = PathBuf::from(
            String::from_utf8(runtime.stdout)
                .expect("clang runtime path")
                .trim(),
        );
        assert!(runtime.is_file(), "clang's Darwin runtime is missing");
        println!(
            "cargo:rustc-link-search=native={}",
            runtime.parent().unwrap().display()
        );
        println!("cargo:rustc-link-lib=static=clang_rt.osx");
    }

    let inc = native.join("include");
    bindings(
        "dav1d",
        "#include <dav1d/dav1d.h>\n",
        &[&inc],
        &["dav1d_.*", "Dav1d.*", "DAV1D_.*"],
        &out,
    );
    bindings(
        "openexr",
        "#include <openexr/openexr.h>\n",
        &[&inc, &inc.join("openexr")],
        &["exr_.*", "EXR_.*", "_priv_exr.*"],
        &out,
    );

    bindings(
        "turbojpeg",
        if windows() {
            // vcpkg installs the header at the include root.
            "#include <stddef.h>\n#include <turbojpeg.h>\n"
        } else {
            "#include <stddef.h>\n#include <turbojpeg/turbojpeg.h>\n"
        },
        &[&inc],
        &["tj.*", "TJ.*"],
        &out,
    );

    if windows() {
        return;
    }
    for fw in [
        "CoreFoundation",
        "CoreMedia",
        "CoreVideo",
        "VideoToolbox",
        "ImageIO",
        "CoreGraphics",
    ] {
        println!("cargo:rustc-link-lib=framework={fw}");
    }
}

fn link_ffmpeg_dylibs(ff: &Path, out: &Path) {
    let ff_lib = out.join("ffmpeg-lib");
    let _ = std::fs::remove_dir_all(&ff_lib);
    std::fs::create_dir_all(&ff_lib).unwrap();
    for entry in std::fs::read_dir(ff.join("lib")).unwrap() {
        let entry = entry.unwrap();
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".dylib") {
            #[cfg(unix)]
            std::os::unix::fs::symlink(entry.path(), ff_lib.join(&name)).unwrap();
        }
    }
    println!("cargo:rustc-link-search=native={}", ff_lib.display());
    for lib in ["avformat", "avcodec", "avutil", "swscale"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    // Test and example binaries of this package find the dylibs without the
    // environment too.
    println!(
        "cargo:rustc-link-arg=-Wl,-rpath,{}",
        ff.join("lib").display()
    );
    println!("cargo:ffmpeg_lib={}", ff.join("lib").display());
}

/// FFmpeg's import libraries, and its DLLs copied beside the binaries cargo
/// builds (`target/<profile>` and its `deps`, `examples`) so tests, examples
/// and `cargo run` load them without PATH.
fn link_ffmpeg_windows(ff: &Path, out: &Path) {
    println!("cargo:rustc-link-search=native={}", ff.join("lib").display());
    for lib in ["avformat", "avcodec", "avutil", "swscale"] {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    // OUT_DIR is target/<profile>/build/pm-media-<hash>/out.
    let profile = out.ancestors().nth(3).expect("target profile directory");
    for dir in [profile.to_path_buf(), profile.join("deps"), profile.join("examples")] {
        std::fs::create_dir_all(&dir).unwrap();
        for entry in std::fs::read_dir(ff.join("bin")).unwrap() {
            let entry = entry.unwrap();
            let name = entry.file_name();
            if name.to_string_lossy().ends_with(".dll") {
                let to = dir.join(&name);
                let stale = std::fs::metadata(&to)
                    .map(|m| m.len() != entry.metadata().unwrap().len())
                    .unwrap_or(true);
                if stale {
                    std::fs::copy(entry.path(), &to).unwrap();
                }
            }
        }
    }
    println!("cargo:ffmpeg_lib={}", ff.join("bin").display());
}

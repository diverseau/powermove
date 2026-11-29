fn main() {
    // The commit telemetry reports as `build`: the release build sets it;
    // development builds read "dev".
    println!("cargo:rerun-if-env-changed=PM_BUILD_COMMIT");
    let commit = std::env::var("PM_BUILD_COMMIT").unwrap_or_else(|_| "dev".into());
    println!("cargo:rustc-env=PM_BUILD_COMMIT={commit}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-mmacosx-version-min=14.0");
        println!("cargo:rustc-link-arg=-Wl,-rpath,@executable_path/../Frameworks");
        // Link arguments on pm-studio itself do not propagate through every
        // intermediate Rust crate to this executable. Keep an explicit dev
        // OIDN install discoverable; packaging relocates it to Frameworks.
        println!("cargo:rerun-if-env-changed=OIDN_DIR");
        if let Some(dir) = std::env::var_os("OIDN_DIR") {
            println!(
                "cargo:rustc-link-arg=-Wl,-rpath,{}",
                std::path::PathBuf::from(dir).join("lib").display()
            );
        }
        println!("cargo:rerun-if-env-changed=PM_FFMPEG_DIR");
        if let Some(dir) = std::env::var_os("PM_FFMPEG_DIR") {
            println!(
                "cargo:rustc-link-arg=-Wl,-rpath,{}",
                std::path::PathBuf::from(dir).join("lib").display()
            );
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // macOS gives the main thread 8 MB of stack; Windows reserves 1 MB
        // unless the executable asks for more.
        println!("cargo:rustc-link-arg-bins=/STACK:8388608");
        windows_resources();
    }
}

/// The executable's icon (the macOS icon's PNG sizes, read from
/// `bundle/icon.icns`) and its version details. Its manifest is gpui's
/// (`windows-manifest`: Per-Monitor v2 scaling, the current common controls).
#[cfg(windows)]
fn windows_resources() {
    use std::path::PathBuf;
    let here = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icns = here.join("../../bundle/icon.icns");
    println!("cargo:rerun-if-changed={}", icns.display());
    let icon = out.join("powermove.ico");
    std::fs::write(&icon, ico_from_icns(&std::fs::read(&icns).unwrap())).unwrap();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let mut parts: Vec<u16> = version.split('.').map(|p| p.parse().unwrap_or(0)).collect();
    parts.resize(4, 0);
    let numeric = parts.iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    let path = |p: &std::path::Path| p.display().to_string().replace('\\', "/");
    let rc = format!(
        r#"#include <winver.h>
1 ICON "{icon}"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEOS VOS_NT_WINDOWS32
FILETYPE VFT_APP
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "Powermove"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "powermove-native"
      VALUE "OriginalFilename", "powermove-native.exe"
      VALUE "ProductName", "Powermove"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#,
        icon = path(&icon),
    );
    let rc_file = out.join("powermove.rc");
    std::fs::write(&rc_file, rc).unwrap();
    embed_resource::compile(&rc_file, embed_resource::NONE).manifest_optional().unwrap();
}
#[cfg(not(windows))]
fn windows_resources() {}

/// An `.ico` of the PNG images in an `.icns` (one per size, at most 256
/// pixels, as an icon's entries can be).
#[cfg(windows)]
fn ico_from_icns(icns: &[u8]) -> Vec<u8> {
    let be = |b: &[u8]| u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    let mut images: Vec<(u32, &[u8])> = Vec::new();
    let mut at = 8;
    while at + 8 <= icns.len() {
        let len = be(&icns[at + 4..]) as usize;
        let data = &icns[at + 8..(at + len).min(icns.len())];
        if data.starts_with(b"\x89PNG\r\n\x1a\n") && data.len() > 24 {
            let side = be(&data[16..]);
            if side <= 256 && !images.iter().any(|(s, _)| *s == side) {
                images.push((side, data));
            }
        }
        at += len.max(8);
    }
    images.sort_by_key(|(side, _)| *side);
    let mut ico = vec![0, 0, 1, 0];
    ico.extend((images.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * images.len() as u32;
    for (side, data) in &images {
        let byte = if *side >= 256 { 0 } else { *side as u8 };
        ico.extend([byte, byte, 0, 0]);
        ico.extend(1u16.to_le_bytes());
        ico.extend(32u16.to_le_bytes());
        ico.extend((data.len() as u32).to_le_bytes());
        ico.extend(offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for (_, data) in &images {
        ico.extend(*data);
    }
    ico
}

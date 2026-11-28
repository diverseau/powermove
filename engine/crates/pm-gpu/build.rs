//! On Windows, copies DXC (`dxcompiler.dll`, `dxil.dll`) beside the binaries
//! cargo builds (`target/<profile>` and its `deps`, `examples`) so the
//! DirectX 12 device compiles shaders with it rather than FXC, which rejects
//! some of naga's HLSL (`device::dx12_compiler`). `PM_DXC_DIR`, else
//! `%LOCALAPPDATA%\powermove-engine\dxc\bin\x64` (engine/scripts/windows/setup.ps1).

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=PM_DXC_DIR");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let dir = std::env::var_os("PM_DXC_DIR").map(PathBuf::from).or_else(|| {
        std::env::var_os("LOCALAPPDATA")
            .map(|d| PathBuf::from(d).join("powermove-engine/dxc/bin/x64"))
    });
    let Some(dir) = dir.filter(|d| d.join("dxcompiler.dll").is_file()) else {
        println!(
            "cargo:warning=DXC not found (PM_DXC_DIR); DirectX 12 shaders compile with FXC. \
             Run engine/scripts/windows/setup.ps1."
        );
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    // OUT_DIR is target/<profile>/build/pm-gpu-<hash>/out.
    let profile = out.ancestors().nth(3).expect("target profile directory");
    for target in [profile.to_path_buf(), profile.join("deps"), profile.join("examples")] {
        std::fs::create_dir_all(&target).unwrap();
        for name in ["dxcompiler.dll", "dxil.dll"] {
            let from = dir.join(name);
            let to = target.join(name);
            let stale = std::fs::metadata(&to)
                .map(|m| m.len() != std::fs::metadata(&from).map(|f| f.len()).unwrap_or(0))
                .unwrap_or(true);
            if stale {
                std::fs::copy(&from, &to).unwrap();
            }
        }
    }
}

use std::env;
use std::path::PathBuf;

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let manifest_path = manifest_dir.join("app.manifest");
    println!("cargo:rerun-if-changed={}", manifest_path.display());

    // Embed PerMonitorV2 manifest into fastview.exe.
    println!("cargo:rustc-link-arg-bin=fastview=/MANIFEST:EMBED");
    println!(
        "cargo:rustc-link-arg-bin=fastview=/MANIFESTINPUT:{}",
        manifest_path.display()
    );

    // Delay-load graphics DLLs so Daemon mode never loads D3D11/DXGI/GPU drivers.
    println!("cargo:rustc-link-lib=delayimp");
    for dll in ["d3d11.dll", "dxgi.dll", "dcomp.dll", "d3dcompiler_47.dll"] {
        println!("cargo:rustc-link-arg-bin=fastview=/DELAYLOAD:{dll}");
    }
}

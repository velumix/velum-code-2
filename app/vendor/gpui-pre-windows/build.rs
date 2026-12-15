#![allow(clippy::disallowed_methods, reason = "build scripts are exempt")]

fn main() {
    // VELUM PATCH: Windows GPUI renderer now runs on DirectX 12 via gpui-pre-wgpu
    // (WGSL -> DX12 DXIL at pipeline creation), so legacy DX11 fxc.exe compilation is skipped.
    println!("cargo:rerun-if-changed=build.rs");
}

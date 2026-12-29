fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/tray/macos.m");
        cc::Build::new()
            .file("src/tray/macos.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("tamiox_tray");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
    tauri_build::build()
}

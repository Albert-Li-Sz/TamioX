#[cfg(target_os = "macos")]
fn layered_icon() {
    use std::{env, fs, path::Path, process::Command};

    // Tamio's Icon Composer layers are covered by src/licenses/Tamio-LICENSE.txt. Keep the
    // ordinary ICNS in the bundle for older macOS and command-line-only builds.
    println!("cargo:rerun-if-changed=icons/TamioX.icon");
    println!("cargo:rerun-if-changed=../src/licenses/Tamio-LICENSE.txt");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    let resources = Path::new("target/layered-icon");
    fs::create_dir_all(resources).expect("create the macOS icon resource directory");
    let destination = resources.join("Assets.car");
    let xcode = Command::new("xcodebuild")
        .arg("-version")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| {
            text.strip_prefix("Xcode ")?
                .split('.')
                .next()?
                .parse::<u32>()
                .ok()
        });
    if xcode.is_none_or(|major| major < 26) {
        if destination.exists() {
            fs::remove_file(destination).expect("remove stale macOS icon catalog");
        }
        println!("cargo:warning=Using the ICNS app icon. Layered icons require Xcode 26 or newer.");
        return;
    }

    let out = std::path::PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let status = Command::new("xcrun")
        .args([
            "actool",
            "--platform",
            "macosx",
            "--target-device",
            "mac",
            "--minimum-deployment-target",
            "14.0",
            "--app-icon",
            "TamioX",
            "--output-partial-info-plist",
        ])
        .arg(out.join("icon-info.plist"))
        .arg("--compile")
        .arg(&out)
        .arg("icons/TamioX.icon")
        .status()
        .expect("run the Xcode asset catalog compiler");
    assert!(
        status.success(),
        "failed to compile the layered application icon"
    );
    fs::copy(out.join("Assets.car"), destination).expect("stage the macOS icon catalog");
}

fn main() {
    #[cfg(target_os = "macos")]
    {
        layered_icon();
        println!("cargo:rerun-if-changed=src/tray/macos.m");
        println!("cargo:rerun-if-changed=src/files/picker.m");
        println!("cargo:rerun-if-changed=src/terminal_paste.m");
        cc::Build::new()
            .file("src/tray/macos.m")
            .file("src/files/picker.m")
            .file("src/terminal_paste.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("tamiox_tray");
        println!("cargo:rustc-link-lib=framework=AppKit");
    }
    tauri_build::build()
}

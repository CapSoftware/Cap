#[path = "../../scripts/diagnostic-build.rs"]
mod diagnostic_build;

fn main() {
    diagnostic_build::emit();
    cap_i18n_build::build("locales");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
        let minimum = std::env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "12.3".into());
        let min_version_flag = format!("-mmacosx-version-min={minimum}");
        println!("cargo:rerun-if-changed=native/exception_guard.m");
        cc::Build::new()
            .file("native/exception_guard.m")
            .flag(&min_version_flag)
            .flag("-fobjc-exceptions")
            .flag("-fno-objc-arc")
            .compile("cap_exception_guard");
        println!("cargo:rustc-link-lib=framework=Foundation");
        build_live_text(&minimum);
        if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("aarch64") {
            println!("cargo:rerun-if-changed=native/hdr_screenshot.m");
            cc::Build::new()
                .file("native/hdr_screenshot.m")
                .flag(&min_version_flag)
                .flag("-fobjc-arc")
                .compile("cap_hdr_screenshot");
            for framework in ["ScreenCaptureKit", "ImageIO", "CoreImage", "CoreGraphics"] {
                println!("cargo:rustc-link-lib=framework={framework}");
            }
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Export dispatch constructs media futures on the UI thread before Tokio can poll them.
        println!("cargo:rustc-link-arg-bin=cap-gpui=/STACK:16777216");
    }

    let icon = "icons/icon.ico";
    println!("cargo:rerun-if-changed={icon}");
    tauri_winres::WindowsResource::new()
        .set_icon_with_id(icon, "1")
        .set("ProductName", "Cap")
        .set("FileDescription", "Cap")
        .set("OriginalFilename", "Cap.exe")
        .compile()
        .expect("failed to compile the Cap Windows icon resource");
}

/// `native/live_text.swift` as a static library: Live Text is a Swift-only
/// API. VisionKit is weak-linked, since Cap still starts on macOS 12.
fn build_live_text(minimum: &str) {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    let source = "native/live_text.swift";
    println!("cargo:rerun-if-changed={source}");
    let out = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86_64") => "x86_64",
        other => panic!("no Swift target for {other:?}"),
    };
    let xcrun = |args: &[&str]| -> String {
        let output = Command::new("xcrun")
            .args(args)
            .output()
            .unwrap_or_else(|error| panic!("xcrun {args:?}: {error}"));
        assert!(
            output.status.success(),
            "xcrun {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    let library = out.join("libcap_live_text.a");
    let status = Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc"])
        .args(["-parse-as-library", "-emit-library", "-static", "-O"])
        .args(["-module-name", "CapLiveText", "-swift-version", "5"])
        .arg("-target")
        .arg(format!("{arch}-apple-macos{minimum}"))
        .args(["-Xfrontend", "-disable-autolink-framework"])
        .args(["-Xfrontend", "VisionKit"])
        .arg("-module-cache-path")
        .arg(out.join("swift-module-cache"))
        .arg(source)
        .arg("-o")
        .arg(&library)
        .status()
        .expect("swiftc could not be started");
    assert!(status.success(), "swiftc failed on {source}");

    let sdk = xcrun(&["--sdk", "macosx", "--show-sdk-path"]);
    let swiftc = PathBuf::from(xcrun(&["--sdk", "macosx", "--find", "swiftc"]));
    let toolchain = swiftc
        .parent()
        .and_then(Path::parent)
        .expect("swiftc sits in <toolchain>/usr/bin");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=cap_live_text");
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!(
        "cargo:rustc-link-search=native={}",
        toolchain.join("lib/swift/macosx").display()
    );
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
    println!("cargo:rustc-link-arg=-Wl,-weak_framework,VisionKit");
}

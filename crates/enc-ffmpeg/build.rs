fn main() {
    #[cfg(target_os = "macos")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let source = "src/video/h264_packet/worker/surface.m";
        println!("cargo:rerun-if-changed={source}");
        cc::Build::new()
            .file(source)
            .flag("-fobjc-arc")
            .compile("cap_surface");
        for name in [
            "Foundation",
            "CoreMedia",
            "CoreVideo",
            "IOSurface",
            "VideoToolbox",
        ] {
            println!("cargo:rustc-link-lib=framework={name}");
        }
    }
}

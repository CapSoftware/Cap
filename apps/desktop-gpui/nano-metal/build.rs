use std::{env, fs, path::PathBuf, process::Command};

fn xcrun(args: &[&str]) -> String {
    let result = Command::new("xcrun")
        .args(["--sdk", "macosx"])
        .args(args)
        .output()
        .expect("could not run xcrun");
    assert!(
        result.status.success(),
        "xcrun {args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap().trim().to_owned()
}

fn main() {
    println!("cargo:rerun-if-changed=vendor");
    println!("cargo:rerun-if-changed=Bridge.swift");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    if env::var("TARGET").as_deref() != Ok("aarch64-apple-darwin") {
        return;
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let metal = out.join("EmbeddedMetal.swift");
    let mut sources = String::new();
    for shader in ["Kernels", "Alignment"] {
        let license = if shader == "Kernels" {
            include_str!("vendor/LICENSE")
        } else {
            ""
        };
        let mut source = fs::read_to_string(format!("vendor/{shader}.metal")).unwrap();
        if shader == "Kernels" {
            source.push_str(&fs::read_to_string("vendor/Streaming.metal").unwrap());
        }
        sources.push_str(&format!(
            "let cap{shader} = ##\"\"\"\n/*{license}*/\n{source}\n\"\"\"##\n"
        ));
    }
    fs::write(&metal, sources).unwrap();
    let mut swift = fs::read_dir("vendor")
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "swift"))
        .collect::<Vec<_>>();
    swift.sort();
    let minimum = env::var("MACOSX_DEPLOYMENT_TARGET").unwrap_or_else(|_| "12.3".into());
    let status = Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc", "-parse-as-library"])
        .args([
            "-emit-library",
            "-static",
            "-O",
            "-whole-module-optimization",
        ])
        .args(["-module-name", "CapNanoMetal", "-swift-version", "5"])
        .arg("-target")
        .arg(format!("arm64-apple-macos{minimum}"))
        .arg("-module-cache-path")
        .arg(out.join("swift-module-cache"))
        .args(swift)
        .arg("Bridge.swift")
        .arg(metal)
        .arg("-o")
        .arg(out.join("libcap_nano_metal.a"))
        .status()
        .expect("could not run swiftc");
    assert!(status.success(), "failed to build the Nano Metal engine");

    let sdk = xcrun(&["--show-sdk-path"]);
    let swiftc = PathBuf::from(xcrun(&["--find", "swiftc"]));
    let toolchain = swiftc
        .ancestors()
        .nth(2)
        .expect("swiftc sits inside usr/bin");
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-search=native={sdk}/usr/lib/swift");
    println!(
        "cargo:rustc-link-search=native={}",
        toolchain.join("lib/swift/macosx").display()
    );
    println!("cargo:rustc-link-lib=static=cap_nano_metal");
    println!("cargo:rustc-link-arg=-Wl,-rpath,/usr/lib/swift");
}

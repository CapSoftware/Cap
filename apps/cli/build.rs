#[path = "../../scripts/diagnostic-build.rs"]
mod diagnostic_build;

use sha2::{Digest, Sha256};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
};

fn stage_demo_files(root: &Path, relative: &Path, out: &Path, music: &Path) -> io::Result<()> {
    let embedded = out.join("cap-demo").join(relative);
    fs::create_dir_all(&embedded)?;
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let file = relative.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            stage_demo_files(root, &file, out, music)?;
            continue;
        }
        let bytes = fs::read(entry.path())?;
        if relative == Path::new("assets/music")
            && file.extension().is_some_and(|ext| ext == "mp3")
            && fs::read(music.join(entry.file_name())).is_ok_and(|track| track == bytes)
        {
            fs::write(
                out.join("shared-music").join(entry.file_name()),
                Sha256::digest(&bytes),
            )?;
        } else {
            fs::write(embedded.join(entry.file_name()), bytes)?;
        }
    }
    Ok(())
}

// The cap-demo skill directory is embedded wholesale into the `cap` binary via
// `include_dir!` in src/agents.rs. That macro has no exclusion filter and does
// not respect .gitignore, so anything on disk under skill/cap-demo at build
// time gets baked into every binary built from this checkout. The skill's own
// docs instruct running `npm install` inside that directory (it uses
// Playwright), which would silently embed the entire node_modules tree —
// including playwright-core — bloating the shipped CLI and making builds
// non-reproducible. Guard against that here, loudly, at build time.
fn main() {
    diagnostic_build::emit();
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set");
    let node_modules = Path::new(&manifest_dir)
        .join("skill")
        .join("cap-demo")
        .join("node_modules");

    // Re-run this check whenever the embedded skill tree changes (including
    // when node_modules appears or disappears).
    println!("cargo:rerun-if-changed=skill/cap-demo");

    if node_modules.exists() {
        println!(
            "cargo:warning=skill/cap-demo/node_modules exists and would be embedded into the cap binary by include_dir!"
        );
        panic!(
            "\n\nskill/cap-demo/node_modules exists at build time.\n\
             The entire skill/cap-demo directory is embedded into the `cap` binary via \
             include_dir! (src/agents.rs), which does not respect .gitignore, so building \
             now would bake the whole node_modules tree (including playwright-core) into \
             every binary built from this checkout.\n\n\
             Fix: rm -rf apps/cli/skill/cap-demo/node_modules\n\
             (npm dependencies there are only needed at cap-demo runtime, never at build time.)\n\n"
        );
    }

    println!("cargo:rerun-if-env-changed=CAP_CLI_BUNDLE_MUSIC");
    println!("cargo:rustc-check-cfg=cfg(cap_cli_bundle_music)");
    if env::var("CAP_CLI_BUNDLE_MUSIC").as_deref() == Ok("1")
        && env::var("PROFILE").as_deref() == Ok("release")
    {
        let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
        let music = Path::new("../desktop-gpui/assets/music");
        println!("cargo:rerun-if-changed={}", music.display());
        for dir in ["cap-demo", "shared-music"] {
            let path = out.join(dir);
            if path.exists() {
                fs::remove_dir_all(&path).unwrap();
            }
            fs::create_dir_all(path).unwrap();
        }
        stage_demo_files(Path::new("skill/cap-demo"), Path::new(""), &out, music)
            .expect("could not stage cap-demo assets");
        println!("cargo:rustc-cfg=cap_cli_bundle_music");
    }
}

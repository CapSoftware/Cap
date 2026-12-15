fn main() {
    println!("cargo:rerun-if-changed=csrc/fast_composite.c");
    cc::Build::new()
        .file("csrc/fast_composite.c")
        .std("c11")
        .opt_level(3)
        .warnings(true)
        .compile("cap_fast_composite");
}

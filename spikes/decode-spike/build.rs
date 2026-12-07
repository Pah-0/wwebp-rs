fn main() {
    if let Ok(prefix) = std::env::var("PREFIX") {
        println!("cargo:rustc-link-search=native={prefix}/lib");
    }
    for lib in ["avformat", "avcodec", "avutil", "swscale"] {
        println!("cargo:rustc-link-lib={lib}");
    }
    println!("cargo:rerun-if-env-changed=PREFIX");
}

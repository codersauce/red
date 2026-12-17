fn main() {
    let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let lib = root.join("../../../target/lab").canonicalize().unwrap();
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=dylib=revidelab");
    println!("cargo:rerun-if-changed=../shared/build.rs");
    println!("cargo:rerun-if-changed=../shared/lab.rs");
    println!(
        "cargo:rerun-if-changed={}/librevidelab.dylib",
        lib.display()
    );
}

fn main() {
    use std::path::Path;
    let prefix = Path::new("/opt/homebrew/opt/uhd");
    let mut cc = cc::Build::new();
    cc.file("src/sdr/uhd.c");
    if prefix.join("include/uhd.h").is_file() {
        cc.include(prefix.join("include")).compile("memre_uhd");
        println!(
            "cargo:rustc-link-search=native={}",
            prefix.join("lib").display()
        );
        println!("cargo:rustc-link-lib=uhd");
    } else {
        let uhd = pkg_config::Config::new()
            .cargo_metadata(false)
            .probe("uhd")
            .expect("Kurulu UHD başlıkları ve libuhd gerekli");
        cc.includes(uhd.include_paths).compile("memre_uhd");
        for path in uhd.link_paths {
            println!("cargo:rustc-link-search=native={}", path.display());
        }
        for lib in uhd.libs {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-arg=-Wl,-rpath,/opt/homebrew/opt/uhd/lib");
    }
    println!("cargo:rerun-if-changed=src/sdr/uhd.c");
}

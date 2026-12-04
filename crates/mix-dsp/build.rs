fn main() {
    println!("cargo:rerun-if-env-changed=DJMIX_SYSTEM_RUBBERBAND");
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    println!("cargo:rerun-if-changed=vendor/rubberband/single/RubberBandSingle.cpp");

    if std::env::var_os("DJMIX_SYSTEM_RUBBERBAND").is_some() {
        pkg_config::Config::new()
            .atleast_version("3.0.0")
            .probe("rubberband")
            .expect("librubberband (>= 3.0.0) must be installed and discoverable via pkg-config");
        return;
    }

    let mut build = cc::Build::new();
    build
        .cpp(true)
        .file("vendor/rubberband/single/RubberBandSingle.cpp")
        .include("vendor/rubberband")
        .flag_if_supported("-std=c++17")
        .flag_if_supported("/std:c++17")
        .warnings(false);

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=Accelerate");
    }

    build.compile("rubberband");
}

fn main() {
    println!("cargo:rerun-if-env-changed=PKG_CONFIG_PATH");
    pkg_config::Config::new()
        .atleast_version("3.0.0")
        .probe("rubberband")
        .expect("librubberband (>= 3.0.0) must be installed and discoverable via pkg-config");
}

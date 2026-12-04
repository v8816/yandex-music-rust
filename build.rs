fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    // Cargo stores the Windows revision as numeric SemVer build metadata.
    let version = env!("CARGO_PKG_VERSION").replace('+', ".");
    println!("cargo:rustc-env=APP_VERSION={version}");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut parts = [0u16; 4];
        for (index, part) in version.split('.').enumerate() {
            parts[index] = part.parse().expect("numeric Windows version component");
        }
        let numeric = parts
            .into_iter()
            .fold(0, |version, part| (version << 16) | u64::from(part));
        winresource::WindowsResource::new()
            .set_icon("assets/app.ico")
            .set("FileVersion", &version)
            .set("ProductVersion", &version)
            .set_version_info(winresource::VersionInfo::FILEVERSION, numeric)
            .set_version_info(winresource::VersionInfo::PRODUCTVERSION, numeric)
            .compile()
            .expect("application icon resource");
    }
}

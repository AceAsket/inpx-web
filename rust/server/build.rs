use std::fs::File;
use std::path::Path;

fn main() {
    let manifest = Path::new("../../package.json");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let version = File::open(manifest)
        .ok()
        .and_then(|file| serde_json::from_reader::<_, serde_json::Value>(file).ok())
        .and_then(|manifest| manifest.get("version")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").into());
    println!("cargo:rustc-env=INPX_RELEASE_VERSION={version}");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_version(&version);
    }
}

#[cfg(windows)]
fn windows_version(version: &str) {
    use winresource::{VersionInfo, WindowsResource};

    // Match the four numeric components used by the Inno Setup installer.
    let mut parts = version
        .split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty());
    let number = (0..4).fold(0u64, |value, _| {
        let part = parts
            .next()
            .unwrap_or("0")
            .parse::<u16>()
            .unwrap_or(u16::MAX);
        (value << 16) | u64::from(part)
    });
    let mut resource = WindowsResource::new();
    resource
        .set("ProductName", "inpx-web")
        .set("FileDescription", "inpx-web library server")
        .set("CompanyName", "AceAsket")
        .set("OriginalFilename", "inpx-web.exe")
        .set("FileVersion", version)
        .set("ProductVersion", version)
        .set_version_info(VersionInfo::FILEVERSION, number)
        .set_version_info(VersionInfo::PRODUCTVERSION, number);
    if version.contains("-rc.") {
        resource.set_version_info(VersionInfo::FILEFLAGS, VersionInfo::VS_FF_PRERELEASE);
    }
    resource
        .compile()
        .expect("compile inpx-web Windows version information");
}

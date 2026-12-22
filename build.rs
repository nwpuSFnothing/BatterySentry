use std::{env, path::PathBuf, process::Command};

fn embed_devices() {
    println!("cargo:rerun-if-changed=devices");
    let mut files = Vec::new();
    for dir in std::fs::read_dir("devices").expect("device pack directory") {
        let dir = dir.expect("vendor directory");
        if !dir.file_type().unwrap().is_dir() {
            continue;
        }
        for entry in std::fs::read_dir(dir.path()).expect("vendor files") {
            let entry = entry.expect("device pack");
            if entry.file_type().unwrap().is_file()
                && entry.path().extension().is_some_and(|ext| ext == "toml")
            {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    let mut source = String::from("&[\n");
    for path in files {
        let name = path.to_str().expect("UTF-8 pack path").replace('\\', "/");
        source.push_str(&format!(
            "({name:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/\", {name:?}))),\n"
        ));
    }
    source.push(']');
    std::fs::write(
        PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("devices.rs"),
        source,
    )
    .expect("embedded device index");
}

fn main() {
    embed_devices();
    println!("cargo:rerun-if-changed=assets/app.rc");
    println!("cargo:rerun-if-changed=assets/app.manifest");
    println!("cargo:rerun-if-changed=assets/BatterySentry.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let sdk = env::var_os("WindowsSdkDir")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(
                env::var_os("ProgramFiles(x86)").expect("Windows SDK requires ProgramFiles(x86)"),
            )
            .join("Windows Kits/10")
        });
    let mut versions: Vec<_> = std::fs::read_dir(sdk.join("bin"))
        .expect("Install Windows SDK")
        .filter_map(Result::ok)
        .map(|e| e.path().join("x64/rc.exe"))
        .filter(|p| p.is_file())
        .collect();
    versions.sort();
    let rc = versions
        .last()
        .expect("Windows SDK resource compiler rc.exe");
    let output =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR")).join("BatterySentry.res");
    let status = Command::new(rc)
        .arg("/nologo")
        .arg("/Iassets")
        .arg(format!("/fo{}", output.display()))
        .arg("assets/app.rc")
        .status()
        .expect("Run resource compiler");
    assert!(status.success(), "Resource compiler failed");
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/MANIFEST:NO");
    }
    println!("cargo:rustc-link-arg={}", output.display());
}

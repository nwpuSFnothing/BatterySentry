use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed={}", file!());
    // Both packages run this script from their own manifest directory. The
    // frontend shares the icon, but keeps its own default linker manifest.
    let frontend = env::var("CARGO_PKG_NAME").as_deref() == Ok("battery-ui");
    let (assets, script) = if frontend {
        (PathBuf::from("../../assets"), "ui.rc")
    } else {
        (PathBuf::from("assets"), "app.rc")
    };
    println!("cargo:rerun-if-changed={}", assets.join(script).display());
    println!(
        "cargo:rerun-if-changed={}",
        assets.join("BatterySentry.ico").display()
    );
    if !frontend {
        println!(
            "cargo:rerun-if-changed={}",
            assets.join("app.manifest").display()
        );
    }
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
        .current_dir(assets)
        .arg(format!("/fo{}", output.display()))
        .arg(script)
        .status()
        .expect("Run resource compiler");
    assert!(status.success(), "Resource compiler failed");
    if !frontend && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/MANIFEST:NO");
    }
    println!("cargo:rustc-link-arg={}", output.display());
}

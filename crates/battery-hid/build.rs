use std::{env, fs, io, path::PathBuf};

fn main() -> io::Result<()> {
    let root = PathBuf::from("../..");
    println!("cargo:rerun-if-changed=../../devices");
    let mut files = Vec::new();
    for dir in fs::read_dir(root.join("devices"))? {
        let dir = dir?;
        if !dir.file_type()?.is_dir() {
            continue;
        }
        for entry in fs::read_dir(dir.path())? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry.path().extension().is_some_and(|ext| ext == "toml")
            {
                files.push(entry.path());
            }
        }
    }
    files.sort();
    let mut source = String::from("&[\n");
    for path in files {
        // Keep diagnostic paths relative to the repository as in the single EXE.
        let name = path
            .strip_prefix(&root)
            .expect("device pack root")
            .to_str()
            .expect("UTF-8 pack path")
            .replace('\\', "/");
        source.push_str(&format!(
            "({name:?}, include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"), \"/../../\", {name:?}))),\n"
        ));
    }
    source.push(']');
    let output = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    fs::write(output.join("devices.rs"), source)
}

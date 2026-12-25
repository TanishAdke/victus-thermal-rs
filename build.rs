use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=vendor");

    // Embed UAC requireAdministrator manifest on Windows release builds so `cargo test`
    // and debug `--mock` runs execute without elevation prompts.
    let is_release = env::var("PROFILE").as_deref() == Ok("release");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") && is_release {
        let mut res = winresource::WindowsResource::new();
        res.set_manifest_file("app.manifest");
        res.set("ProductName", "HP Victus Thermal Controller");
        res.set("FileDescription", "HP Victus Thermal Controller (Rust)");
        if let Err(e) = res.compile() {
            println!("cargo:warning=winresource failed: {e}");
        }
    }

    // Copy runtime vendor DLLs/.sys next to the compiled executable (target/debug or target/release).
    if let Ok(out_dir) = env::var("OUT_DIR") {
        let out_path = PathBuf::from(out_dir);
        if let Some(profile_dir) = out_path.ancestors().find(|p| {
            matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("debug") | Some("release")
            )
        }) {
            let vendor_dir = Path::new("vendor");
            if vendor_dir.is_dir() {
                copy_vendor_files(vendor_dir, profile_dir);
            }
        }
    }
}

fn copy_vendor_files(src_dir: &Path, dst_dir: &Path) {
    let entries = match fs::read_dir(src_dir) {
        Ok(e) => e,
        Err(e) => {
            println!("cargo:warning=Failed to read vendor dir: {e}");
            return;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file() {
            if let Some(name) = path.file_name() {
                let dst = dst_dir.join(name);
                if let Err(e) = fs::copy(&path, &dst) {
                    println!(
                        "cargo:warning=Failed to copy {} to {}: {e}",
                        path.display(),
                        dst.display()
                    );
                }
            }
        }
    }
}

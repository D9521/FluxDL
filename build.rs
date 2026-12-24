use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = slint_build::CompilerConfiguration::new()
        .with_style("fluent".into())
        .with_bundled_translations("ui/translations")
        .with_default_translation_context(slint_build::DefaultTranslationContext::None);

    slint_build::compile_with_config("ui/app.slint", config)?;

    println!("cargo:rerun-if-changed=assets/app.ico");
    println!("cargo:rerun-if-changed=assets/fluxdl.rc");
    println!("cargo:rerun-if-env-changed=PROFILE");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_windows_resources()?;
    }

    Ok(())
}

fn embed_windows_resources() -> Result<(), Box<dyn std::error::Error>> {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let rc_file = manifest_dir.join("assets").join("fluxdl.rc");
    let res_file = out_dir.join("fluxdl.res");

    let Some(rc_exe) = find_rc_exe() else {
        if env::var("PROFILE").as_deref() == Ok("release") {
            return Err(
                "rc.exe not found; refusing to build release binary without Windows icon and version resources"
                    .into(),
            );
        }
        println!(
            "cargo:warning=rc.exe not found; skipping Windows executable icon and version info embedding"
        );
        return Ok(());
    };

    let major = env::var("CARGO_PKG_VERSION_MAJOR").unwrap_or_else(|_| "0".to_string());
    let minor = env::var("CARGO_PKG_VERSION_MINOR").unwrap_or_else(|_| "0".to_string());
    let patch = env::var("CARGO_PKG_VERSION_PATCH").unwrap_or_else(|_| "0".to_string());

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg(format!("/DFLUXDL_VER_MAJOR={major}"))
        .arg(format!("/DFLUXDL_VER_MINOR={minor}"))
        .arg(format!("/DFLUXDL_VER_PATCH={patch}"))
        .arg(format!("/fo{}", res_file.display()))
        .arg(&rc_file)
        .status()?;

    if !status.success() {
        return Err(format!("rc.exe failed with status {status}").into());
    }
    println!("cargo:rustc-link-arg-bin=fluxdl={}", res_file.display());
    Ok(())
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    let pf86 = env::var_os("ProgramFiles(x86)")
        .map_or_else(|| PathBuf::from(r"C:\Program Files (x86)"), PathBuf::from);
    let kits_bin = pf86.join(r"Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(&kits_bin)
        .ok()?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();

    for ver_dir in versions {
        let candidate = ver_dir.join("x64").join("rc.exe");
        if Path::is_file(&candidate) {
            return Some(candidate);
        }
    }

    None
}

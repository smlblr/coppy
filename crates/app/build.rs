use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    glib_build_tools::compile_resources(
        &["data"],
        "data/resources.gresource.xml",
        "linuxxy.gresource",
    );

    println!("cargo:rerun-if-changed=data/io.github.smlblr.Linuxxy.gschema.xml");
    let out_dir = PathBuf::from(env::var("OUT_DIR")?);
    let schema_dir = out_dir.join("schemas");
    fs::create_dir_all(&schema_dir)?;

    let status = Command::new("glib-compile-schemas")
        .arg("--strict")
        .arg("--targetdir")
        .arg(&schema_dir)
        .arg("data")
        .status()?;
    if !status.success() {
        return Err(format!("glib-compile-schemas failed with status {status}").into());
    }

    println!(
        "cargo:rustc-env=LINUXXY_SCHEMA_DIR={}",
        schema_dir.display()
    );
    Ok(())
}

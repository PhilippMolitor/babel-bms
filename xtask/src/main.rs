//! `cargo xtask <command>`
//!
//! - `uf2 [--copy <UF2 drive>]`: release-build `firmware/nrf52840` and write
//!   `bms-hid-nrf52840.uf2` next to the ELF. With `--copy`, also copy it onto
//!   the board's bootloader drive (double-tap reset to mount it).

mod uf2;

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

const FIRMWARE_DIR: &str = "firmware/nrf52840";
const BIN: &str = "bms-hid-nrf52840";
const TARGET: &str = "thumbv7em-none-eabihf";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.first().map(String::as_str) {
        Some("uf2") => cmd_uf2(&args[1..]),
        _ => Err("usage: cargo xtask uf2 [--copy <UF2 drive mount point>]".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

fn cmd_uf2(args: &[String]) -> Result<(), String> {
    let copy_to = match args {
        [] => None,
        [flag, dir] if flag == "--copy" => Some(PathBuf::from(dir)),
        _ => return Err("expected: uf2 [--copy <dir>]".into()),
    };

    let fw = root().join(FIRMWARE_DIR);
    let status = Command::new(env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["build", "--release"])
        .current_dir(&fw)
        // Don't leak the host workspace's target settings into the firmware build.
        .env_remove("CARGO_TARGET_DIR")
        .status()
        .map_err(|e| format!("running cargo: {e}"))?;
    if !status.success() {
        return Err("firmware build failed".into());
    }

    let elf_path = fw.join("target").join(TARGET).join("release").join(BIN);
    let elf = fs::read(&elf_path).map_err(|e| format!("{}: {e}", elf_path.display()))?;
    let segments = uf2::load_segments(&elf)?;
    let image = uf2::encode(&segments, uf2::FAMILY_NRF52840);
    let out = elf_path.with_extension("uf2");
    fs::write(&out, &image).map_err(|e| format!("{}: {e}", out.display()))?;
    println!(
        "wrote {} ({} blocks)",
        out.display(),
        image.len() / uf2::BLOCK_SIZE
    );

    if let Some(dir) = copy_to {
        let dest = dir.join(format!("{BIN}.uf2"));
        fs::copy(&out, &dest).map_err(|e| format!("{}: {e}", dest.display()))?;
        println!("copied to {}", dest.display());
    }
    Ok(())
}

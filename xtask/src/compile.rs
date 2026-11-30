use crate::{Verdict, cargo, instruction, repository, resolve};
use anyhow::{Context, Result};
use serde::Serialize;
use std::env;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub const LINUX: &str = "wiki-linux-x86_64";
pub const WINDOWS: &str = "wiki-windows-x86_64.exe";
pub const LINUX_UPDATER: &str = "wiki-update-linux-x86_64";
pub const WINDOWS_UPDATER: &str = "wiki-update-windows-x86_64.exe";
pub const ASSETS: [&str; 4] = [LINUX, WINDOWS, LINUX_UPDATER, WINDOWS_UPDATER];
const GUI: u16 = 2;
const CONSOLE: u16 = 3;

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Platform {
    Linux,
    Windows,
}

struct Target {
    triple: &'static str,
    compiler: &'static str,
    binaries: [(&'static str, &'static str); 2],
}

impl Platform {
    fn target(self) -> Target {
        match self {
            Platform::Linux => Target {
                triple: "x86_64-unknown-linux-musl",
                compiler: "musl-gcc",
                binaries: [("wiki", LINUX), ("wiki-update", LINUX_UPDATER)],
            },
            Platform::Windows => Target {
                triple: "x86_64-pc-windows-gnu",
                compiler: "x86_64-w64-mingw32-gcc",
                binaries: [("wiki.exe", WINDOWS), ("wiki-update.exe", WINDOWS_UPDATER)],
            },
        }
    }
}

#[derive(Serialize)]
pub struct Built {
    target: &'static str,
    assets: Vec<String>,
}

impl Verdict for Built {}

#[cfg(unix)]
fn is_program(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_program(path: &Path) -> bool {
    path.is_file() || path.with_extension("exe").is_file()
}

fn on_path(program: &str) -> bool {
    env::var_os("PATH")
        .is_some_and(|path| env::split_paths(&path).any(|dir| is_program(&dir.join(program))))
}

fn pe_subsystem(path: &Path) -> Result<u16> {
    let mut header = Vec::with_capacity(4096);
    File::open(path)?.take(4096).read_to_end(&mut header)?;
    let field = |start: usize, length: usize| {
        header
            .get(start..)
            .map(|rest| &rest[..rest.len().min(length)])
            .unwrap_or_default()
    };
    let little = |bytes: &[u8]| {
        bytes
            .iter()
            .rev()
            .fold(0usize, |value, byte| value << 8 | usize::from(*byte))
    };
    let offset = little(field(0x3C, 4));
    if field(offset, 4) != b"PE\0\0" {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        return Err(instruction(format!(
            "{name}가 PE 실행 파일이 아닙니다. 윈도우 대상 빌드 결과를 확인하십시오."
        )));
    }
    Ok(little(field(offset + 92, 2)) as u16)
}

fn check_static(asset: &str, source: &Path) -> Result<()> {
    let elf = Command::new("readelf")
        .args(["-lW".as_ref(), "-dW".as_ref(), source.as_os_str()])
        .env("LC_ALL", "C")
        .output()?;
    anyhow::ensure!(elf.status.success(), "readelf 실패: {}", elf.status);
    let elf = String::from_utf8(elf.stdout)?;
    if elf.contains("INTERP") || elf.contains("(NEEDED)") {
        return Err(instruction(format!(
            "{asset}에 동적 의존성이 있습니다. musl 대상과 링커를 확인하십시오."
        )));
    }
    let help = Command::new(source)
        .arg("--help")
        .stdout(Stdio::null())
        .status()?;
    anyhow::ensure!(help.success(), "{asset} --help 실패: {help}");
    Ok(())
}

pub fn build(platform: Platform, output: &Path) -> Result<Built> {
    let target = platform.target();
    if !on_path(target.compiler) {
        return Err(instruction(format!(
            "{}가 없습니다. 해당 대상의 C 컴파일러를 설치하십시오.",
            target.compiler
        )));
    }
    let target_dir = match env::var_os("CARGO_TARGET_DIR") {
        Some(dir) => resolve(Path::new(&dir))?,
        None => resolve(&output.parent().unwrap_or(output).join("target"))?,
    };
    let name = target.triple.replace('-', "_");
    let status = Command::new(cargo())
        .args(["build", "--locked", "--release", "--target", target.triple])
        .current_dir(repository())
        .env("CARGO_TARGET_DIR", &target_dir)
        .env(format!("CC_{name}"), target.compiler)
        .env(
            format!("CARGO_TARGET_{}_LINKER", name.to_uppercase()),
            target.compiler,
        )
        .stdout(std::io::stderr())
        .status()?;
    anyhow::ensure!(status.success(), "cargo build 실패: {status}");
    let sources: Vec<(&str, PathBuf)> = target
        .binaries
        .iter()
        .map(|(binary, asset)| {
            (
                *asset,
                target_dir.join(target.triple).join("release").join(binary),
            )
        })
        .collect();
    for (asset, source) in &sources {
        match platform {
            Platform::Linux => check_static(asset, source)?,
            Platform::Windows => {
                let expected = if *asset == WINDOWS_UPDATER {
                    GUI
                } else {
                    CONSOLE
                };
                if pe_subsystem(source)? != expected {
                    return Err(instruction(format!(
                        "{asset}의 PE 서브시스템이 {expected}가 아닙니다. windows_subsystem 속성을 확인하십시오."
                    )));
                }
            }
        }
    }
    fs::create_dir_all(output)?;
    let mut assets = Vec::new();
    for (asset, source) in &sources {
        let destination = output.join(asset);
        fs::copy(source, &destination)
            .with_context(|| format!("{} 복사 실패", source.display()))?;
        assets.push(destination.display().to_string());
    }
    Ok(Built {
        target: target.triple,
        assets,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(offset: usize, subsystem: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; offset + 96];
        bytes[0x3C..0x40].copy_from_slice(&(offset as u32).to_le_bytes());
        bytes[offset..offset + 4].copy_from_slice(b"PE\0\0");
        bytes[offset + 92..offset + 94].copy_from_slice(&subsystem.to_le_bytes());
        bytes
    }

    #[test]
    fn pe_subsystem_reads_the_optional_header_field() {
        let dir = crate::TempDir::create("xtask-pe-").unwrap();
        let gui = dir.0.join("gui.exe");
        fs::write(&gui, image(0x80, GUI)).unwrap();
        assert_eq!(pe_subsystem(&gui).unwrap(), GUI);
        let elf = dir.0.join("wiki.exe");
        fs::write(&elf, b"\x7fELF").unwrap();
        assert_eq!(
            pe_subsystem(&elf).unwrap_err().to_string(),
            "wiki.exe가 PE 실행 파일이 아닙니다. 윈도우 대상 빌드 결과를 확인하십시오."
        );
    }
}

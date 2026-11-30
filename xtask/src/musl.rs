use crate::{TempDir, cargo, repository};
use anyhow::{Context, Result, ensure};
use std::fs;
use std::path::Path;
use std::process::Command;

const TARGET: &str = "x86_64-unknown-linux-musl";
const PACKAGES: [&str; 3] = ["musl", "musl-dev", "musl-tools"];

fn run_checked(command: &mut Command) -> Result<()> {
    let status = command
        .status()
        .with_context(|| format!("{command:?} 실행 실패"))?;
    ensure!(status.success(), "{command:?} 실패: {status}");
    Ok(())
}

#[cfg(unix)]
fn make_private_program(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    Ok(fs::set_permissions(
        path,
        fs::Permissions::from_mode(0o700),
    )?)
}

#[cfg(not(unix))]
fn make_private_program(_: &Path) -> Result<()> {
    anyhow::bail!("build-linux는 WSL이나 리눅스에서 실행하십시오.")
}

pub fn run() -> Result<u8> {
    let root = repository();
    let temporary = TempDir::create_in(Path::new("/tmp"), "wiki-musl-")?;
    let work = &temporary.0;
    run_checked(
        Command::new("apt-get")
            .arg("download")
            .args(PACKAGES)
            .current_dir(work),
    )?;
    for entry in fs::read_dir(work)? {
        let package = entry?.path();
        if package
            .extension()
            .is_some_and(|extension| extension == "deb")
        {
            run_checked(
                Command::new("dpkg-deb")
                    .arg("--extract")
                    .arg(&package)
                    .arg(work),
            )?;
        }
    }
    let specs = work.join("usr/lib/x86_64-linux-musl/musl-gcc.specs");
    let rewritten =
        fs::read_to_string(&specs)?.replace("/usr/", &format!("{}/usr/", work.display()));
    fs::write(&specs, rewritten)?;
    let compiler = work.join("musl-gcc");
    fs::write(
        &compiler,
        format!(
            "#!/bin/sh\nexec gcc \"$@\" -specs \"{}\"\n",
            specs.display()
        ),
    )?;
    make_private_program(&compiler)?;
    let build = work.join("target");
    run_checked(
        Command::new(cargo())
            .args(["build", "--release", "--locked", "--target", TARGET])
            .current_dir(root)
            .env("CC_x86_64_unknown_linux_musl", &compiler)
            .env("CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER", &compiler)
            .env("CARGO_TARGET_DIR", &build),
    )?;
    for name in ["wiki", "wiki-update"] {
        let binary = Path::new(TARGET).join("release").join(name);
        let destination = root.join("target").join(&binary);
        fs::create_dir_all(destination.parent().context("복사 대상 폴더가 없습니다")?)?;
        fs::copy(build.join(&binary), &destination)?;
        println!("{}", destination.display());
    }
    Ok(0)
}

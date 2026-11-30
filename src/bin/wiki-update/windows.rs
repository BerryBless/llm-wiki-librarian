use crate::child::Output;
use crate::fsx::Scratch;
use crate::platform::{BackupOutcome, Platform, ServiceState};
use crate::state::Event;
use anyhow::{Context, Result, bail};
use std::env;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;

pub struct Host;

fn variable(name: &str) -> Result<PathBuf> {
    env::var_os(name).map(PathBuf::from).with_context(|| {
        format!("환경 변수 {name}가 없습니다. 이 사용자로 로그온한 세션에서 실행하십시오")
    })
}

impl Platform for Host {
    const ASSET: &str = "wiki-windows-x86_64.exe";
    const NAME: &str = "wiki.exe";
    const OLD: &str = "wiki.exe.old";
    const LINE_END: &str = "\r\n";

    fn config_base() -> Result<PathBuf> {
        variable("APPDATA")
    }

    fn state_dir() -> Result<PathBuf> {
        Ok(variable("LOCALAPPDATA")?.join("wiki-update"))
    }

    fn create_state_dir(dir: &Path) -> Result<()> {
        fs::create_dir_all(dir)
            .with_context(|| format!("상태 폴더 {}를 만들지 못했습니다", dir.display()))
    }

    fn prepare_process() {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        use windows_sys::Win32::System::Diagnostics::Debug::{
            SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        };
        unsafe {
            SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        }
        if io::stdout().as_raw_handle().is_null() {
            unsafe {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    fn free_backup(backup: &Path) -> Result<BackupOutcome> {
        match fs::remove_file(backup) {
            Ok(()) => Ok(BackupOutcome::Ready),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(BackupOutcome::Ready),
            Err(e) if e.kind() == ErrorKind::PermissionDenied => Ok(BackupOutcome::Busy),
            Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => {
                Ok(BackupOutcome::Busy)
            }
            Err(e) => Err(e).with_context(|| format!("{}을 지우지 못했습니다", backup.display())),
        }
    }

    fn keep_backup(_wiki: &Path, _backup: &Path, _scratch: &Scratch) -> Result<()> {
        Ok(())
    }

    fn install(staged: &Path, wiki: &Path, backup: &Path) -> Result<()> {
        if wiki.exists() {
            fs::rename(wiki, backup)
                .with_context(|| format!("{}을 이전 판으로 옮기지 못했습니다", wiki.display()))?;
        }
        fs::rename(staged, wiki)
            .with_context(|| format!("새 판을 {}로 옮기지 못했습니다", wiki.display()))
    }

    fn restore(backup: &Path, wiki: &Path) -> Result<()> {
        if backup.exists() {
            fs::rename(backup, wiki)
                .with_context(|| format!("{}을 되돌리지 못했습니다", wiki.display()))?;
        }
        Ok(())
    }

    fn service_state(_unit: &str) -> Result<ServiceState> {
        Ok(ServiceState::Missing)
    }

    fn manager(_args: &[&str], _output: Output) -> Result<String> {
        bail!(
            "윈도우에는 사서 서비스가 없습니다. state.json의 pending.service를 null로 고치십시오."
        )
    }

    fn probe(_checks: &mut Event, _service: ServiceState, wiki_dir: Option<&Path>) -> Result<()> {
        if !wiki_dir.is_some_and(Path::is_dir) {
            bail!("데스크톱 설정의 wiki_dir 폴더를 확인하십시오.");
        }
        Ok(())
    }

    fn syncthing_config() -> Result<PathBuf> {
        Ok(variable("LOCALAPPDATA")?
            .join("Syncthing")
            .join("config.xml"))
    }

    fn host_name() -> Result<String> {
        env::var("COMPUTERNAME").context(
            "환경 변수 COMPUTERNAME이 없습니다. 이 사용자로 로그온한 세션에서 실행하십시오",
        )
    }
}

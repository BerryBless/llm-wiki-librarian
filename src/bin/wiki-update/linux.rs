use crate::child::{self, Output};
use crate::fsx::Scratch;
use crate::platform::{BackupOutcome, Platform, ServiceState, UNIT};
use crate::state::Event;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
use std::env;
use std::fs;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

pub struct Host;

const STATE_TIMEOUT: Duration = Duration::from_secs(30);
const ALIVE: Duration = Duration::from_secs(60);
const UNSUPPORTED: &str =
    "이 기기에서는 로컬 변경 처리를 지원하지 않습니다. 설정의 update.syncthing_folder를 지우십시오";

fn home() -> Result<PathBuf> {
    env::home_dir().context("사용자 홈 폴더를 찾지 못했습니다. HOME을 확인하십시오")
}

fn xdg(name: &str, fallback: &[&str]) -> Result<PathBuf> {
    match env::var_os(name) {
        Some(dir) => Ok(PathBuf::from(dir)),
        None => Ok(fallback.iter().fold(home()?, |p, part| p.join(part))),
    }
}

fn fields(text: &str) -> HashMap<&str, &str> {
    text.lines().filter_map(|l| l.split_once('=')).collect()
}

fn link_into(source: &Path, destination: &Path, scratch: &Scratch, name: &str) -> Result<()> {
    let staged = scratch.path().join(name);
    fs::hard_link(source, &staged)
        .with_context(|| format!("{}의 보관 링크를 만들지 못했습니다", source.display()))?;
    fs::rename(&staged, destination)
        .with_context(|| format!("{}로 옮기지 못했습니다", destination.display()))
}

impl Platform for Host {
    const ASSET: &str = "wiki-linux-x86_64";
    const NAME: &str = "wiki";
    const OLD: &str = "wiki.previous";
    const LINE_END: &str = "\n";

    fn config_base() -> Result<PathBuf> {
        xdg("XDG_CONFIG_HOME", &[".config"])
    }

    fn state_dir() -> Result<PathBuf> {
        Ok(xdg("XDG_STATE_HOME", &[".local", "state"])?.join("wiki-updater"))
    }

    fn create_state_dir(dir: &Path) -> Result<()> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .with_context(|| format!("상태 폴더 {}를 만들지 못했습니다", dir.display()))
    }

    fn prepare_process() {}

    fn free_backup(_backup: &Path) -> Result<BackupOutcome> {
        Ok(BackupOutcome::Ready)
    }

    fn keep_backup(wiki: &Path, backup: &Path, scratch: &Scratch) -> Result<()> {
        link_into(wiki, backup, scratch, "previous")
    }

    fn install(staged: &Path, wiki: &Path, _backup: &Path) -> Result<()> {
        fs::set_permissions(staged, fs::Permissions::from_mode(0o755))
            .context("새 판에 실행 권한을 주지 못했습니다")?;
        fs::rename(staged, wiki)
            .with_context(|| format!("새 판을 {}로 옮기지 못했습니다", wiki.display()))
    }

    fn restore(backup: &Path, wiki: &Path) -> Result<()> {
        let parent = wiki.parent().context("설치 폴더를 찾지 못했습니다")?;
        let scratch = Scratch::new(parent)?;
        link_into(backup, wiki, &scratch, "restore")
    }

    fn service_state(unit: &str) -> Result<ServiceState> {
        let text = child::run(
            "systemctl",
            &[
                "--user",
                "show",
                unit,
                "-p",
                "LoadState",
                "-p",
                "ActiveState",
            ],
            STATE_TIMEOUT,
            Output::Capture,
            "서비스 상태를 읽지 못했습니다. 사용자 관리자 연결과 unit 설정을 확인하십시오.",
        )?;
        let fields = fields(&text);
        match fields.get("LoadState").copied() {
            Some("not-found") => Ok(ServiceState::Missing),
            Some("loaded") if fields.get("ActiveState") == Some(&"inactive") => {
                Ok(ServiceState::Stopped)
            }
            Some("loaded") => Ok(ServiceState::Started),
            _ => bail!(
                "서비스 상태를 읽지 못했습니다. 사용자 관리자 연결과 unit 설정을 확인하십시오."
            ),
        }
    }

    fn manager(args: &[&str], output: Output) -> Result<String> {
        let mut all = vec!["--user"];
        all.extend_from_slice(args);
        child::run(
            "systemctl",
            &all,
            child::TIMEOUT,
            output,
            "사용자 서비스 명령에 실패했습니다. systemctl --user status와 사용자 관리자 연결을 확인하십시오.",
        )
    }

    fn probe(checks: &mut Event, service: ServiceState, wiki_dir: Option<&Path>) -> Result<()> {
        match wiki_dir {
            None => {
                checks.set("config", "skipped_missing_config");
                checks.set("ask", "skipped_missing_config");
            }
            Some(dir) if !dir.is_dir() => checks.set("ask", "skipped_missing_wiki"),
            Some(_) => {}
        }
        if service != ServiceState::Started {
            checks.set("service", format!("skipped_{service}_unit"));
            return Ok(());
        }
        Self::manager(&["restart", UNIT], Output::Discard)?;
        let mut invocation: Option<String> = None;
        let deadline = Instant::now() + ALIVE;
        loop {
            let text = Self::manager(
                &[
                    "show",
                    UNIT,
                    "-p",
                    "InvocationID",
                    "-p",
                    "ActiveState",
                    "-p",
                    "SubState",
                ],
                Output::Capture,
            )?;
            let fields = fields(&text);
            let current = fields
                .get("InvocationID")
                .copied()
                .filter(|c| !c.is_empty());
            let running = fields.get("ActiveState") == Some(&"active")
                && fields.get("SubState") == Some(&"running");
            let same = match (&invocation, current) {
                (Some(before), Some(now)) => before == now,
                _ => true,
            };
            let Some(current) = current.filter(|_| running && same) else {
                bail!(
                    "서비스가 60초 동안 같은 실행을 유지하지 못했습니다. 사용자 서비스 로그를 확인하십시오."
                );
            };
            invocation = Some(current.to_owned());
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            thread::sleep(remaining.min(Duration::from_secs(1)));
        }
        checks.set("service", "alive_60s");
        Ok(())
    }

    fn syncthing_config() -> Result<PathBuf> {
        bail!(UNSUPPORTED)
    }

    fn host_name() -> Result<String> {
        bail!(UNSUPPORTED)
    }
}

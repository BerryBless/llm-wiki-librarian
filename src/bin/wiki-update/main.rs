#![windows_subsystem = "windows"]

#[cfg(not(target_arch = "x86_64"))]
compile_error!("wiki-update는 x86-64 기기용 배포 실행 파일만 다룹니다.");

mod child;
mod fsx;
mod guard;
#[cfg(unix)]
mod linux;
mod platform;
mod release;
mod settings;
mod state;
mod swap;
mod syncthing;
#[cfg(windows)]
mod windows;

use anyhow::{Result, bail};
use chrono::Utc;
use clap::{Parser, Subcommand};
use platform::{Host, Platform};
use settings::Settings;
use state::{Event, State};
use std::fs;
use std::io::{self, Write};
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::process::ExitCode;

#[derive(Parser)]
#[command(
    name = "wiki-update",
    about = "사서 배포 실행 파일을 확인하고 안전하게 교체합니다."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(about = "최신 배포와 설치 상태 비교")]
    Check,
    #[command(about = "로컬 설치와 실패 기록 보기")]
    Status,
    #[command(about = "배포 설치 또는 중단된 교체 복구")]
    Update {
        #[arg(long, help = "파일과 서비스를 변경하지 않고 결과 표시")]
        dry_run: bool,
    },
    #[command(about = "특정 배포로 고정")]
    Pin {
        #[arg(help = "main-YYYYMMDD-HHMM-커밋앞7자")]
        tag: String,
        #[arg(long, help = "파일과 서비스를 변경하지 않고 결과 표시")]
        dry_run: bool,
    },
    #[command(about = "최신 판 추적 재개")]
    Unpin {
        #[arg(long, help = "파일과 서비스를 변경하지 않고 결과 표시")]
        dry_run: bool,
    },
    #[command(about = "한 배포의 실패 차단 해제")]
    Retry {
        #[arg(help = "main-YYYYMMDD-HHMM-커밋앞7자")]
        tag: String,
        #[arg(long, help = "파일과 서비스를 변경하지 않고 결과 표시")]
        dry_run: bool,
    },
    #[command(about = "받기만 공유의 로컬 변경을 보류하고 되돌리기")]
    LocalChanges {
        #[arg(long, help = "파일과 서비스를 변경하지 않고 결과 표시")]
        dry_run: bool,
    },
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Status => "status",
            Self::Update { .. } => "update",
            Self::Pin { .. } => "pin",
            Self::Unpin { .. } => "unpin",
            Self::Retry { .. } => "retry",
            Self::LocalChanges { .. } => "local-changes",
        }
    }

    fn dry_run(&self) -> bool {
        match self {
            Self::Check | Self::Status => false,
            Self::Update { dry_run }
            | Self::Pin { dry_run, .. }
            | Self::Unpin { dry_run }
            | Self::Retry { dry_run, .. }
            | Self::LocalChanges { dry_run } => *dry_run,
        }
    }

    fn writes(&self) -> bool {
        !matches!(self, Self::Check | Self::Status) && !self.dry_run()
    }
}

fn run(command: &Command, settings: &Settings, event: &mut Event) -> Result<()> {
    let dry = command.dry_run();
    if let Command::Update { .. } | Command::LocalChanges { .. } = command {
        match guard::local_changes(settings, event, dry) {
            Ok(outcome) => event.set("guard", outcome),
            Err(e) => {
                event.set("guard", "error");
                event.set("guard_error", format!("{e:#}"));
            }
        }
        if let Command::LocalChanges { .. } = command {
            return Ok(());
        }
    }
    let mut state = State::load(&settings.state_dir)?;
    match command {
        Command::Status => {
            state.fill(event);
            event.set("binary_exists", settings.wiki.is_file());
            event.set("backup_exists", settings.backup.is_file());
        }
        Command::Check | Command::Update { dry_run: true } => {
            release::decide(settings, &state)?.fill(event)
        }
        Command::Update { dry_run: false } => swap::update(settings, &mut state, event)?,
        Command::Pin { tag, .. } | Command::Retry { tag, .. } if !release::TAG.is_match(tag) => {
            bail!("main-YYYYMMDD-HHMM-커밋앞7자 형식의 배포 이름을 지정하십시오.")
        }
        Command::Pin { tag, .. } => state.pin = Some(tag.clone()),
        Command::Retry { tag, .. } => state.failed.retain(|t| t != tag),
        Command::Unpin { .. } => state.pin = None,
        Command::LocalChanges { .. } => {}
    }
    if let Command::Pin { .. } | Command::Unpin { .. } | Command::Retry { .. } = command {
        if !dry {
            state.save(&settings.state_dir)?;
        }
        event.set("pin", state.pin.clone());
        event.set("failed", state.failed.clone());
    }
    Ok(())
}

fn execute(command: &Command, event: &mut Event, lock: &mut Option<fs::File>) -> Result<()> {
    let settings = Settings::load()?;
    if command.writes() {
        Host::create_state_dir(&settings.state_dir)?;
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .read(true)
            .open(settings.state_dir.join("lock"))?;
        match file.try_lock() {
            Ok(()) => *lock = Some(file),
            Err(fs::TryLockError::WouldBlock) => {
                event.set("result", "busy");
                return Ok(());
            }
            Err(fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    run(command, &settings, event)
}

fn panic_text(payload: &(dyn std::any::Any + Send)) -> &str {
    payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("알 수 없는 내부 오류")
}

fn record(state_dir: Option<&Path>, line: &str) -> bool {
    let Some(dir) = state_dir.filter(|d| d.is_dir()) else {
        return true;
    };
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("events.jsonl"))
        .and_then(|mut f| f.write_all(format!("{line}{}", Host::LINE_END).as_bytes()))
        .is_ok()
}

fn main() -> ExitCode {
    Host::prepare_process();
    panic::set_hook(Box::new(|_| {}));
    let cli = Cli::parse();
    let command = cli.command;
    let write = command.writes();
    let mut event = Event::default();
    let now = Utc::now().with_timezone(&guard::kst());
    event.set("time", now.format("%Y-%m-%dT%H:%M:%S%:z").to_string());
    event.set("command", command.name());
    event.set("dry_run", command.dry_run());
    let mut lock = None;
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| {
        execute(&command, &mut event, &mut lock)
    }));
    let failure = match outcome {
        Ok(Ok(())) => None,
        Ok(Err(e)) => Some(format!("{e:#}")),
        Err(payload) => Some(format!(
            "갱신기 내부 오류입니다({}). 이 줄을 저장소 이슈로 남기고 이전 상태 파일을 확인하십시오.",
            panic_text(payload.as_ref())
        )),
    };
    if let Some(message) = failure {
        event.set("result", "error");
        event.set("error", message);
    }
    if write {
        let state_dir = Host::state_dir().ok();
        if !record(state_dir.as_deref(), &event.line()) {
            event.set("log_error", "기록 권한과 여유 공간을 확인하십시오.");
        }
    }
    drop(lock);
    let _ = write!(io::stdout(), "{}{}", event.line(), Host::LINE_END);
    let _ = io::stdout().flush();
    let failed =
        event.is("result", "error") || event.is("guard", "error") || event.contains("log_error");
    if failed {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

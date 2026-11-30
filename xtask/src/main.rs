mod compile;
mod musl;
mod notify;
mod publish;
mod replay;
mod trial;

use anyhow::{Context, Result};
use clap::error::ErrorKind;
use clap::{CommandFactory, Parser, Subcommand};
use serde::Serialize;
use serde_json::json;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Parser)]
#[command(name = "xtask", about = "사서 저장소의 개발·빌드 도구입니다.")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(
        about = "합성 위키에서 기록된 Messages 응답을 재생하거나 변형 응답으로 wiki trial을 실행합니다."
    )]
    ReplayTrial {
        #[arg(help = "검증할 wiki 실행 파일")]
        exe: PathBuf,
        #[arg(
            long,
            help = "합성 견본의 request·response·status 배열. 로그에 없는 견본에는 합성 답을 사용합니다."
        )]
        log: Option<PathBuf>,
        #[arg(long, help = "wiki trial의 실패 답 원문을 표시합니다.")]
        show_responses: bool,
    },
    #[command(
        about = "WSL·리눅스에서 musl 꾸러미를 임시로 받아 정적 wiki와 wiki-update를 target/x86_64-unknown-linux-musl/release/에 빌드합니다."
    )]
    BuildLinux,
    #[command(about = "실행 파일을 빌드합니다.")]
    Build {
        #[arg(value_enum)]
        platform: compile::Platform,
        #[arg(help = "배포 파일을 모을 폴더")]
        directory: PathBuf,
    },
    #[command(about = "가짜 모델 또는 실제 Sonnet 자격 시험을 실행합니다.")]
    Trial {
        #[arg(value_enum)]
        mode: trial::Mode,
        #[arg(help = "시험할 실행 파일")]
        exe: PathBuf,
    },
    #[command(about = "저장된 실제 모델 trial JSON을 배포 기준으로 판정합니다.")]
    Grade {
        #[arg(help = "wiki trial JSON 파일")]
        report: PathBuf,
    },
    #[command(about = "사서·갱신기 실행 파일 네 개와 SHA256SUMS를 GitHub에 배포합니다.")]
    Publish {
        #[arg(help = "빌드 결과 폴더")]
        directory: PathBuf,
        #[arg(long, help = "파일 생성과 업로드 없이 해시와 명령을 표시합니다.")]
        dry_run: bool,
    },
    #[command(about = "브랜치별 첫 실패와 복구를 같은 수신함 노트에 기록합니다.")]
    Notify {
        #[arg(value_enum, help = "빌드 결과")]
        result: notify::Outcome,
        #[arg(help = "Jenkins 브랜치 이름")]
        branch: String,
        #[arg(long, default_value = "/notify", help = "수신함 경로")]
        directory: PathBuf,
    },
    #[command(about = "이 실행 파일을 $JENKINS_HOME/librarian-ci/xtask 알림 도구로 설치합니다.")]
    InstallNotifier,
}

#[derive(Debug)]
struct Instruction(String);

impl fmt::Display for Instruction {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Instruction {}

fn instruction(message: impl Into<String>) -> anyhow::Error {
    Instruction(message.into()).into()
}

#[derive(Clone, Copy)]
enum Stage {
    Build,
    Trial,
    Grade,
    Publish,
}

impl Stage {
    fn failure(self) -> &'static str {
        match self {
            Stage::Build => {
                "빌드에 실패했습니다. 대상 Rust 표준 라이브러리·C 도구와 Cargo 출력을 확인하십시오."
            }
            Stage::Trial => "시험 실행에 실패했습니다. 실행 파일과 모델 설정을 확인하십시오.",
            Stage::Grade => "결과를 읽을 수 없습니다. 전체 trial JSON 파일을 지정하십시오.",
            Stage::Publish => {
                "배포 준비 또는 업로드 실패입니다. 빌드 파일·릴리스 이름·저장소 권한을 확인하십시오."
            }
        }
    }
}

#[derive(Serialize)]
struct StageFailure {
    passed: bool,
    error: String,
}

trait Verdict: Serialize {
    fn passed(&self) -> bool {
        true
    }
}

fn report<T: Verdict>(stage: Stage, outcome: Result<T>) -> Result<u8> {
    let (line, passed) = match outcome {
        Ok(result) => (python_json(&result)?, result.passed()),
        Err(error) => {
            let message = match error.downcast_ref::<Instruction>() {
                Some(Instruction(message)) => message.clone(),
                None => {
                    eprintln!("{error:#}");
                    stage.failure().to_owned()
                }
            };
            let failure = StageFailure {
                passed: false,
                error: message,
            };
            (python_json(&failure)?, false)
        }
    };
    println!("{line}");
    Ok(if passed { 0 } else { 1 })
}

struct PythonSeparators;

impl serde_json::ser::Formatter for PythonSeparators {
    fn begin_array_value<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_key<W: ?Sized + Write>(
        &mut self,
        writer: &mut W,
        first: bool,
    ) -> io::Result<()> {
        if first {
            Ok(())
        } else {
            writer.write_all(b", ")
        }
    }

    fn begin_object_value<W: ?Sized + Write>(&mut self, writer: &mut W) -> io::Result<()> {
        writer.write_all(b": ")
    }
}

fn python_json(value: &impl Serialize) -> Result<String> {
    let mut bytes = Vec::new();
    value.serialize(&mut serde_json::Serializer::with_formatter(
        &mut bytes,
        PythonSeparators,
    ))?;
    Ok(String::from_utf8(bytes)?)
}

struct TempDir(PathBuf);

impl TempDir {
    fn create_in(parent: &Path, prefix: &str) -> Result<Self> {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
        let path = parent.join(format!("{prefix}{}-{nanos}", std::process::id()));
        fs::create_dir(&path).with_context(|| format!("임시 폴더 {} 생성 실패", path.display()))?;
        Ok(Self(path))
    }

    fn create(prefix: &str) -> Result<Self> {
        Self::create_in(&std::env::temp_dir(), prefix)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("xtask는 저장소 루트 아래에 있습니다")
}

fn cargo() -> OsString {
    std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    let mut existing = absolute.as_path();
    let mut missing = Vec::new();
    while !existing.exists() {
        let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else {
            return Ok(absolute);
        };
        missing.push(name);
        existing = parent;
    }
    let mut resolved = fs::canonicalize(existing)?;
    resolved.extend(missing.iter().rev());
    Ok(resolved)
}

fn program() -> String {
    let named = std::env::args().nth(1).filter(|argument| {
        Cli::command()
            .get_subcommands()
            .any(|command| command.get_name() == argument)
    });
    match named {
        Some(command) => format!("xtask {command}"),
        None => "xtask".to_string(),
    }
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error)
            if matches!(
                error.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            error.exit()
        }
        Err(_) => {
            let detail = format!(
                "명령 인자가 잘못됐습니다. {} --help에서 사용법을 확인하십시오.",
                program()
            );
            eprintln!("{}", json!({ "error": detail }));
            return ExitCode::from(2);
        }
    };
    let outcome = match cli.command {
        Command::ReplayTrial {
            exe,
            log,
            show_responses,
        } => replay::run(&exe, log.as_deref(), show_responses),
        Command::BuildLinux => musl::run(),
        Command::Build {
            platform,
            directory,
        } => report(
            Stage::Build,
            resolve(&directory).and_then(|directory| compile::build(platform, &directory)),
        ),
        Command::Trial { mode, exe } => report(
            Stage::Trial,
            resolve(&exe).and_then(|exe| trial::run(mode, &exe)),
        ),
        Command::Grade { report: file } => report(Stage::Grade, trial::grade_file(&file)),
        Command::Publish { directory, dry_run } => report(
            Stage::Publish,
            resolve(&directory).and_then(|directory| publish::run(&directory, dry_run)),
        ),
        Command::Notify {
            result,
            branch,
            directory,
        } => Ok(notify::run(&directory, &branch, result)),
        Command::InstallNotifier => notify::install(),
    };
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}

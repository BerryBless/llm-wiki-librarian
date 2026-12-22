use anyhow::{Context, Result, bail, ensure};
use chrono::{FixedOffset, Utc};
use clap::{Parser, Subcommand};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::LazyLock,
};
mod attachments;
mod catalog;
mod editor;
#[cfg(unix)]
mod editor_guard;
#[cfg(unix)]
mod editor_run;
mod held_archive;
mod http;
mod metrics;
mod migration;
mod model;
mod paragraph;
mod remedy;
mod report;
mod report_board;
mod report_notes;
use remedy::{Fix, problem};
mod librarian;
mod lint;
mod live;
mod protect;
mod references;
mod rocky;
mod search;
mod service;
mod settings;
mod setup;
mod storage;
mod store;
mod trial;
use toml_edit::DocumentMut;

#[derive(Parser)]
#[command(about = "출처가 있는 위키 메모를 등록하고 조회합니다")]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    #[command(about = "보류된 공개 메모 목록이나 한 건을 조회합니다")]
    Held {
        #[arg(value_parser = held_arg)]
        name: Option<String>,
    },
    #[command(about = "held-delete가 상태 폴더로 옮긴 보류를 되돌립니다")]
    HeldArchive {
        #[arg(long)]
        restore: String,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(
        about = "반영 원자료가 있거나 버림 판정된 공개 보류를 위키에서 지우고 상태 폴더에 되돌리기용 사본을 남깁니다"
    )]
    HeldDelete {
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "담당 기기의 위키 보호 기준을 관리합니다")]
    Protect {
        #[command(subcommand)]
        action: protect::Action,
        #[arg(long, global = true)]
        dry_run: bool,
    },
    #[command(about = "공개 보류 메모를 다시 대기함에 등록합니다")]
    Requeue { name: String },
    #[command(about = "프로젝트별 위키 보고판을 갱신합니다")]
    EditorReport {
        #[arg(long, conflicts_with = "status_file")]
        status_json: Option<String>,
        #[arg(long)]
        status_file: Option<PathBuf>,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "메모 없이 마친 편집자 판정을 기록합니다")]
    EditorRecord {
        #[arg(long)]
        rule: String,
        #[arg(long, conflicts_with = "held")]
        paragraph: Option<String>,
        #[arg(long, value_parser = held_arg)]
        held: Option<String>,
        #[arg(long)]
        result: String,
        #[arg(long)]
        note: String,
    },
    #[command(about = "오늘의 요약을 저장하고 요청하면 알림 노트를 만듭니다")]
    EditorNotice {
        #[arg(long, required_unless_present = "body", conflicts_with = "body")]
        file: Option<PathBuf>,
        #[arg(long)]
        body: Option<String>,
        #[arg(long)]
        notify: bool,
    },
    #[command(about = "편집자 한 회차를 실행하고 요약을 저장합니다")]
    EditorRun {
        #[arg(last = true)]
        claude_args: Vec<String>,
    },
    #[command(about = "편집자의 도구 호출을 허용 규칙으로 판정합니다")]
    EditorGuard,
    #[command(about = "위키에서 점검 항목을 찾습니다")]
    Lint {
        #[arg(long, conflicts_with_all = ["rule", "limit"], help = "규칙별 건수만 냅니다")]
        summary: bool,
        #[arg(long, help = "이 규칙의 결과만 냅니다")]
        rule: Option<String>,
        #[arg(long, help = "결과를 앞에서부터 이 개수까지만 냅니다")]
        limit: Option<usize>,
    },
    #[command(about = "현재 사용자의 사서 갱신기와 자동 실행 등록을 설치하거나 제거합니다")]
    Setup {
        #[command(subcommand)]
        action: setup::Action,
    },
    #[command(about = "위키와 기기별 설정을 준비합니다")]
    Init {
        #[arg(long)]
        wiki_dir: PathBuf,
        #[arg(long)]
        state_dir: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "사본과 실행 이력을 이사용 파일에 보관합니다")]
    Export {
        #[arg(long)]
        out: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "이사용 파일을 빈 상태 폴더에 풉니다")]
    Import {
        #[arg(long)]
        from: PathBuf,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "근거를 확인하고 메모를 대기함에 등록합니다")]
    Memo {
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        editor: Option<String>,
        #[arg(long, requires = "editor", value_parser = held_arg)]
        held: Option<String>,
        #[arg(long)]
        title: String,
        #[arg(long)]
        evidence: String,
        #[arg(
            long,
            conflicts_with = "body_file",
            required_unless_present = "body_file"
        )]
        body: Option<String>,
        #[arg(long)]
        body_file: Option<PathBuf>,
        #[arg(long)]
        attach: Vec<PathBuf>,
        #[arg(long,default_value="internal",value_parser=["internal","external"])]
        origin: String,
        #[arg(long, num_args = 1..)]
        replaces: Vec<String>,
        #[arg(long)]
        topic: Option<String>,
        #[arg(long, num_args = 1.., conflicts_with_all = ["replaces", "topic", "private", "attach"])]
        retracts: Vec<String>,
        #[arg(long)]
        private: bool,
        #[arg(long)]
        public: bool,
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "담당 범위의 주제 문서에서 출처를 찾아 답합니다")]
    Ask {
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        history: bool,
        #[arg(long)]
        answer: bool,
        #[arg(long, default_value_t = 5)]
        limit: usize,
        question: String,
    },
    #[command(about = "wiki ask가 돌려준 문서의 참조 횟수 순위와 마지막 참조 시각을 냅니다")]
    References {
        #[arg(long, default_value_t = 20)]
        limit: usize,
    },
    #[command(about = "대기함을 감시하고 안정된 메모를 처리합니다")]
    Serve {
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "이 기기로 정리 사서 담당을 이관합니다")]
    Claim {
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "실행 전 사본을 남기고 메모를 최대 50건 처리합니다")]
    Run {
        #[arg(long)]
        dry_run: bool,
    },
    #[command(about = "합성 위키에서 정리 판정과 출처 답변의 종류별 통과율을 측정합니다")]
    Trial {
        #[arg(long)]
        model_config: Option<PathBuf>,
        #[arg(long, conflicts_with = "model_config")]
        librarian: Option<String>,
        #[arg(long)]
        show_responses: bool,
    },
    #[command(about = "큰 첨부와 동영상을 두는 볼트 밖 보관소를 확인하고 승인합니다")]
    Store {
        #[command(subcommand)]
        action: store::Action,
    },
    #[command(about = "Rocky 사내 MCP 입구와 개인 토큰을 다룹니다")]
    Rocky {
        #[command(subcommand)]
        action: rocky::Action,
    },
    #[command(about = "현재 상태를 보관한 뒤 지정한 회차의 사본으로 복원합니다")]
    Restore {
        #[arg(long)]
        runs_back: usize,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Serialize, Deserialize)]
struct Memo {
    #[serde(
        default,
        rename = "프로젝트",
        alias = "project",
        skip_serializing_if = "Option::is_none"
    )]
    project: Option<String>,
    #[serde(skip)]
    held: Option<String>,
    #[serde(skip)]
    editor: Option<String>,
    #[serde(skip)]
    personal: Option<String>,
    #[serde(rename = "제목", alias = "title")]
    title: String,
    #[serde(rename = "날짜", alias = "date")]
    date: String,
    #[serde(rename = "호스트", alias = "host")]
    host: String,
    #[serde(rename = "근거", alias = "evidence")]
    evidence: String,
    #[serde(
        default,
        rename = "근거 종류",
        alias = "evidence_kind",
        skip_serializing_if = "Vec::is_empty"
    )]
    evidence_kind: Vec<String>,
    #[serde(rename = "출처 구분", alias = "origin")]
    origin: String,
    #[serde(default, rename = "첨부", skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<String>,
    #[serde(default, rename = "보관", skip_serializing_if = "Option::is_none")]
    stored: Option<serde_yaml::Value>,
    #[serde(default, rename = "보관 묶음", skip_serializing_if = "Option::is_none")]
    bundle: Option<serde_yaml::Value>,
    #[serde(
        default,
        rename = "대체",
        alias = "replaces",
        skip_serializing_if = "Vec::is_empty"
    )]
    replaces: Vec<String>,
    #[serde(
        default,
        rename = "철회",
        alias = "retracts",
        skip_serializing_if = "Vec::is_empty"
    )]
    retracts: Vec<String>,
    #[serde(
        default,
        rename = "공개 범위",
        alias = "visibility",
        skip_serializing_if = "Option::is_none"
    )]
    visibility: Option<String>,
    #[serde(
        default,
        rename = "대상",
        alias = "topic",
        skip_serializing_if = "Option::is_none"
    )]
    topic: Option<String>,
}

const PRIVATE_DIR: &str = "비공개";
const PERSONAL_DIR: &str = "개인";

fn personal_owner(path: &Path) -> Option<String> {
    let parts = path
        .iter()
        .map(|p| p.to_string_lossy().to_lowercase())
        .collect::<Vec<_>>();
    let at = match parts.first().map(String::as_str) {
        Some("wiki") => parts.get(1).filter(|p| *p == PERSONAL_DIR).map(|_| 1)?,
        Some("inbox" | "raw") => parts.iter().position(|p| p == PERSONAL_DIR)?,
        _ => return None,
    };
    Some(parts.get(at + 1).cloned().unwrap_or_default())
}

fn topic_path(path: &str) -> bool {
    path.ends_with(".md")
        && path
            .strip_prefix("wiki/")
            .is_some_and(|s| s.split('/').all(valid_name))
}

fn image_name(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|ext| {
        matches!(
            ext.to_string_lossy().to_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "tif" | "tiff" | "svg" | "pdf"
        )
    })
}

#[derive(Deserialize, Serialize, Clone)]
#[serde(rename_all = "lowercase")]
enum Section {
    Existing(String),
    New(String),
}

enum Decision {
    New,
    Duplicate {
        related: Vec<String>,
    },
    Conflict {
        related: Vec<String>,
        summary: String,
    },
    Command,
}

#[derive(Default, Serialize)]
struct Round {
    run: u64,
    model: String,
    applied: Vec<String>,
    held: Vec<Value>,
    quarantined: Vec<String>,
    failed: Vec<Value>,
    remaining: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    purged: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    purge_failed: Vec<Value>,
}

#[derive(Clone)]
struct Config {
    live: Option<std::sync::Arc<live::Live>>,
    reveal_private: bool,
    read_everything: bool,
    owner: Option<String>,
    held_days: Option<u64>,
    report: Option<report::Report>,
    has_remote_ask: bool,
    editor: settings::Editor,
    external_topic: String,
    wiki: PathBuf,
    state: PathBuf,
    remote: String,
    model: String,
    backend: model::Backend,
    vault_root: PathBuf,
    calls: std::cell::Cell<usize>,
    trial_reply: Option<std::cell::RefCell<trial::Reply>>,
    usage: std::cell::RefCell<Vec<Value>>,
    judge_chars: usize,
    placement_min_overlap: f64,
    ask_chars: usize,
    min_pass_rate: f64,
    sent: std::cell::RefCell<Vec<Value>>,
    never_send: Vec<glob::Pattern>,
    private_folder: Option<PathBuf>,
    max_file_bytes: u64,
    max_topic_chars: u64,
    scope: Option<String>,
    guides: std::collections::BTreeMap<String, String>,
    store: Option<store::Settings>,
}

impl Config {
    fn memo_private_folder(&self) -> Result<&Path> {
        self.private_folder.as_deref().ok_or_else(|| {
            problem(
                "이 기기 설정에 private_folder가 없어 --private를 쓸 수 없습니다.",
                Fix::PrivateFolder,
            )
        })
    }
    fn private_topic(&self, topic: &str) -> bool {
        personal_owner(Path::new(topic)).is_none()
            && Path::new(topic)
                .parent()
                .is_some_and(|dir| self.private_path(dir))
    }
    fn owns(&self, owner: &str) -> bool {
        self.owner
            .as_deref()
            .is_some_and(|mine| mine.to_lowercase() == owner)
    }
    fn reader_key(&self) -> String {
        format!(
            "{} {} {:?} {:?} {:?}",
            self.reveal_private,
            self.read_everything,
            self.owner,
            self.private_folder,
            self.never_send
                .iter()
                .map(glob::Pattern::as_str)
                .collect::<Vec<_>>()
        )
    }
    fn hides(&self, path: &str) -> bool {
        !self.read_everything
            && personal_owner(Path::new(path)).is_some_and(|owner| !self.owns(&owner))
    }
    fn save_usage(&self, command: &str) -> Result<()> {
        if self.sent.borrow().is_empty() && self.usage.borrow().is_empty() {
            return Ok(());
        }
        let dir = self.state.join("runs/usage");
        fs::create_dir_all(&dir)?;
        let id = model::nonce()?;
        let stage = self.state.join(format!("usage-{id}.part"));
        let record = json!({"command":command,"model":self.model,"time":kst().to_rfc3339(),"usage":*self.usage.borrow(),"sent":*self.sent.borrow()});
        fs::write(&stage, serde_json::to_vec(&record)?)?;
        fs::rename(stage, dir.join(format!("{id}.json")))?;
        Ok(())
    }
    fn denies_body(&self, path: &str) -> bool {
        let options = glob::MatchOptions {
            case_sensitive: false,
            require_literal_separator: true,
            require_literal_leading_dot: false,
        };
        let revealed = match personal_owner(Path::new(path)) {
            Some(owner) => self.owns(&owner),
            None => self.reveal_private,
        };
        (!self.read_everything && !revealed && self.private_path(Path::new(path)))
            || self
                .never_send
                .iter()
                .any(|p| p.matches_with(path, options))
    }
    fn private_path(&self, path: &Path) -> bool {
        let parts = path
            .iter()
            .map(|p| p.to_string_lossy().to_lowercase())
            .collect::<Vec<_>>();
        let memo_area = matches!(parts.first().map(String::as_str), Some("inbox" | "raw"))
            && parts.iter().any(|p| p == PRIVATE_DIR);
        memo_area
            || personal_owner(path).is_some()
            || self.private_folder.as_ref().is_some_and(|folder| {
                let mut components = parts.iter();
                folder.iter().all(|part| {
                    components
                        .next()
                        .is_some_and(|p| *p == part.to_string_lossy().to_lowercase())
                })
            })
    }
}
fn held_arg(name: &str) -> Result<String, std::convert::Infallible> {
    Ok(catalog::held_file(name).to_owned())
}

fn config_path() -> Result<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(env::var("APPDATA")?)
    } else {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or(PathBuf::from(env::var("HOME")?).join(".config"))
    };
    Ok(base.join("wiki-librarian/config.toml"))
}

fn config(cmd: &Cmd) -> Result<Config> {
    let override_model = match cmd {
        Cmd::Trial { model_config, .. } => model_config.as_deref(),
        _ => None,
    };
    let doc = fs::read_to_string(config_path()?)
        .map_err(|_| problem("설정 파일을 읽을 수 없습니다", Fix::Init))?
        .parse::<DocumentMut>()
        .map_err(|_| anyhow::anyhow!("설정 TOML 형식 오류"))?;
    let ask = settings::validate(&doc)?;
    let has_remote_ask = ask.is_some();
    let ask = ask.filter(|_| {
        matches!(
            cmd,
            Cmd::Ask { .. }
                | Cmd::References { .. }
                | Cmd::Held { .. }
                | Cmd::Requeue { .. }
                | Cmd::EditorRecord { .. }
                | Cmd::EditorReport { .. }
        )
    });
    let other = override_model
        .map(fs::read_to_string)
        .transpose()?
        .map(|s| s.parse::<DocumentMut>())
        .transpose()
        .map_err(|_| anyhow::anyhow!("모델 설정 TOML 형식 오류"))?;
    let profiles = doc
        .get("librarians")
        .map(|v| {
            v.as_table_like()
                .context("librarians는 이름별 표여야 합니다")
        })
        .transpose()?;
    let mut guides = std::collections::BTreeMap::<String, String>::new();
    let mut scope = None;
    let named = match cmd {
        Cmd::Ask { to, .. } if ask.is_none() => to.as_deref(),
        Cmd::Trial { librarian, .. } => librarian.as_deref(),
        _ => None,
    };
    let selected = named.or(match cmd {
        Cmd::Run { .. } | Cmd::Serve { .. } | Cmd::Trial { .. } => Some("writer"),
        _ => None,
    });
    let mut selected_model = None;
    if let Some(name) = named {
        ensure!(
            profiles.is_some_and(|p| p.contains_key(name)),
            problem(format!("등록되지 않은 사서입니다: {name}"), Fix::Librarian)
        );
    }
    if let Some(profiles) = profiles {
        for (name, item) in profiles.iter() {
            ensure!(valid_name(name), "사서 이름을 확인하십시오");
            let table = item
                .as_table_like()
                .context("사서 설정에는 표가 필요합니다")?;
            ensure!(
                table
                    .iter()
                    .all(|(k, _)| matches!(k, "scope" | "guide" | "model")),
                "지원하지 않는 사서 설정입니다"
            );
            let folder = table
                .get("scope")
                .map(|v| v.as_str().context("scope에는 wiki 아래 폴더를 적으십시오"))
                .transpose()?;
            if let Some(folder) = folder {
                ensure!(
                    (folder == "wiki" || folder.starts_with("wiki/"))
                        && folder.split('/').all(valid_name),
                    "scope에는 wiki 아래의 폴더 경로를 적으십시오"
                );
                ensure!(
                    name != "writer" || folder == "wiki",
                    "정리 사서의 담당 범위는 위키 전체입니다"
                );
                let guidance = guides.entry(folder.into()).or_default();
                if let Some(guide) = table.get("guide") {
                    let text = guide.as_str().context("guide는 글이어야 합니다")?;
                    ensure!(
                        sensitive(text).is_none(),
                        "사서 안내문에 민감정보 패턴이 있습니다"
                    );
                    if !guidance.is_empty() {
                        guidance.push('\n');
                    }
                    guidance.push_str(text);
                }
            } else {
                ensure!(
                    !table.contains_key("guide"),
                    "안내문에는 담당 폴더 scope가 필요합니다"
                );
            }
            if Some(name) == selected {
                selected_model = table.get("model");
                if named.is_some() && matches!(cmd, Cmd::Ask { .. }) {
                    scope = folder.map(str::to_owned);
                }
            }
        }
    }
    let entry = if let Some(other) = &other {
        other.get("model")
    } else {
        selected_model.or_else(|| doc.get("model"))
    };
    let limits = doc
        .get("limits")
        .map(|v| v.as_table_like().context("limits에는 표가 필요합니다"))
        .transpose()?;
    if let Some(limits) = limits {
        ensure!(
            limits.iter().all(|(k, _)| matches!(
                k,
                "never_send"
                    | "external_topic"
                    | "private_folder"
                    | "max_file_bytes"
                    | "max_topic_chars"
                    | "judge_chars"
                    | "ask_chars"
                    | "placement_min_overlap"
                    | "held_days"
            )),
            "지원하지 않는 limits 항목입니다. README의 limits 설정 이름을 확인하십시오"
        );
    }
    let chars = |name: &str| -> Result<usize> {
        match limits.and_then(|v| v.get(name)) {
            None => Ok(4000),
            Some(v) => v
                .as_integer()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
                .with_context(|| format!("{name}에는 양의 정수를 적으십시오")),
        }
    };
    let trial = doc
        .get("trial")
        .map(|item| item.as_table_like().context("trial에는 표가 필요합니다"))
        .transpose()?;
    let min_pass_rate = match trial.and_then(|t| t.get("min_pass_rate")) {
        None => 0.0,
        Some(v) => v
            .as_float()
            .or_else(|| v.as_integer().map(|n| n as f64))
            .filter(|n| (0.0..=1.0).contains(n))
            .context("min_pass_rate는 0에서 1 사이의 수여야 합니다")?,
    };
    let limit = |name: &str, default: u64, minimum: u64| -> Result<u64> {
        Ok(limits
            .and_then(|v| v.get(name))
            .map(|v| {
                v.as_integer()
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|&n| n >= minimum)
                    .with_context(|| {
                        format!("limits.{name}에는 {minimum} 이상의 정수를 지정하십시오")
                    })
            })
            .transpose()?
            .unwrap_or(default))
    };
    let mut never_send = Vec::new();
    let private_folder = limits
        .and_then(|v| v.get("private_folder"))
        .map(|v| {
            v.as_str()
                .filter(|s| s.starts_with("wiki/") && s.split('/').all(valid_name))
                .map(PathBuf::from)
                .context("private_folder에는 wiki/ 아래의 폴더 경로 하나를 /로 구분해 적으십시오")
        })
        .transpose()?;
    if let Some(patterns) = limits.and_then(|v| v.get("never_send")) {
        for pat in patterns
            .as_array()
            .context("never_send는 glob 패턴 배열이어야 합니다")?
        {
            let pat = pat
                .as_str()
                .filter(|p| !p.is_empty() && !p.contains('\\'))
                .context("never_send에는 /로 구분한 패턴을 적으십시오")?;
            never_send.push(glob::Pattern::new(pat).context("never_send glob 패턴 형식 오류")?);
        }
    }
    ensure!(
        override_model.is_none() || entry.is_some(),
        "모델 설정에 [model] 절이 필요합니다"
    );
    let wiki = PathBuf::from(
        doc.get("wiki_dir")
            .and_then(|v| v.as_str())
            .context("wiki_dir 누락")?,
    );
    let wiki = migration::location(&wiki)?;
    let state = PathBuf::from(
        doc.get("state_dir")
            .and_then(|v| v.as_str())
            .context("state_dir 누락")?,
    );
    ensure!(
        state.is_absolute()
            && !state
                .components()
                .any(|c| c == std::path::Component::ParentDir),
        "state_dir 절대 경로가 필요합니다"
    );
    let state = migration::location(&state)?;
    ensure!(
        !state.starts_with(&wiki) && !wiki.starts_with(&state),
        "위키와 상태 폴더가 겹칩니다"
    );
    let vault_root = match doc
        .get("vault_root")
        .map(|v| v.as_str().context("vault_root 경로 형식 오류"))
        .transpose()?
    {
        Some(p) => {
            ensure!(
                Path::new(p).is_absolute(),
                "vault_root에 볼트 폴더의 절대 경로를 적으십시오"
            );
            ensure!(
                Path::new(p).is_dir(),
                "vault_root에서 볼트 폴더를 찾을 수 없습니다. 기존 폴더의 절대 경로를 지정하십시오"
            );
            migration::location(Path::new(p))?
        }
        None => {
            ensure!(
                doc.get("report").is_none(),
                "보고판 기준 폴더가 없습니다. vault_root를 지정하십시오"
            );
            ensure!(
                doc.get("editor").is_none() && !matches!(cmd, Cmd::EditorNotice { .. }),
                "편집자 알림의 기준 폴더가 없습니다. vault_root에 위키를 포함하는 볼트의 절대 경로를 지정하십시오"
            );
            wiki.clone()
        }
    };
    ensure!(
        wiki.starts_with(&vault_root),
        "wiki_dir는 vault_root 아래에 있어야 합니다"
    );
    let remote = doc
        .get("backup")
        .map(|v| v.as_table_like().context("[backup] 절 형식 오류"))
        .transpose()?
        .and_then(|b| b.get("remote"))
        .map(|v| v.as_str().context("backup.remote 경로 형식 오류"))
        .transpose()?
        .unwrap_or("")
        .trim()
        .to_string();
    let store = store::settings(&doc, &remote)?;
    let model_entry =
        if ask.is_some() || matches!(cmd, Cmd::Ask { answer: false, .. } | Cmd::Rocky { .. }) {
            None
        } else {
            entry
        };
    let (model, backend) = model::Backend::parse(model_entry, &state, &vault_root)?;
    let editor = settings::editor(&doc, &wiki)?;
    if doc.get("editor").is_some() || matches!(cmd, Cmd::EditorNotice { .. }) {
        let dir = vault_root.join(&editor.notice_dir);
        ensure!(
            dir.is_dir(),
            "알림 폴더를 찾을 수 없습니다. editor.notice_dir에 볼트 안의 기존 폴더를 지정하십시오: {}",
            dir.display()
        );
        let resolved = dir.canonicalize()?;
        ensure!(
            resolved.starts_with(&vault_root) && !resolved.starts_with(&wiki),
            "editor.notice_dir에 위키 밖이고 볼트 안인 폴더를 지정하십시오: {}",
            dir.display()
        );
        catalog::plain_path(&vault_root, &dir)?;
    }
    let external_topic = limits
        .and_then(|l| l.get("external_topic"))
        .map(|v| {
            v.as_str()
                .context("limits.external_topic에는 문서 경로 문자열을 적으십시오")
        })
        .transpose()?
        .unwrap_or("wiki/외부 메모.md")
        .to_string();
    ensure!(
        topic_path(&external_topic),
        "limits.external_topic에는 파일명으로 쓸 수 있는 wiki/ 아래 .md 경로를 적으십시오"
    );
    let mut config = Config {
        live: None,
        report: None,
        has_remote_ask,
        external_topic,
        editor,
        wiki,
        state,
        vault_root,
        model,
        backend,
        remote,
        calls: Default::default(),
        trial_reply: None,
        usage: Default::default(),
        judge_chars: chars("judge_chars")?,
        placement_min_overlap: match limits.and_then(|v| v.get("placement_min_overlap")) {
            None => 0.6,
            Some(v) => v
                .as_float()
                .or_else(|| v.as_integer().map(|n| n as f64))
                .filter(|n| *n > 0.0 && *n <= 1.0)
                .context("placement_min_overlap에는 0보다 크고 1 이하인 수를 적으십시오")?,
        },
        ask_chars: chars("ask_chars")?,
        min_pass_rate,
        sent: Default::default(),
        never_send,
        private_folder,
        max_file_bytes: limit("max_file_bytes", 1_048_576, 0)?,
        reveal_private: false,
        read_everything: false,
        owner: None,
        held_days: limits
            .and_then(|v| v.get("held_days"))
            .map(|v| {
                v.as_integer()
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| (1..=36_500).contains(n))
                    .context("limits.held_days에는 1부터 36500까지의 정수(일)를 지정하십시오")
            })
            .transpose()?,
        max_topic_chars: limit("max_topic_chars", 30_000, 1)?,
        scope,
        guides,
        store,
    };
    ensure!(
        !config.denies_body(&config.external_topic),
        "limits.external_topic은 공개 문서여야 합니다. private_folder와 never_send 밖의 경로를 적으십시오"
    );
    if let Some((host, path)) = ask {
        settings::forward(&host, &path, cmd)?;
    }
    config.report = report::read(&doc, &config)?;
    ensure!(
        vault_present(&config.wiki)
            || (matches!(
                cmd,
                Cmd::Protect { .. } | Cmd::Run { .. } | Cmd::Serve { .. }
            ) && config.state.join("protect/manifest.json").try_exists()?),
        VAULT_MISSING
    );
    Ok(config)
}

const VAULT_MISSING: &str = "wiki_dir에 wiki 폴더와 index.md가 필요합니다";

fn vault_present(wiki: &Path) -> bool {
    let kind = |name: &str| live::stamp(&wiki.join(name)).ok().flatten().map(|s| s.dir);
    kind("wiki") == Some(true) && kind("index.md") == Some(false)
}

fn kst() -> chrono::DateTime<FixedOffset> {
    Utc::now().with_timezone(&FixedOffset::east_opt(9 * 3600).unwrap())
}

struct SensitivePattern {
    kind: &'static str,
    regex: Regex,
    secret_value: Option<fn(&str) -> bool>,
}

impl SensitivePattern {
    fn found(&self, text: &str) -> bool {
        let Some(secret_value) = self.secret_value else {
            return self.regex.is_match(text);
        };
        let mut at = 0;
        while let Some(labelled) = self.regex.captures_at(text, at) {
            let value = labelled.name("value").unwrap();
            if secret_value(
                value
                    .as_str()
                    .trim_matches(['"', '\'', '`', '\\', ',', ';']),
            ) {
                return true;
            }
            at = value.start();
        }
        false
    }
}

fn hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{11FF}' | '\u{3130}'..='\u{318F}' | '\u{AC00}'..='\u{D7A3}')
}

fn password_value(value: &str) -> bool {
    value.chars().count() >= 4 && !value.chars().any(hangul)
}

fn token_value(value: &str) -> bool {
    value.chars().count() >= 12
        && !value.chars().any(hangul)
        && value.chars().any(|c| c.is_ascii_alphabetic())
        && value.chars().any(|c| c.is_ascii_digit() || c == '_')
}

static PATTERNS: LazyLock<Vec<SensitivePattern>> = LazyLock::new(|| {
    [
        (
            "비밀번호",
            r#"(?i)(?:password|passwd|비밀번호|암호)[\\"']*\s*[:=]\s*(?P<value>\S+)"#,
            Some(password_value as fn(&str) -> bool),
        ),
        (
            "토큰",
            r#"(?i)(?:token|api[_ -]?key|secret|토큰)[\\"']*\s*[:=]\s*(?P<value>\S+)"#,
            Some(token_value as fn(&str) -> bool),
        ),
        (
            "토큰",
            r"(?i)(?:(?:^|[^a-z0-9])(?:bearer\s+[\w.-]+|sk-[a-z0-9_-]{8,})|(?:ghp_|github_pat_|xox[baprs]-)[a-z0-9_-]{8,})",
            None,
        ),
        (
            "전화번호",
            r"\b(?:01[016789]|02|0[3-6][1-5])[- .]?\d{3,4}[- .]?\d{4}\b",
            None,
        ),
        ("주민번호", r"\b\d{6}[- ]?[1-8]\d{6}\b", None),
    ]
    .into_iter()
    .map(|(kind, pattern, secret_value)| SensitivePattern {
        kind,
        regex: Regex::new(pattern).unwrap(),
        secret_value,
    })
    .collect()
});

fn sensitive(s: &str) -> Option<&'static str> {
    PATTERNS.iter().find(|p| p.found(s)).map(|p| p.kind)
}

fn valid_name(s: &str) -> bool {
    s.len() <= 180
        && !s.starts_with('.')
        && !s.contains(['%', '[', ']', '(', ')', '#'])
        && filename_component(s)
}

fn filename_component(s: &str) -> bool {
    !s.trim().is_empty()
        && !s.ends_with([' ', '.'])
        && !s
            .chars()
            .any(|c| c.is_control() || r#"\/:"<>|?*"#.contains(c))
        && !matches!(
            s.split('.').next().unwrap().to_uppercase().as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

fn memo_warnings(body: &str) -> Vec<String> {
    static AMBIGUOUS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:^|[^\p{L}\p{N}_])(?P<term>어제|오늘|방금|위\s+방법|그것|이것)(?:[은는이가을를의에와과도만]|에서|으로|처럼|부터|까지)*(?:$|[^\p{L}\p{N}_])").unwrap()
    });
    let mut warnings = Vec::new();
    for word in body.split_inclusive(['.', '!', '?', '\n']) {
        let sentence =
            word.trim_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '!' | '?'));
        let mut start = 0;
        while let Some(m) = AMBIGUOUS
            .captures(&sentence[start..])
            .and_then(|c| c.name("term"))
        {
            let label = match m.as_str() {
                "어제" | "오늘" | "방금" => "상대 날짜",
                _ => "지시어",
            };
            let warning = format!("{label}: {}", m.as_str());
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
            start += m.end();
        }
        if matches!(
            sentence,
            "완료"
                | "완료했습니다"
                | "완료됐다"
                | "완료됐습니다"
                | "확인했다"
                | "확인했습니다"
                | "수정했다"
                | "수정했습니다"
                | "처리했습니다"
                | "해결했습니다"
                | "작동합니다"
                | "설치했습니다"
                | "됐습니다"
                | "됩니다"
                | "안 됩니다"
        ) {
            let warning = format!("주제어 없음: {sentence}");
            if !warnings.contains(&warning) {
                warnings.push(warning);
            }
        }
    }
    warnings
}

struct MemoShape {
    private: bool,
    personal: bool,
    external: bool,
    project: bool,
    topic: bool,
    replaces: bool,
    retracts: bool,
    attached: bool,
}

fn memo_conflict(m: MemoShape) -> Option<(&'static str, String)> {
    if m.personal && (m.external || m.project || m.topic || m.replaces || m.retracts) {
        Some((
            "개인 메모는 외부 출처, 프로젝트, 대상 문서, 대체, 철회와 함께 쓸 수 없습니다.",
            "개인 메모는 본문만 올리십시오. 고칠 내용은 새 메모로 올립니다.".into(),
        ))
    } else if m.private && m.external {
        Some((
            "외부 출처 메모는 비공개로 올릴 수 없습니다.",
            "--private를 빼고 공개할 수 있는 내용만 올리십시오.".into(),
        ))
    } else if m.private && m.project {
        Some((
            "--private와 --project를 함께 쓸 수 없습니다. 비공개 문서는 보고판에 들어가지 않습니다.",
            "--project를 빼십시오.".into(),
        ))
    } else if m.topic && m.replaces {
        Some((
            "함께 쓸 수 없는 인자입니다: --topic, --replaces",
            "함께 쓸 수 없는 인자를 빼고 다시 실행하십시오.".into(),
        ))
    } else if m.retracts && (m.replaces || m.topic || m.private || m.attached) {
        Some((
            "철회(--retracts)는 대체, 대상 문서, 비공개, 첨부와 함께 쓸 수 없습니다.",
            "철회만 따로 올리고, 새 내용은 다른 메모로 올리십시오.".into(),
        ))
    } else {
        None
    }
}

fn save_memo(c: &Config, mut m: Memo, body: &str, attach: &[PathBuf], dry: bool) -> Result<Value> {
    let secret = m.visibility.as_deref() == Some("private");
    if let Some((what, fix)) = memo_conflict(MemoShape {
        private: secret,
        personal: m.personal.is_some(),
        external: m.origin == "external",
        project: m.project.is_some(),
        topic: m.topic.is_some(),
        replaces: !m.replaces.is_empty(),
        retracts: !m.retracts.is_empty(),
        attached: !attach.is_empty(),
    }) {
        return Err(remedy::advised(what, Fix::Usage, Some(fix)));
    }
    if secret && m.personal.is_none() {
        let folder = c.memo_private_folder()?;
        if let Some(topic) = &m.topic {
            ensure!(
                topic_path(topic),
                problem(
                    "--topic에는 wiki/로 시작하는 주제 문서 경로를 지정하십시오 (예: wiki/jenkins.md)",
                    Fix::Topic
                )
            );
            ensure!(
                c.private_topic(topic),
                remedy::advised(
                    format!(
                        "비공개 메모의 --topic은 비공개 폴더({}/) 안 문서여야 합니다. 지정한 경로: {}.",
                        folder.display(),
                        catalog::display_path(topic)
                    ),
                    Fix::PrivateTopic,
                    None,
                )
            );
        }
    }
    let (names, large) = attachments::split(attach, c.max_file_bytes, c.store.is_some())?;
    m.attachments = names;
    if let Some(s) = &c.store {
        store::refuse(s, &large, m.visibility.as_deref())?;
    }
    let small: Vec<PathBuf> = attach
        .iter()
        .filter(|p| !large.iter().any(|l| &l.path == *p))
        .cloned()
        .collect();
    ensure!(
        m.visibility.is_some() || !m.attachments.iter().any(|name| image_name(name)),
        problem(attachments::VISIBILITY_REQUIRED, Fix::AttachmentVisibility)
    );
    if let Some(raw) = &mut m.project {
        let name = report::memo_project_name(raw)?;
        ensure!(
            m.origin != "external",
            "--project와 --origin external은 함께 사용할 수 없습니다"
        );
        if let Some(report) = &c.report {
            ensure!(
                report::named(report, name).is_some(),
                "알 수 없는 프로젝트: {name}. 쓸 수 있는 이름: {}",
                report.project_names()
            );
        } else if !c.has_remote_ask {
            return Err(remedy::advised(
                "보고판 설정이 없어 프로젝트를 쓸 수 없음",
                Fix::Config,
                Some("[report] 프로젝트 표를 넣거나 --project를 빼십시오.".into()),
            ));
        }
        *raw = name.to_owned();
    }
    ensure!(
        valid_name(&m.title) && valid_name(&m.host),
        "제목 또는 호스트에 파일명으로 쓸 수 없는 문자가 있습니다"
    );
    if m.evidence.trim().is_empty() || body.trim().is_empty() {
        return Err(problem("근거와 본문이 필요합니다", Fix::Evidence));
    }
    if let Some(rule) = &m.editor {
        ensure!(
            m.visibility.as_deref() != Some("private")
                && attach.is_empty()
                && m.origin == "internal",
            "--editor는 --private, --attach, --origin external과 함께 사용할 수 없습니다"
        );
        let (enabled, _) = c
            .editor
            .rules
            .get(rule)
            .context("지원하지 않는 편집자 규칙입니다. --editor 이름을 확인하십시오")?;
        ensure!(
            *enabled,
            "꺼진 편집자 규칙입니다. [editor.rules.{rule}] enabled를 확인하십시오"
        );
        ensure!(
            matches!(rule.as_str(), "cleanup_proposal" | "duplicate_hold") == m.held.is_some(),
            "--held는 cleanup_proposal과 duplicate_hold에만 필수입니다. 규칙과 보류 파일 이름을 확인하십시오"
        );
        m.evidence = format!("{rule}: {}", m.evidence);
        if let Some(name) = &m.held {
            editor::refuse_discarded(c, name)?;
            let item = editor::held_for_rule(c, name, rule)?;
            if rule == "duplicate_hold" {
                let allowed = lint::duplicate_targets(item["reason"].as_str().unwrap_or_default());
                ensure!(
                    !m.replaces.is_empty()
                        && m.replaces
                            .iter()
                            .all(|id| allowed.iter().any(|(target, _)| target == id)),
                    "--replaces에는 보류 사유에 적힌 중복 문단 번호를 하나 이상 지정하십시오"
                );
            }
            m.evidence
                .push_str(&format!("; 원 외부 메모 inbox/보류/{name}"));
        }
    }
    ensure!(
        !paragraph::reserved_markup(body),
        problem(
            "메모 본문에 예약된 문단 관리 표식이 있습니다",
            Fix::ReservedMarkup
        )
    );
    let targets = if !m.replaces.is_empty() {
        ensure!(
            m.origin != "external",
            problem(
                "외부 메모는 대체를 선언할 수 없습니다",
                Fix::ExternalReplacement
            )
        );
        let found = search::replacements(c, &m.replaces)?;
        for r in &found {
            if r.private == Some(!secret) {
                return Err(if secret {
                    problem(
                        format!(
                            "공개 대상은 --private 메모로 대체할 수 없습니다: {}",
                            r.value
                        ),
                        Fix::PublicTarget,
                    )
                } else {
                    problem(
                        format!(
                            "비공개 대상은 --private 없이 대체할 수 없습니다: {}",
                            r.value
                        ),
                        Fix::PrivateTarget,
                    )
                });
            }
            if matches!(r.target, search::Target::Superseded) {
                return Err(problem(
                    format!(
                        "접수 메모의 문단이 이미 모두 대체·철회됐습니다: {}",
                        r.value
                    ),
                    Fix::Superseded,
                ));
            }
        }
        search::replaced(found)
    } else if !m.retracts.is_empty() {
        ensure!(
            m.origin != "external",
            problem(
                "외부 메모는 철회를 선언할 수 없습니다",
                Fix::ExternalRetraction
            )
        );
        search::targets(c, &m.retracts, Some(""))?
    } else {
        vec![]
    };
    ensure!(
        m.editor.is_none() || targets.iter().all(|p| !c.denies_body(&p.path)),
        "보호 문단은 편집자 대상에서 제외됩니다"
    );
    if !secret
        && let Some(topic) = &m.topic
        && let Some(refusal) =
            search::topic_refusal(c, topic, m.editor.as_deref() == Some("large_document"))?
    {
        return Err(match &refusal {
            search::TopicRefusal::Missing { similar } if !topic_path(topic) => remedy::advised(
                "--topic에는 wiki/로 시작하는 주제 문서 경로를 지정하십시오 (예: wiki/jenkins.md)",
                Fix::Topic,
                (!similar.is_empty())
                    .then(|| format!("{}를 지정하십시오.", similar.join(" 또는 "))),
            ),
            _ => problem(refusal.to_string(), Fix::Topic),
        });
    }
    ensure!(
        attach.is_empty() || m.origin != "external",
        "외부 AI는 글만 등록할 수 있습니다"
    );
    let outbound = c.store.as_ref().filter(|_| !large.is_empty());
    let mut planned = match outbound {
        Some(s) => store::plan(c, s, &large)?,
        None => vec![],
    };
    if outbound.is_some() {
        m.stored = Some(store::header(&planned));
    }
    let compose = |m: &Memo, planned: &[store::Planned]| -> Result<String> {
        let content = format!(
            "---\n{}---\n{}{}",
            serde_yaml::to_string(m)?,
            body,
            store::lines(planned)
        );
        if let Some(kind) = sensitive(&content) {
            return Err(problem(
                format!("민감정보 패턴 감지 ({kind})"),
                Fix::Sensitive,
            ));
        }
        Ok(content)
    };
    let mut content = compose(&m, &planned)?;
    let version = match outbound {
        Some(s) => {
            let judged = format!("{body}{}", store::lines(&planned));
            if catalog::judge_cost(&m.title, &judged) > c.judge_chars {
                return Err(remedy::advised(
                    format!(
                        "보관 줄을 붙인 메모가 판정 한도 judge_chars({})를 넘습니다.",
                        c.judge_chars
                    ),
                    Fix::Memo,
                    Some("본문을 줄이거나 보관할 파일 수를 줄이십시오.".into()),
                ));
            }
            Some(store::prepare(c, s)?)
        }
        None => None,
    };
    let now = kst();
    let file = format!(
        "{}-{}-{}.md",
        now.format("%Y%m%d-%H%M%S%9f"),
        m.host,
        m.title
    );
    let folder = if let Some(owner) = &m.personal {
        format!("inbox/{PERSONAL_DIR}/{owner}")
    } else if secret {
        format!("inbox/{PRIVATE_DIR}")
    } else {
        "inbox".to_owned()
    };
    let editor_root = c
        .editor
        .state_file
        .parent()
        .context("editor.state_file 부모 폴더 누락")?;
    let today = now.date_naive().to_string();
    let rehearsal = m.editor.is_some() && c.editor.dry_run;
    let inbox = if rehearsal {
        editor_root.join("dry-run").join(&today)
    } else {
        c.wiki.join(&folder)
    };
    let counts = editor_root.join("counts").join(format!("{today}.json"));
    let journal = editor_root.join("pending-memo.json");
    let mut usage = settings::Counts::default();
    let _lock = if let Some(rule) = &m.editor {
        fs::create_dir_all(counts.parent().unwrap())?;
        let lock = editor::lock(c)?;
        if dry {
            ensure!(
                !journal.try_exists()?,
                "미완료 편집자 메모가 있습니다. 집계를 복구하려면 다음 편집자 메모에서 --dry-run을 빼십시오"
            );
        } else {
            editor::resume(c, &journal)?;
        }
        if counts.try_exists()? {
            usage = serde_json::from_slice(&fs::read(&counts)?)?;
        }
        let (_, limit) = c.editor.rules[rule];
        let used = usage.rules.entry(rule.clone()).or_default();
        ensure!(
            limit.is_none_or(|limit| *used < limit),
            "editor.rules.{rule}.per_day 하루 한도에 도달했습니다. 내일 이어서 처리하십시오"
        );
        usage.retracted_paragraphs += m.retracts.len();
        ensure!(
            usage.retracted_paragraphs <= c.editor.max_retracts,
            "editor.max_retracts_per_day 철회 문단 한도를 넘습니다"
        );
        *used += 1;
        Some(lock)
    } else {
        None
    };
    let mut sent = None;
    if let (Some(s), Some(version), false) = (outbound, &version, dry) {
        let result = store::send(c, s, version, &mut planned)?;
        m.stored = Some(store::header(&planned));
        content = compose(&m, &planned)?;
        sent = Some(result);
    }
    let names = &m.attachments;
    let relative_assets = names
        .iter()
        .map(|name| format!("첨부/{file}/{name}"))
        .collect::<Vec<_>>();
    for (name, asset) in names.iter().zip(&relative_assets) {
        let label = name.replace('[', "\\[").replace(']', "\\]");
        content.push_str(&format!(
            "\n\n[첨부 · {label}]({})",
            catalog::encoded(asset)
        ));
    }
    let target = inbox.join(&file);
    let stage = inbox.join(format!(".{file}.part"));
    if !dry {
        fs::create_dir_all(&inbox)?;
        storage::plain(&inbox)?;
        let mut out = fs::File::create_new(&stage)?;
        out.write_all(content.as_bytes())?;
        out.sync_all()?;
        drop(out);
        attachments::copy_inputs(&small, &inbox.join("첨부").join(&file))?;
    }
    let mut response = if let Some(rule) = &m.editor {
        let saved = if rehearsal {
            target.as_path()
        } else {
            Path::new(&file)
        };
        let records = editor::memo_records(&m, targets, saved);
        let keys: Vec<_> = records.iter().map(editor::Record::key).collect();
        let response = json!({
            "file": saved,
            "saved_to": if rehearsal {"dry-run"} else {"inbox"},
            "dry_run": dry || rehearsal,
            "rule": rule,
            "counts": {
                "rule_today": usage.rules[rule], "per_day": c.editor.rules[rule].1,
                "retracted_today": usage.retracted_paragraphs, "max_retracts_per_day": c.editor.max_retracts
            },
            "state": keys
        });
        if !dry {
            editor::Publication {
                counts,
                usage,
                stage,
                target,
                records,
                state_file: Some(c.editor.state_file.clone()),
            }
            .publish(c, &journal)?;
        }
        response
    } else {
        if !dry {
            fs::rename(stage, target)?;
        }
        json!({"file":format!("{folder}/{file}"),"dry_run":dry,"warnings":memo_warnings(body),"attachments":relative_assets.iter().map(|s|format!("{folder}/{s}")).collect::<Vec<_>>()})
    };
    if outbound.is_some() {
        response["stored"] = store::stored(&planned, dry);
        let warnings = response["warnings"].as_array_mut().unwrap();
        if let Some(sent) = &sent {
            warnings.extend(
                [sent.warning.clone(), store::finish(c, sent)]
                    .into_iter()
                    .flatten()
                    .map(Value::from),
            );
        }
    }
    if m.project.is_some() {
        response["project_checked"] = json!(c.report.is_some());
    }
    Ok(response)
}

fn decode_notice_body(body: &str) -> Result<String> {
    let mut decoded = String::with_capacity(body.len());
    let mut chars = body.chars();
    while let Some(ch) = chars.next() {
        decoded.push(match ch {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('\\') => '\\',
                _ => bail!(r"요약 본문의 `\` 다음에는 n 또는 \만 쓸 수 있습니다"),
            },
            other => other,
        });
    }
    Ok(decoded)
}

fn editor_notice(c: &Config, body: &str, notify: bool) -> Result<Value> {
    ensure!(
        !body.trim().is_empty(),
        "요약 본문이 비어 있습니다. --body 또는 --file에 요약을 적으십시오"
    );
    ensure!(
        !paragraph::reserved_markup(body),
        problem(
            "요약 본문에 예약된 문단 관리 표식이 있습니다",
            Fix::ReservedMarkup
        )
    );
    if let Some(kind) = sensitive(body) {
        return Err(problem(
            format!("민감정보 패턴 감지 ({kind})"),
            Fix::Sensitive,
        ));
    }
    let _lock = editor::lock(c)?;
    let now = kst();
    let summaries = c.editor.state_file.parent().unwrap().join("summaries");
    let summary = summaries.join(format!("{}.md", now.date_naive()));
    fs::create_dir_all(&summaries)
        .map_err(|e| anyhow::anyhow!("요약 파일 {}의 폴더 생성 실패: {e}", summary.display()))?;
    let board_link = if c.report.is_some() {
        "[[위키 보고판]]\n"
    } else {
        ""
    };
    let mut summary_body = String::from(board_link);
    let mut report_error = None;
    if let Some(report) = &c.report {
        match report_board::daily_totals(&report.state_file, now) {
            Ok(Some(totals)) => summary_body.push_str(&format!(
                "열린 lint {} · 사용자 몫 {} · 오늘 바뀐 문단 {}\n",
                totals.open_findings, totals.user_owed, totals.changed_today
            )),
            Ok(None) => {}
            Err(error) => {
                report_error = Some(format!("보고판 집계 · wiki editor-report · {error}"))
            }
        }
    }
    let mut body = body.replace("\r\n", "\n");
    let listing = catalog::held(c, None)?;
    let holds = listing["held"].as_array().context("보류 목록 누락")?;
    let (state, reflected) = editor::reflected_state(c, &now.to_rfc3339(), holds)?;
    let mut items = String::new();
    for item in holds {
        let name = item["name"].as_str().unwrap();
        let reason = item["reason"].as_str().unwrap_or("");
        if reason.starts_with("외부 수정 · ")
            && !state.held.contains_key(&format!("inbox/보류/{name}"))
            && !body.lines().any(|l| l == format!("- {name}: {reason}"))
        {
            items.push_str(&format!("\n- {name}: {reason}\n  → 로컬 세션에서 \"위키 판정: {name} 반영\" 또는 \"위키 판정: {name} 버림\""));
        }
    }
    if !items.is_empty() {
        let header = "## 사용자 몫";
        if let Some(pos) = body
            .lines()
            .scan(0, |offset, line| {
                let start = *offset;
                *offset += line.len() + 1;
                Some((start, line))
            })
            .find_map(|(pos, line)| (line == header).then_some(pos + header.len()))
        {
            if body[pos..].starts_with("\n- 없음\n") {
                body.replace_range(pos..pos + "\n- 없음".len(), "");
            }
            body.insert_str(pos, &items);
        } else {
            body.push_str(&format!("\n\n{header}{items}"));
        }
    }
    if let Some(error) = report_error {
        if !body.lines().any(|line| line == "## 실패") {
            body.push_str("\n\n## 실패");
        }
        body.push_str(&format!("\n- {error}"));
    }
    summary_body.push_str(&body);
    editor::replace(&summary, summary_body.as_bytes())
        .map_err(|e| anyhow::anyhow!("요약 파일 {} 쓰기 실패: {e}", summary.display()))?;
    let dir = c.vault_root.join(&c.editor.notice_dir);
    let target = dir.join(format!("위키 하루 정리 {}.md", now.date_naive()));
    let stamp = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    let notice = if notify {
        let stage = dir.join(format!(".notice-{}.part", model::nonce()?));
        let mut out = fs::File::create_new(&stage)
            .map_err(|e| anyhow::anyhow!("알림 임시 파일 {} 생성 실패: {e}", stage.display()))?;
        let published = (|| -> io::Result<&str> {
            write!(
                out,
                "---\nbase: \"[[노트.base]]\"\n연결된 노트: []\n생성 일시: {stamp}\n최종 편집 일시: {stamp}\n고정하기: false\n영역 · 자원: []\n프로젝트: []\n---\n{board_link}\n## 요청과 결과\n\n{body}"
            )?;
            out.sync_all()?;
            drop(out);
            match fs::hard_link(&stage, &target) {
                Ok(()) => Ok("created"),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && target.is_file() => {
                    Ok("exists")
                }
                Err(e) => Err(e),
            }
        })();
        fs::remove_file(&stage)
            .map_err(|e| anyhow::anyhow!("알림 임시 파일 {} 정리 실패: {e}", stage.display()))?;
        published.map_err(|e| anyhow::anyhow!("알림 파일 {} 쓰기 실패: {e}", target.display()))?
    } else {
        "skipped"
    };
    if !reflected.is_empty() {
        editor::write(&c.editor.state_file, &state)?;
    }
    Ok(
        json!({"summary":summary,"notice":notice,"notice_path":(notice=="created").then_some(&target),"held_reflected":reflected}),
    )
}

fn execute(args: Cli) -> Result<Value> {
    if let Cmd::Memo {
        private,
        public,
        replaces,
        origin,
        project,
        topic,
        ..
    } = &args.command
    {
        let conflict = if *private && *public {
            Some((
                "--public과 --private를 함께 쓸 수 없습니다.",
                format!("둘 중 하나만 고르십시오. {}", attachments::PRIVACY_RULE),
            ))
        } else {
            memo_conflict(MemoShape {
                private: *private,
                personal: false,
                external: origin == "external",
                project: project.is_some(),
                topic: topic.is_some(),
                replaces: !replaces.is_empty(),
                retracts: false,
                attached: false,
            })
        };
        if let Some((what, fix)) = conflict {
            return Err(remedy::advised(what, Fix::Usage, Some(fix)));
        }
    }
    if matches!(args.command, Cmd::EditorRun { .. } | Cmd::EditorGuard) {
        return Err(problem("편집자는 리눅스 서버에서만 돕니다", Fix::Editor));
    }
    if let Cmd::Init {
        wiki_dir,
        state_dir,
        dry_run,
    } = args.command
    {
        return migration::init(&wiki_dir, &state_dir, dry_run)
            .map_err(|e| remedy::assign(e, Fix::Init));
    }
    let c = config(&args.command).map_err(|e| remedy::assign(e, Fix::Config))?;
    let fix = match &args.command {
        Cmd::Memo {
            editor: Some(_), ..
        } => Fix::Editor,
        Cmd::Memo { .. } => Fix::Memo,
        Cmd::Held { .. }
        | Cmd::Requeue { .. }
        | Cmd::HeldArchive { .. }
        | Cmd::HeldDelete { .. } => Fix::Held,
        Cmd::EditorRecord { .. } | Cmd::EditorNotice { .. } | Cmd::EditorReport { .. } => {
            Fix::Editor
        }
        Cmd::Lint { .. } => Fix::Config,
        Cmd::Protect { .. } => Fix::Protect,
        Cmd::Ask { .. } => Fix::Ask,
        Cmd::References { .. } => Fix::References,
        Cmd::Rocky { .. } => Fix::Usage,
        Cmd::Run { .. } | Cmd::Claim { .. } | Cmd::Serve { .. } => Fix::Run,
        Cmd::Trial { .. } => Fix::Trial,
        Cmd::Restore { .. } => Fix::Restore,
        Cmd::Export { .. } => Fix::Export,
        Cmd::Import { .. } => Fix::Import,
        Cmd::Store { .. } => Fix::Store,
        Cmd::Init { .. } | Cmd::Setup { .. } | Cmd::EditorRun { .. } | Cmd::EditorGuard => {
            unreachable!()
        }
    };
    let execute_command = || -> Result<Value> {
        match args.command {
            Cmd::Held { name } => catalog::held(&c, name.as_deref()),
            Cmd::HeldArchive { restore, dry_run } => held_archive::restore(&c, &restore, dry_run),
            Cmd::HeldDelete { dry_run } => held_archive::delete_judged(&c, dry_run),
            Cmd::Protect { action, dry_run } => protect::command(&c, action, dry_run),
            Cmd::Requeue { name } => librarian::requeue(&c, &name),
            Cmd::EditorReport {
                status_json,
                status_file,
                dry_run,
            } => {
                let status = match status_file {
                    Some(path) => Some(fs::read_to_string(&path).with_context(|| {
                        format!(
                            "--status-file {}의 UTF-8 JSON을 확인하십시오",
                            path.display()
                        )
                    })?),
                    None => status_json,
                };
                report_board::run(&c, status.as_deref(), dry_run)
            }
            Cmd::EditorRecord {
                rule,
                paragraph,
                held,
                result,
                note,
            } => editor::record(&c, &rule, paragraph, held, &result, &note),
            Cmd::EditorNotice { file, body, notify } => {
                let body = match file {
                    Some(file) => {
                        fs::read_to_string(&file).map_err(|e| anyhow::anyhow!("본문 파일 {} 읽기 실패: {e}. --file에 읽을 수 있는 UTF-8 파일을 지정하십시오", file.display()))?
                    }
                    None => decode_notice_body(&body.unwrap())?,
                };
                editor_notice(&c, &body, notify)
            }
            Cmd::Lint {
                summary,
                rule,
                limit,
            } => lint::output(&c, summary, rule.as_deref(), limit),
            Cmd::Memo {
                editor,
                project,
                held,
                title,
                evidence,
                body,
                body_file,
                attach,
                origin,
                replaces,
                topic,
                retracts,
                private,
                public,
                dry_run,
            } => {
                let body = match body {
                    Some(b) => b,
                    None => {
                        let path = body_file
                            .unwrap()
                            .canonicalize()
                            .map_err(|_| problem("본문 파일을 찾을 수 없습니다", Fix::BodyFile))?;
                        if let Ok(rel) = path.strip_prefix(&c.wiki) {
                            let rel = catalog::relative(&c.wiki, &c.wiki.join(rel))?;
                            ensure!(
                                !rel.split('/')
                                    .next()
                                    .is_some_and(|s| s.eq_ignore_ascii_case("raw"))
                                    && !c.denies_body(&rel),
                                "원자료 또는 전송 제외 문서를 메모 본문으로 가져올 수 없습니다"
                            );
                        }
                        fs::read_to_string(path)
                            .map_err(|_| problem("본문 파일을 읽을 수 없습니다", Fix::BodyFile))?
                    }
                };
                let host = if editor.is_some() {
                    "wiki-editor".into()
                } else {
                    let host = service::host()?;
                    ensure!(
                        host != "wiki-editor",
                        "wiki-editor 호스트에는 --editor 규칙 이름이 필요합니다"
                    );
                    host
                };
                save_memo(
                    &c,
                    Memo {
                        project,
                        held,
                        editor,
                        personal: None,
                        title,
                        attachments: vec![],
                        stored: None,
                        bundle: None,
                        replaces,
                        retracts,
                        evidence,
                        evidence_kind: vec![],
                        origin,
                        date: kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
                        host,
                        visibility: match (private, public) {
                            (true, _) => Some("private".into()),
                            (_, true) => Some("public".into()),
                            _ => None,
                        },
                        topic: topic.map(|path| path.replace('\\', "/")),
                    },
                    &body,
                    &attach,
                    dry_run,
                )
            }
            Cmd::Init { .. } | Cmd::Setup { .. } | Cmd::EditorRun { .. } | Cmd::EditorGuard => {
                unreachable!()
            }
            Cmd::Export { out, dry_run } => migration::export(&c, &out, dry_run),
            Cmd::Import { from, dry_run } => migration::import(&c, &from, dry_run),
            Cmd::Ask {
                question,
                history,
                limit,
                answer,
                ..
            } => {
                ensure!(limit > 0, "--limit에는 양의 정수를 적으십시오");
                let mut result = catalog::ask(&c, &question, history, limit, answer, None);
                metrics::ask(&c, result.as_ref().ok().is_some_and(|v| v["found"] == true))?;
                if let Ok(value) = &mut result
                    && let Err(e) = references::record(&c, value)
                {
                    warn(value, format!("참조 횟수를 기록하지 못했습니다: {e:#}"));
                }
                result
            }
            Cmd::References { limit } => references::ranking(&c, limit),
            Cmd::Serve { dry_run } => service::serve(&c, dry_run),
            Cmd::Claim { dry_run } => service::claim(&c, dry_run),
            Cmd::Run { dry_run } => librarian::run(&c, dry_run),
            Cmd::Restore { runs_back, dry_run } => storage::restore(&c, runs_back, dry_run),
            Cmd::Store { action } => store::command(&c, action),
            Cmd::Rocky { action } => rocky::command(&c, action),
            Cmd::Trial { show_responses, .. } => trial::trial(&c, show_responses),
        }
    };
    let mut result = execute_command().map_err(|e| remedy::assign(e, fix));
    if matches!(fix, Fix::Ask | Fix::Trial) {
        let command = if matches!(fix, Fix::Ask) {
            "ask"
        } else {
            "trial"
        };
        c.save_usage(command)?;
    }
    if matches!(fix, Fix::Memo | Fix::Ask)
        && let Ok(value) = &mut result
        && let Some(warning) = service::warning(&c)?
    {
        warn(value, warning);
    }
    result
}

fn warn(value: &mut Value, warning: String) {
    value["warning"] = json!(match value["warning"].as_str() {
        Some(existing) => format!("{existing} {warning}"),
        None => warning,
    });
}

fn output() -> io::Result<ExitCode> {
    let mut stdout = io::stdout().lock();
    let (result, errors_on_stderr) = match Cli::try_parse() {
        #[cfg(unix)]
        Ok(Cli {
            command: Cmd::EditorGuard,
        }) => return Ok(editor_guard::main()),
        #[cfg(unix)]
        Ok(
            cli @ Cli {
                command: Cmd::EditorRun { .. },
            },
        ) => {
            let Cmd::EditorRun { claude_args } = &cli.command else {
                unreachable!()
            };
            return match editor_run::run(&cli.command, claude_args) {
                Ok(code) => Ok(code),
                Err(e) => {
                    writeln!(
                        stdout,
                        "{}",
                        json!({"error":remedy::details(&e,Fix::Editor)})
                    )?;
                    stdout.flush()?;
                    Ok(ExitCode::FAILURE)
                }
            };
        }
        Ok(Cli {
            command: Cmd::Setup { action },
        }) => {
            let (line, code) = setup::run(action);
            writeln!(stdout, "{line}")?;
            stdout.flush()?;
            return Ok(code);
        }
        Ok(cli) => {
            let stderr = matches!(
                cli.command,
                Cmd::Held { .. }
                    | Cmd::Requeue { .. }
                    | Cmd::EditorRecord { .. }
                    | Cmd::EditorNotice { .. }
                    | Cmd::Memo {
                        editor: Some(_),
                        ..
                    }
            );
            (execute(cli), stderr)
        }
        Err(e) if !e.use_stderr() => {
            write!(stdout, "{e}")?;
            stdout.flush()?;
            return Ok(ExitCode::SUCCESS);
        }
        Err(e) => {
            let mut args = env::args_os().skip(1);
            let command = args.next();
            let command = command.as_deref().and_then(|s| s.to_str());
            let stderr = matches!(
                command,
                Some("held" | "requeue" | "editor-record" | "editor-notice")
            ) || (command == Some("memo")
                && args.any(|s| {
                    s == "--editor" || s.to_str().is_some_and(|v| v.starts_with("--editor="))
                }));
            (Err(remedy::argument_error(&e, command)), stderr)
        }
    };
    let (value, code) = match result {
        Ok(mut v) => {
            let code = if v.get("passed") == Some(&Value::Bool(false)) {
                v["error"] = json!({"what":"모델 자격 시험 미통과","fix":"실패한 견본의 판정과 형식을 확인하고 같은 설정으로 시험을 다시 실행하십시오."});
                ExitCode::FAILURE
            } else if v
                .get("failed")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty())
            {
                v["error"] = json!({"what":"일부 메모 처리 실패","fix":"failed의 파일별 사유를 확인하고 입력 또는 모델 설정을 수정한 뒤 다시 실행하십시오."});
                ExitCode::FAILURE
            } else if v
                .get("errors")
                .and_then(Value::as_array)
                .is_some_and(|errors| !errors.is_empty())
            {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
            (v, code)
        }
        Err(e) => (
            json!({"error":remedy::details(&e,Fix::Usage)}),
            ExitCode::FAILURE,
        ),
    };
    if errors_on_stderr && code == ExitCode::FAILURE {
        writeln!(io::stderr().lock(), "{value}")?;
        return Ok(code);
    }
    writeln!(stdout, "{value}")?;
    stdout.flush()?;
    Ok(code)
}

#[cfg(test)]
fn test_config(name: &str) -> Config {
    let root = env::temp_dir().join(format!("wiki-unit-{name}-{}", model::nonce().unwrap()));
    let vault = root.join("vault");
    for dir in ["wiki", "raw", "inbox"] {
        fs::create_dir_all(vault.join(dir)).unwrap();
    }
    fs::write(vault.join("index.md"), "# 위키 색인\n").unwrap();
    let wiki = vault.canonicalize().unwrap();
    Config {
        live: None,
        reveal_private: false,
        read_everything: false,
        owner: None,
        held_days: None,
        report: None,
        has_remote_ask: false,
        editor: settings::editor(&DocumentMut::new(), &wiki).unwrap(),
        external_topic: "wiki/외부 메모.md".into(),
        vault_root: wiki.clone(),
        wiki,
        state: root.join("state"),
        remote: String::new(),
        model: String::new(),
        backend: model::Backend::Unset,
        calls: Default::default(),
        trial_reply: None,
        usage: Default::default(),
        judge_chars: 4000,
        placement_min_overlap: 0.6,
        ask_chars: 4000,
        min_pass_rate: 0.0,
        sent: Default::default(),
        never_send: vec![],
        private_folder: None,
        max_file_bytes: 1_048_576,
        max_topic_chars: 30_000,
        scope: None,
        guides: Default::default(),
        store: None,
    }
}

fn main() -> ExitCode {
    match output() {
        Ok(code) => code,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => {
            let _ = writeln!(io::stderr().lock(), "표준 출력 쓰기 실패: {e}");
            ExitCode::FAILURE
        }
    }
}

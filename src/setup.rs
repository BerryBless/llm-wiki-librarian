use clap::Subcommand;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use toml_edit::DocumentMut;

const SUMS: &str = "SHA256SUMS";
const DEFAULT_REPO: &str = "BerryBless/llm-wiki-librarian";
const VIEW_LIMIT: Duration = Duration::from_secs(120);
const DOWNLOAD_LIMIT: Duration = Duration::from_secs(300);
const STATUS_LIMIT: Duration = Duration::from_secs(120);

#[derive(Subcommand)]
pub enum Action {
    #[command(about = "갱신기를 설치하고 자동 실행을 등록합니다")]
    Install {
        #[arg(long, help = "설치할 배포, 경로와 등록 명령만 표시합니다")]
        dry_run: bool,
        #[arg(long, help = "배포판 대신 설치할 wiki-update 실행 파일 경로")]
        updater: Option<PathBuf>,
        #[arg(long, help = "갱신기를 받을 배포 이름(기본값: 최신 배포)")]
        tag: Option<String>,
    },
    #[command(about = "자동 실행 등록을 풀고 갱신기를 제거합니다")]
    Uninstall {
        #[arg(long, help = "제거할 경로와 등록 명령만 표시합니다")]
        dry_run: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Install,
    Uninstall,
}

struct Request {
    mode: Mode,
    dry_run: bool,
    updater: Option<PathBuf>,
    tag: Option<String>,
}

impl From<Action> for Request {
    fn from(action: Action) -> Self {
        match action {
            Action::Install {
                dry_run,
                updater,
                tag,
            } => Request {
                mode: Mode::Install,
                dry_run,
                updater,
                tag,
            },
            Action::Uninstall { dry_run } => Request {
                mode: Mode::Uninstall,
                dry_run,
                updater: None,
                tag: None,
            },
        }
    }
}

enum Failure {
    Advice(String),
    Fault(&'static str),
    Timeout,
}

type Outcome<T> = Result<T, Failure>;

impl From<io::Error> for Failure {
    fn from(e: io::Error) -> Self {
        Failure::Fault(match e.kind() {
            io::ErrorKind::NotFound => "FileNotFoundError",
            io::ErrorKind::PermissionDenied => "PermissionError",
            io::ErrorKind::AlreadyExists => "FileExistsError",
            io::ErrorKind::IsADirectory => "IsADirectoryError",
            io::ErrorKind::NotADirectory => "NotADirectoryError",
            _ => "OSError",
        })
    }
}

impl Failure {
    fn message(self) -> String {
        match self {
            Failure::Advice(text) => text,
            Failure::Fault(kind) => host::generic(kind),
            Failure::Timeout => host::generic("TimeoutExpired"),
        }
    }
}

pub struct Plan {
    binary: PathBuf,
    #[cfg(unix)]
    files: Vec<(PathBuf, &'static str)>,
    register: Vec<Vec<String>>,
    remove: Vec<PathBuf>,
}

enum Source {
    Given(PathBuf),
    Release { repo: String, tag: String },
}

struct Finished {
    success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn gather(stream: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    match stream {
        Some(mut stream) => {
            thread::spawn(move || {
                let mut data = Vec::new();
                let _ = stream.read_to_end(&mut data);
                let _ = sender.send(data);
            });
        }
        None => {
            let _ = sender.send(Vec::new());
        }
    }
    receiver
}

fn call<S: AsRef<OsStr>>(
    program: impl AsRef<OsStr>,
    args: &[S],
    limit: Duration,
) -> Outcome<Finished> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command.spawn()?;
    let stdout = gather(child.stdout.take());
    let stderr = gather(child.stderr.take());
    let deadline = Instant::now() + limit;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Failure::Timeout);
        }
        thread::sleep(Duration::from_millis(20));
    };
    let collect = |receiver: mpsc::Receiver<Vec<u8>>| {
        receiver
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|_| Failure::Timeout)
    };
    Ok(Finished {
        success: status.success(),
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    })
}

fn checked<S: AsRef<OsStr>>(
    program: impl AsRef<OsStr>,
    args: &[S],
    limit: Duration,
) -> Outcome<Finished> {
    let finished = call(program, args, limit)?;
    if !finished.success {
        return Err(Failure::Fault("CalledProcessError"));
    }
    Ok(finished)
}

fn python_strip(text: &str) -> &str {
    text.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}

fn excerpt(bytes: &[u8], limit: usize) -> String {
    python_strip(&String::from_utf8_lossy(bytes))
        .chars()
        .take(limit)
        .collect()
}

fn python_path(path: &Path) -> String {
    let parts: PathBuf = path
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect();
    if parts.as_os_str().is_empty() {
        ".".into()
    } else {
        parts.to_string_lossy().into_owned()
    }
}

fn remove_if_present(path: &Path) -> Outcome<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(parent: &Path) -> Outcome<Scratch> {
        let mut bytes = [0u8; 8];
        getrandom::fill(&mut bytes).map_err(|_| Failure::Fault("OSError"))?;
        let name: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let path = parent.join(format!("tmp{name}"));
        fs::create_dir(&path)?;
        Ok(Scratch(path))
    }

    fn join(&self, name: impl AsRef<Path>) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repository(config: Outcome<PathBuf>) -> Outcome<String> {
    let bytes = match fs::read(config?) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(DEFAULT_REPO.into()),
        Err(e) => return Err(e.into()),
    };
    let doc = std::str::from_utf8(&bytes)
        .ok()
        .and_then(|text| text.parse::<DocumentMut>().ok())
        .ok_or(Failure::Fault("TOMLDecodeError"))?;
    let Some(update) = doc.get("update") else {
        return Ok(DEFAULT_REPO.into());
    };
    let update = update
        .as_table_like()
        .ok_or(Failure::Fault("AttributeError"))?;
    match update.get("repo") {
        None => Ok(DEFAULT_REPO.into()),
        Some(item) => item
            .as_str()
            .map(str::to_owned)
            .ok_or(Failure::Fault("TypeError")),
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

#[derive(Deserialize)]
struct Release {
    #[serde(rename = "tagName")]
    tag_name: String,
    assets: Vec<Asset>,
}

fn release(repo: &str, tag: Option<&str>) -> Outcome<String> {
    let mut args = vec!["release", "view"];
    args.extend(tag.filter(|t| !t.is_empty()));
    args.extend(["--repo", repo, "--json", "tagName,assets"]);
    let view = call("gh", &args, VIEW_LIMIT)?;
    if !view.success {
        return Err(Failure::Advice(format!(
            "배포 정보를 읽지 못했습니다. gh 로그인과 --tag 이름을 확인하십시오. {}",
            excerpt(&view.stderr, 200)
        )));
    }
    let data: Value =
        serde_json::from_slice(&view.stdout).map_err(|_| Failure::Fault("JSONDecodeError"))?;
    let release: Release = serde_json::from_value(data).map_err(|_| Failure::Fault("KeyError"))?;
    if ![host::ASSET, SUMS]
        .iter()
        .all(|name| release.assets.iter().any(|a| a.name == *name))
    {
        return Err(Failure::Advice(
            "이 배포판에는 갱신기 파일이 없습니다. 젠킨스 배포가 끝난 뒤 다시 실행하십시오.".into(),
        ));
    }
    Ok(release.tag_name)
}

fn listed_digests(sums: &str, asset: &str) -> Vec<String> {
    let text = sums.replace("\r\n", "\n").replace('\r', "\n");
    let line = Regex::new(&format!(
        r"(?m)^([a-fA-F0-9]{{64}}) [ *]{}\r?$",
        regex::escape(asset)
    ))
    .expect("escaped asset name");
    line.captures_iter(&text)
        .map(|c| c[1].to_lowercase())
        .collect()
}

fn download(repo: &str, tag: &str, scratch: &Scratch) -> Outcome<PathBuf> {
    let args: [&OsStr; 11] = [
        "release".as_ref(),
        "download".as_ref(),
        tag.as_ref(),
        "--repo".as_ref(),
        repo.as_ref(),
        "--pattern".as_ref(),
        host::ASSET.as_ref(),
        "--pattern".as_ref(),
        SUMS.as_ref(),
        "--dir".as_ref(),
        scratch.0.as_os_str(),
    ];
    checked("gh", &args, DOWNLOAD_LIMIT)?;
    let sums = String::from_utf8(fs::read(scratch.join(SUMS))?)
        .map_err(|_| Failure::Fault("UnicodeDecodeError"))?;
    let binary = scratch.join(host::ASSET);
    let digest = format!("{:x}", Sha256::digest(fs::read(&binary)?));
    let listed = listed_digests(&sums, host::ASSET);
    if listed.len() != 1 || listed[0] != digest {
        return Err(Failure::Advice(
            "SHA256 불일치입니다. 배포 파일과 SHA256SUMS를 다시 확인하십시오.".into(),
        ));
    }
    Ok(binary)
}

fn try_status(binary: &Path) -> Outcome<()> {
    let result = call(binary, &["status"], STATUS_LIMIT)?;
    let event: Option<Value> = serde_json::from_slice(&result.stdout).ok();
    let healthy = matches!(&event, Some(Value::Object(map))
        if map.get("result").and_then(Value::as_str) != Some("error"));
    if !result.success || !healthy {
        return Err(Failure::Advice(format!(
            "받은 갱신기의 status 실행이 실패해 아무것도 바꾸지 않았습니다. {}",
            excerpt(&result.stdout, 300)
        )));
    }
    Ok(())
}

fn stage(source: &Source, scratch: &Scratch, name: &OsStr) -> Outcome<PathBuf> {
    match source {
        Source::Given(path) => {
            let staged = scratch.join(name);
            io::copy(&mut File::open(path)?, &mut File::create(&staged)?)?;
            Ok(staged)
        }
        Source::Release { repo, tag } => download(repo, tag, scratch),
    }
}

fn home() -> Outcome<PathBuf> {
    env::home_dir().ok_or(Failure::Fault("RuntimeError"))
}

fn texts(paths: &[PathBuf]) -> Vec<String> {
    paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect()
}

#[cfg(unix)]
mod host {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    pub const ASSET: &str = "wiki-update-linux-x86_64";
    const SYSTEMCTL_LIMIT: Duration = Duration::from_secs(90);
    const TIMERS: [&str; 2] = ["wiki-update.timer", "wiki-editor.timer"];
    const UNITS: [(&str, &str); 4] = [
        (
            "wiki-update.service",
            include_str!("../deploy/linux/wiki-update.service"),
        ),
        (
            "wiki-update.timer",
            include_str!("../deploy/linux/wiki-update.timer"),
        ),
        (
            "wiki-editor.service",
            include_str!("../deploy/linux/wiki-editor.service"),
        ),
        (
            "wiki-editor.timer",
            include_str!("../deploy/linux/wiki-editor.timer"),
        ),
    ];
    const EDITOR_BUSY: &str = "편집자가 도는 중입니다. 끝난 뒤 다시 실행하십시오";
    const OLD_WIKI: &str =
        "wiki 실행 파일이 아직 옛 판입니다. wiki-update status의 installed를 확인하십시오";

    pub fn generic(_kind: &str) -> String {
        "파일 권한, gh 로그인과 사용자 서비스 관리자 연결을 확인한 뒤 같은 명령을 다시 실행하십시오."
            .into()
    }

    fn config_home(home: &Path) -> PathBuf {
        env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"))
    }

    pub fn config() -> Outcome<PathBuf> {
        Ok(config_home(&home()?).join("wiki-librarian/config.toml"))
    }

    fn wiki(home: &Path) -> PathBuf {
        home.join(".local/bin/wiki")
    }

    fn legacy(home: &Path) -> Vec<PathBuf> {
        [
            ".local/bin/wiki_update.py",
            ".local/bin/wiki-editor.py",
            ".local/bin/wiki_editor_guard.py",
            ".local/share/wiki-editor/editor.md",
            ".local/share/wiki-editor/editor-state.json",
        ]
        .iter()
        .map(|p| home.join(p))
        .collect()
    }

    fn systemctl_args(args: &[&str]) -> Vec<String> {
        args.iter().map(|a| a.to_string()).collect()
    }

    pub fn plan(mode: Mode) -> Outcome<Plan> {
        let home = home()?;
        let units = config_home(&home).join("systemd/user");
        let binary = home.join(".local/bin/wiki-update");
        let files: Vec<(PathBuf, &'static str)> = UNITS
            .iter()
            .map(|(name, content)| (units.join(name), *content))
            .collect();
        let enable = [&["enable", "--now"][..], &TIMERS[..]].concat();
        let disable = [&["disable", "--now"][..], &TIMERS[..]].concat();
        Ok(match mode {
            Mode::Install => Plan {
                register: vec![systemctl_args(&["daemon-reload"]), systemctl_args(&enable)],
                remove: legacy(&home),
                binary,
                files,
            },
            Mode::Uninstall => {
                let mut remove: Vec<PathBuf> = files.iter().map(|(p, _)| p.clone()).collect();
                remove.push(binary.clone());
                remove.extend(legacy(&home));
                Plan {
                    register: vec![systemctl_args(&disable), systemctl_args(&["daemon-reload"])],
                    binary,
                    files,
                    remove,
                }
            }
        })
    }

    #[derive(Serialize)]
    struct Event {
        command: &'static str,
        dry_run: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        paths: Option<Vec<String>>,
        systemctl: Vec<Vec<String>>,
        remove: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        release: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }

    pub fn report(
        plan: &Plan,
        request: &Request,
        release: Option<String>,
        error: Option<String>,
    ) -> String {
        let install = request.mode == Mode::Install;
        let mut paths = vec![plan.binary.clone()];
        paths.extend(plan.files.iter().map(|(p, _)| p.clone()));
        let event = Event {
            command: if install { "install" } else { "uninstall" },
            dry_run: request.dry_run,
            paths: install.then(|| texts(&paths)),
            systemctl: plan.register.clone(),
            remove: texts(&plan.remove),
            release,
            error,
        };
        serde_json::to_string(&event).expect("event serializes")
    }

    fn systemctl(args: &[&str]) -> Outcome<()> {
        let full = [&["--user"][..], args].concat();
        checked("systemctl", &full, SYSTEMCTL_LIMIT).map(|_| ())
    }

    pub fn blocked(mode: Mode) -> Outcome<Option<String>> {
        let editor = call(
            "systemctl",
            &["--user", "is-active", "wiki-editor.service"],
            SYSTEMCTL_LIMIT,
        )?;
        let state =
            String::from_utf8(editor.stdout).map_err(|_| Failure::Fault("UnicodeDecodeError"))?;
        if python_strip(&state) == "activating" {
            return Ok(Some(EDITOR_BUSY.into()));
        }
        if mode == Mode::Install {
            let known = match call(wiki(&home()?), &["editor-run", "--help"], SYSTEMCTL_LIMIT) {
                Ok(probe) => probe.success,
                Err(Failure::Timeout) => return Err(Failure::Timeout),
                Err(_) => false,
            };
            if !known {
                return Ok(Some(OLD_WIKI.into()));
            }
        }
        Ok(None)
    }

    fn write_units(plan: &Plan) -> Outcome<()> {
        for (target, content) in &plan.files {
            let parent = target.parent().ok_or(Failure::Fault("OSError"))?;
            fs::create_dir_all(parent)?;
            let scratch = Scratch::new(parent)?;
            let staged = scratch.join(target.file_name().ok_or(Failure::Fault("OSError"))?);
            fs::write(&staged, content)?;
            fs::set_permissions(&staged, fs::Permissions::from_mode(0o644))?;
            fs::rename(&staged, target)?;
        }
        Ok(())
    }

    pub fn install(plan: &Plan, source: &Source) -> Outcome<()> {
        let updater = &plan.binary;
        let folder = updater.parent().ok_or(Failure::Fault("OSError"))?;
        fs::create_dir_all(folder)?;
        let scratch = Scratch::new(folder)?;
        let staged = stage(
            source,
            &scratch,
            updater.file_name().ok_or(Failure::Fault("OSError"))?,
        )?;
        fs::set_permissions(&staged, fs::Permissions::from_mode(0o755))?;
        try_status(&staged)?;
        let previous = scratch.join("previous");
        if updater.exists() {
            fs::hard_link(updater, &previous)?;
        }
        let placed = (|| -> Outcome<()> {
            fs::rename(&staged, updater)?;
            write_units(plan)?;
            systemctl(&["daemon-reload"])?;
            systemctl(&[&["enable", "--now"][..], &TIMERS[..]].concat())
        })();
        if let Err(failure) = placed {
            if previous.exists() {
                fs::rename(&previous, updater)?;
            } else {
                remove_if_present(updater)?;
            }
            return Err(failure);
        }
        drop(scratch);
        plan.remove.iter().try_for_each(|p| remove_if_present(p))
    }

    pub fn uninstall(plan: &Plan) -> Outcome<()> {
        let installed: Vec<&str> = TIMERS
            .iter()
            .copied()
            .filter(|timer| {
                plan.files
                    .iter()
                    .any(|(p, _)| p.ends_with(timer) && p.exists())
            })
            .collect();
        if !installed.is_empty() {
            systemctl(&[&["disable", "--now"][..], &installed[..]].concat())?;
        }
        plan.remove.iter().try_for_each(|p| remove_if_present(p))?;
        systemctl(&["daemon-reload"])
    }
}

#[cfg(windows)]
mod host {
    use super::*;

    pub const ASSET: &str = "wiki-update-windows-x86_64.exe";
    const TASK_NAME: &str = "WikiLibrarianUpdate";
    const SCHTASKS_LIMIT: Duration = Duration::from_secs(120);

    pub fn generic(kind: &str) -> String {
        format!(
            "{kind}: 파일 권한, gh 로그인과 예약 작업 권한을 확인한 뒤 같은 명령을 다시 실행하십시오."
        )
    }

    pub fn config() -> Outcome<PathBuf> {
        let base = env::var_os("APPDATA").ok_or(Failure::Fault("KeyError"))?;
        Ok(PathBuf::from(base)
            .join("wiki-librarian")
            .join("config.toml"))
    }

    fn old(binary: &Path) -> PathBuf {
        binary.with_file_name("wiki-update.exe.old")
    }

    pub fn command_line(args: &[&str]) -> String {
        let mut line = String::new();
        for arg in args {
            if !line.is_empty() {
                line.push(' ');
            }
            let quote = arg.is_empty() || arg.contains([' ', '\t']);
            if quote {
                line.push('"');
            }
            let mut slashes = 0;
            for c in arg.chars() {
                match c {
                    '\\' => slashes += 1,
                    '"' => {
                        line.push_str(&"\\".repeat(slashes * 2 + 1));
                        line.push('"');
                        slashes = 0;
                    }
                    _ => {
                        line.push_str(&"\\".repeat(slashes));
                        line.push(c);
                        slashes = 0;
                    }
                }
            }
            line.push_str(&"\\".repeat(if quote { slashes * 2 } else { slashes }));
            if quote {
                line.push('"');
            }
        }
        line
    }

    pub fn plan(mode: Mode) -> Outcome<Plan> {
        let bin = home()?.join(".local").join("bin");
        let binary = bin.join("wiki-update.exe");
        let legacy = vec![bin.join("wiki-update.py"), bin.join("wiki_update.py")];
        let command: Vec<String> = match mode {
            Mode::Install => {
                let run = command_line(&[&binary.to_string_lossy(), "update"]);
                [
                    "schtasks", "/Create", "/TN", TASK_NAME, "/SC", "MINUTE", "/MO", "5", "/IT",
                    "/TR", &run, "/F",
                ]
                .map(str::to_owned)
                .to_vec()
            }
            Mode::Uninstall => ["schtasks", "/Delete", "/TN", TASK_NAME, "/F"]
                .map(str::to_owned)
                .to_vec(),
        };
        let remove = match mode {
            Mode::Install => legacy,
            Mode::Uninstall => [vec![binary.clone(), old(&binary)], legacy].concat(),
        };
        Ok(Plan {
            binary,
            register: vec![command],
            remove,
        })
    }

    #[derive(Serialize)]
    struct Event {
        command: Vec<String>,
        paths: Vec<String>,
        remove: Vec<String>,
        dry_run: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        release: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
    }

    pub fn report(
        plan: &Plan,
        request: &Request,
        release: Option<String>,
        error: Option<String>,
    ) -> String {
        let event = Event {
            command: plan.register[0].clone(),
            paths: texts(std::slice::from_ref(&plan.binary)),
            remove: texts(&plan.remove),
            dry_run: request.dry_run,
            release,
            error,
        };
        serde_json::to_string(&event).expect("event serializes")
    }

    pub fn blocked(_mode: Mode) -> Outcome<Option<String>> {
        Ok(None)
    }

    fn schtasks(plan: &Plan) -> Outcome<()> {
        let command = &plan.register[0];
        checked(&command[0], &command[1..], SCHTASKS_LIMIT).map(|_| ())
    }

    pub fn install(plan: &Plan, source: &Source) -> Outcome<()> {
        let exe = &plan.binary;
        let old = old(exe);
        let folder = exe.parent().ok_or(Failure::Fault("OSError"))?;
        fs::create_dir_all(folder)?;
        let scratch = Scratch::new(folder)?;
        let staged = stage(
            source,
            &scratch,
            exe.file_name().ok_or(Failure::Fault("OSError"))?,
        )?;
        try_status(&staged)?;
        match fs::remove_file(&old) {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                return Err(Failure::Advice(
                    "이전 갱신기 파일이 실행 중입니다. 잠시 뒤 다시 실행하십시오.".into(),
                ));
            }
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        let moved = exe.exists();
        if moved {
            fs::rename(exe, &old)?;
        }
        let placed = (|| -> Outcome<()> {
            fs::rename(&staged, exe)?;
            schtasks(plan)
        })();
        if let Err(failure) = placed {
            if moved {
                fs::rename(&old, exe)?;
            } else {
                remove_if_present(exe)?;
            }
            return Err(failure);
        }
        drop(scratch);
        plan.remove.iter().try_for_each(|p| remove_if_present(p))
    }

    pub fn uninstall(plan: &Plan) -> Outcome<()> {
        schtasks(plan)?;
        plan.remove.iter().try_for_each(|p| remove_if_present(p))
    }
}

fn proceed(plan: &Plan, request: &Request, release: &mut Option<String>) -> Outcome<()> {
    if let Some(reason) = host::blocked(request.mode)? {
        return Err(Failure::Advice(reason));
    }
    match request.mode {
        Mode::Install => {
            let source = match &request.updater {
                Some(path) => Source::Given(path.clone()),
                None => {
                    let repo = repository(host::config())?;
                    let tag = self::release(&repo, request.tag.as_deref())?;
                    Source::Release { repo, tag }
                }
            };
            *release = Some(match &source {
                Source::Given(path) => python_path(path),
                Source::Release { tag, .. } => tag.clone(),
            });
            if !request.dry_run {
                host::install(plan, &source)?;
            }
        }
        Mode::Uninstall => {
            if !request.dry_run {
                host::uninstall(plan)?;
            }
        }
    }
    Ok(())
}

pub fn run(action: Action) -> (String, ExitCode) {
    let request = &Request::from(action);
    let plan = match host::plan(request.mode) {
        Ok(plan) => plan,
        Err(failure) => {
            let line = serde_json::json!({ "error": failure.message() }).to_string();
            return (line, ExitCode::FAILURE);
        }
    };
    let mut release = None;
    let error = proceed(&plan, request, &mut release)
        .err()
        .map(Failure::message);
    let code = if error.is_some() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    };
    (host::report(&plan, request, release, error), code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums_line_must_name_the_asset_once() {
        let digest = "A".repeat(64);
        let sums = format!(
            "{digest}  {asset}\r\n{other}  {asset}.sig\n",
            asset = host::ASSET,
            other = "b".repeat(64)
        );
        assert_eq!(listed_digests(&sums, host::ASSET), vec!["a".repeat(64)]);
        let binary_mode = format!("{digest} *{}\n", host::ASSET);
        assert_eq!(listed_digests(&binary_mode, host::ASSET).len(), 1);
        let doubled = format!("{sums}{digest}  {}\n", host::ASSET);
        assert_eq!(listed_digests(&doubled, host::ASSET).len(), 2);
    }

    #[cfg(windows)]
    #[test]
    fn task_line_quotes_like_list2cmdline() {
        assert_eq!(
            host::command_line(&[r"C:\Users\kim\.local\bin\wiki-update.exe", "update"]),
            r"C:\Users\kim\.local\bin\wiki-update.exe update"
        );
        assert_eq!(
            host::command_line(&[r"C:\Users\kim lee\.local\bin\wiki-update.exe", "update"]),
            r#""C:\Users\kim lee\.local\bin\wiki-update.exe" update"#
        );
        assert_eq!(host::command_line(&[r"a b\", ""]), r#""a b\\" """#);
    }
}

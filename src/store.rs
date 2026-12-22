use super::*;
use std::path::Component;

pub const KEYS: [&str; 5] = [
    "remote",
    "link_template",
    "max_bytes",
    "max_per_memo",
    "timeout_secs",
];

#[derive(Clone)]
pub struct Settings {
    pub remote: String,
    pub link_template: Option<String>,
    pub max_bytes: u64,
    pub max_per_memo: usize,
    pub timeout_secs: u64,
}

pub fn settings(doc: &DocumentMut, backup: &str) -> Result<Option<Settings>> {
    let t = settings::table(doc.as_table(), "store", &KEYS)?;
    let link_template = settings::string(t, "link_template")?;
    if let Some(link) = &link_template {
        ensure!(
            link.contains("{id}") && !link.chars().any(char::is_whitespace),
            "store.link_template에는 {{id}}가 든 공백 없는 주소를 적으십시오"
        );
    }
    let max_bytes = settings::number(t, "max_bytes", 1)?.unwrap_or(1 << 30) as u64;
    let max_per_memo = settings::number(t, "max_per_memo", 1)?.unwrap_or(5);
    let timeout_secs = settings::number(t, "timeout_secs", 1)?.unwrap_or(600) as u64;
    let Some(remote) = settings::string(t, "remote")? else {
        return Ok(None);
    };
    let remote = remote_path(&remote).context(
        "store.remote에는 원격이름:전용폴더 꼴이나 상위 이동이 없는 절대 경로를 적으십시오",
    )?;
    let backup = normalized(backup.trim());
    ensure!(
        backup.is_empty() || !nested(&remote, &backup),
        "store.remote가 backup.remote와 같거나 한쪽이 다른 쪽의 아래입니다. 백업은 자기 폴더 아래를 rclone purge로 지우므로 다른 전용 폴더를 적으십시오"
    );
    Ok(Some(Settings {
        remote,
        link_template,
        max_bytes,
        max_per_memo,
        timeout_secs,
    }))
}

fn normalized(raw: &str) -> String {
    let text = if cfg!(windows) && Path::new(raw).is_absolute() {
        raw.replace('\\', "/")
    } else {
        raw.to_owned()
    };
    text.trim_end_matches('/').to_owned()
}

fn remote_path(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let path = Path::new(raw);
    if path.is_absolute() {
        let text = normalized(raw);
        return (!path.components().any(|c| c == Component::ParentDir)
            && path.parent().is_some()
            && Path::new(&text).is_absolute())
        .then_some(text);
    }
    let (name, folder) = raw.split_once(':')?;
    let folder = folder.trim_end_matches('/');
    (!name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '-' | '_'))
        && !folder.is_empty()
        && folder.split('/').all(valid_name))
    .then(|| format!("{name}:{folder}"))
}

fn nested(a: &str, b: &str) -> bool {
    let (a, b) = if cfg!(windows) {
        (a.to_lowercase(), b.to_lowercase())
    } else {
        (a.to_owned(), b.to_owned())
    };
    a == b || a.starts_with(&format!("{b}/")) || b.starts_with(&format!("{a}/"))
}

pub fn large(path: &Path, bytes: u64, max_file_bytes: u64) -> bool {
    attachments::video(path) || bytes > max_file_bytes
}

pub fn digest(path: &Path) -> Result<(String, u64)> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let bytes = io::copy(&mut fs::File::open(path)?, &mut hash)?;
    Ok((format!("{:x}", hash.finalize()), bytes))
}

pub fn location(remote: &str, sha256: &str, name: &str) -> String {
    let ext = Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .filter(|e| !e.is_empty())
        .map_or(String::new(), |e| format!(".{e}"));
    format!("{remote}/sha256/{}/{sha256}{ext}", &sha256[..2])
}

struct Run {
    ok: bool,
    code: Option<i32>,
    stdout: Vec<u8>,
    last: String,
}

fn not_ready(reason: impl std::fmt::Display) -> anyhow::Error {
    problem(
        format!("보관소에 접속할 준비가 안 됐습니다: {reason}."),
        Fix::StoreReady,
    )
}

fn last_line(stderr: &[u8], code: Option<i32>) -> String {
    static STAMP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d{4}/\d{2}/\d{2} \d{2}:\d{2}:\d{2} ").unwrap());
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(|l| STAMP.replace(l, "").into_owned());
    match line {
        Some(line) if sensitive(&line).is_some() => "rclone 오류(내용 가림)".into(),
        Some(line) => line,
        None => format!(
            "rclone 종료 코드 {}",
            code.map_or("없음".into(), |c| c.to_string())
        ),
    }
}

fn rclone(args: &[&std::ffi::OsStr], timeout: std::time::Duration) -> Result<Run> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let mut child = match Command::new("rclone")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(not_ready("rclone 없음")),
        Err(e) => return Err(e.into()),
    };
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        out.read_to_end(&mut bytes).map(|_| bytes)
    });
    let errors = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        err.read_to_end(&mut bytes).map(|_| bytes)
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(30));
    };
    let stdout = reader
        .join()
        .map_err(|_| anyhow::anyhow!("rclone 출력 읽기 실패"))??;
    let stderr = errors
        .join()
        .map_err(|_| anyhow::anyhow!("rclone 오류 출력 읽기 실패"))??;
    Ok(match status {
        Some(status) => Run {
            ok: status.success(),
            code: status.code(),
            last: last_line(&stderr, status.code()),
            stdout,
        },
        None => Run {
            ok: false,
            code: None,
            last: format!("제한 시간 {}초 초과", timeout.as_secs()),
            stdout,
        },
    })
}

impl Settings {
    fn timeout(&self) -> std::time::Duration {
        std::time::Duration::from_secs(self.timeout_secs)
    }

    fn remote_name(&self) -> Option<&str> {
        if Path::new(&self.remote).is_absolute() {
            None
        } else {
            self.remote.split_once(':').map(|(name, _)| name)
        }
    }
}

fn supported(version: &str) -> bool {
    let mut parts = version
        .split(['.', '-'])
        .map(|p| p.parse::<u32>().unwrap_or(0));
    let major = parts.next().unwrap_or(0);
    let minor = parts.next().unwrap_or(0);
    (major, minor) >= (1, 60)
}

pub fn version(s: &Settings) -> Result<String> {
    let run = rclone(&["version".as_ref()], s.timeout())?;
    ensure!(
        run.ok,
        not_ready(format!("rclone version 실패 ({})", run.last))
    );
    String::from_utf8_lossy(&run.stdout)
        .lines()
        .next()
        .and_then(|l| l.trim().strip_prefix("rclone v"))
        .map(str::to_owned)
        .ok_or_else(|| not_ready("rclone 판을 읽을 수 없음"))
}

pub fn ready(s: &Settings) -> Result<String> {
    let version = version(s)?;
    ensure!(
        supported(&version),
        not_ready(format!("판 {version}는 1.60보다 낮음"))
    );
    if let Some(name) = s.remote_name() {
        let run = rclone(&["listremotes".as_ref()], s.timeout())?;
        ensure!(
            run.ok,
            not_ready(format!("rclone listremotes 실패 ({})", run.last))
        );
        ensure!(
            String::from_utf8_lossy(&run.stdout)
                .lines()
                .any(|l| l.trim() == format!("{name}:")),
            not_ready(format!("원격 {name}이 rclone 설정에 없음"))
        );
    }
    Ok(version)
}

pub struct Found {
    pub bytes: u64,
    pub id: Option<String>,
}

pub fn stat(s: &Settings, location: &str) -> Result<Option<Found>> {
    let run = rclone(
        &["lsjson".as_ref(), "--stat".as_ref(), location.as_ref()],
        s.timeout(),
    )?;
    if !run.ok {
        ensure!(matches!(run.code, Some(3 | 4)), "{}", run.last);
        return Ok(None);
    }
    let item: Value =
        serde_json::from_slice(&run.stdout).context("rclone lsjson 응답 형식 오류")?;
    ensure!(item["IsDir"] != true, "보관 위치가 폴더입니다: {location}");
    Ok(Some(Found {
        bytes: item["Size"]
            .as_u64()
            .context("rclone lsjson 응답에 크기가 없습니다")?,
        id: item["ID"]
            .as_str()
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
    }))
}

pub fn copy(s: &Settings, source: &Path, location: &str) -> Result<()> {
    let source = std::path::absolute(source)?;
    let run = rclone(
        &[
            "copyto".as_ref(),
            "--immutable".as_ref(),
            "--retries".as_ref(),
            "1".as_ref(),
            "--low-level-retries".as_ref(),
            "1".as_ref(),
            source.as_os_str(),
            location.as_ref(),
        ],
        s.timeout(),
    )?;
    ensure!(run.ok, "{}", run.last);
    Ok(())
}

pub struct Planned {
    pub name: String,
    path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
    pub location: String,
    link: Option<String>,
    reused: bool,
    id: Option<String>,
}

pub fn refuse(s: &Settings, large: &[attachments::Large], visibility: Option<&str>) -> Result<()> {
    let Some(first) = large.first() else {
        return Ok(());
    };
    if visibility == Some("private") {
        return Err(problem(
            format!(
                "비공개 메모의 큰 파일은 보관소로 보내지 않습니다. 보관소는 외부({})입니다.",
                s.remote
            ),
            Fix::StorePrivate,
        ));
    }
    if visibility != Some("public") {
        return Err(problem(
            format!(
                "보관소로 보낼 첨부 {}에는 --public이 필요합니다.",
                first.name
            ),
            Fix::StorePublic,
        ));
    }
    if let Some(big) = large.iter().find(|l| l.bytes > s.max_bytes) {
        return Err(problem(
            format!(
                "첨부 {}이 {}바이트로 보관소 한도 {}바이트를 넘습니다.",
                big.name, big.bytes, s.max_bytes
            ),
            Fix::StoreSize,
        ));
    }
    if large.len() > s.max_per_memo {
        return Err(problem(
            format!(
                "보관소로 갈 첨부가 {}개로 한도 {}개를 넘습니다.",
                large.len(),
                s.max_per_memo
            ),
            Fix::StoreCount,
        ));
    }
    Ok(())
}

pub fn plan(c: &Config, s: &Settings, large: &[attachments::Large]) -> Result<Vec<Planned>> {
    let known = index(c).unwrap_or_default();
    large
        .iter()
        .map(|l| {
            let (sha256, bytes) = digest(&l.path)?;
            Ok(Planned {
                name: l.name.clone(),
                path: l.path.clone(),
                bytes,
                location: location(&s.remote, &sha256, &l.name),
                link: s
                    .link_template
                    .as_ref()
                    .map(|t| t.replace("{id}", &"x".repeat(44))),
                reused: known.contains_key(&sha256),
                id: None,
                sha256,
            })
        })
        .collect()
}

fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

pub fn header(planned: &[Planned]) -> serde_yaml::Value {
    use serde_yaml::{Mapping, Value as Yaml};
    Yaml::Sequence(
        planned
            .iter()
            .map(|p| {
                let mut m = Mapping::new();
                m.insert("이름".into(), p.name.clone().into());
                m.insert("크기".into(), p.bytes.into());
                m.insert("sha256".into(), p.sha256.clone().into());
                m.insert("위치".into(), p.location.clone().into());
                if let Some(link) = &p.link {
                    m.insert("링크".into(), link.clone().into());
                }
                Yaml::Mapping(m)
            })
            .collect(),
    )
}

pub fn lines(planned: &[Planned]) -> String {
    planned
        .iter()
        .map(|p| {
            let label = p.name.replace('[', "\\[").replace(']', "\\]");
            let label = match &p.link {
                Some(link) => format!("[{label}]({link})"),
                None => label,
            };
            format!(
                "\n\n보관 · {label} · {}바이트 · `{}`",
                grouped(p.bytes),
                p.location
            )
        })
        .collect()
}

pub fn prepare(c: &Config, s: &Settings) -> Result<String> {
    let version = ready(s)?;
    if approved(c, s)?.is_none() {
        return Err(problem(
            format!(
                "보관소 {}로의 전송을 사용자가 승인하지 않았습니다.",
                s.remote
            ),
            Fix::StoreApproval,
        ));
    }
    Ok(version)
}

fn mismatch(p: &Planned, found: u64) -> anyhow::Error {
    problem(
        format!(
            "보관소의 {}가 보낸 파일과 다릅니다(크기 {found} ≠ {}). 메모는 만들지 않았습니다.",
            p.location, p.bytes
        ),
        Fix::StoreMismatch,
    )
}

fn put(s: &Settings, p: &Planned) -> Result<(bool, Option<String>)> {
    match stat(s, &p.location)? {
        Some(found) if found.bytes == p.bytes => return Ok((true, found.id)),
        Some(found) => return Err(mismatch(p, found.bytes)),
        None => copy(s, &p.path, &p.location)?,
    }
    match stat(s, &p.location)? {
        Some(found) if found.bytes == p.bytes => Ok((false, found.id)),
        Some(found) => Err(mismatch(p, found.bytes)),
        None => bail!("보낸 뒤 보관소에서 파일을 찾을 수 없습니다"),
    }
}

pub struct Sent {
    records: Vec<Record>,
    pub warning: Option<String>,
}

pub fn send(c: &Config, s: &Settings, version: &str, planned: &mut [Planned]) -> Result<Sent> {
    let mut records: Vec<Record> = vec![];
    let mut uploaded = 0;
    for i in 0..planned.len() {
        let started = std::time::Instant::now();
        let earlier = planned[..i]
            .iter()
            .find(|p| p.sha256 == planned[i].sha256)
            .map(|p| p.id.clone());
        let outcome = match earlier {
            Some(id) => Ok((true, id)),
            None => put(s, &planned[i]),
        };
        let p = &mut planned[i];
        let mut record = Record {
            name: p.name.clone(),
            sha256: p.sha256.clone(),
            bytes: p.bytes,
            location: p.location.clone(),
            id: None,
            result: "failed",
            seconds: started.elapsed().as_secs_f64(),
            error: None,
        };
        match outcome {
            Ok((reused, id)) => {
                uploaded += usize::from(!reused);
                p.reused = reused;
                p.link = id
                    .as_ref()
                    .and_then(|id| s.link_template.as_ref().map(|t| t.replace("{id}", id)));
                p.id = id.clone();
                record.id = id;
                record.result = if reused { "reused" } else { "sent" };
                records.push(record);
            }
            Err(e) => {
                record.error = Some(e.to_string());
                records.push(record);
                if let Err(logged) = log(&folder(c), version, &records) {
                    eprintln!("보관소 전송 기록 실패: {logged}");
                }
                if remedy::issue(&e) {
                    return Err(e);
                }
                return Err(problem(
                    format!(
                        "첨부 {}을 보관소로 보내지 못했습니다: {e}. 메모는 만들지 않았습니다. 이미 올라간 파일 {uploaded}개는 보관소에 남아 있고 다시 실행하면 재사용됩니다.",
                        p.name
                    ),
                    Fix::StoreSend,
                ));
            }
        }
    }
    let warning = log(&folder(c), version, &records)
        .err()
        .map(|e| format!("보관소 전송 기록 실패: {e}"));
    Ok(Sent { records, warning })
}

pub fn finish(c: &Config, sent: &Sent) -> Option<String> {
    remember(&folder(c), &sent.records)
        .err()
        .map(|e| format!("색인 기록 실패: {e}"))
}

pub fn stored(planned: &[Planned], dry: bool) -> Value {
    planned
        .iter()
        .map(|p| {
            let mut item = json!({"name":p.name,"bytes":p.bytes,"sha256":p.sha256,"location":p.location,"reused":p.reused});
            if dry {
                item["sent"] = json!(false);
            } else if let Some(link) = &p.link {
                item["link"] = json!(link);
            }
            item
        })
        .collect()
}

pub fn malformed(c: &Config, stored: &serde_yaml::Value) -> Option<&'static str> {
    let Some(items) = stored.as_sequence().filter(|s| !s.is_empty()) else {
        return Some("보관");
    };
    for item in items {
        let Some(map) = item.as_mapping() else {
            return Some("보관");
        };
        if map.keys().any(|k| {
            !matches!(
                k.as_str(),
                Some("이름" | "크기" | "sha256" | "위치" | "링크")
            )
        }) {
            return Some("보관");
        }
        let text = |key: &str| map.get(key).and_then(serde_yaml::Value::as_str);
        let Some(name) = text("이름").filter(|n| !n.trim().is_empty()) else {
            return Some("이름");
        };
        if map
            .get("크기")
            .and_then(serde_yaml::Value::as_u64)
            .is_none()
        {
            return Some("크기");
        }
        let Some(sha) = text("sha256").filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        }) else {
            return Some("sha256");
        };
        let prefix = text("위치").and_then(|at| at.strip_suffix(&location("", sha, name)));
        if !prefix.is_some_and(|p| !p.is_empty() && c.store.as_ref().is_none_or(|s| s.remote == p))
        {
            return Some("위치");
        }
        if map.contains_key("링크")
            && !text("링크").is_some_and(|l| !l.is_empty() && !l.chars().any(char::is_whitespace))
        {
            return Some("링크");
        }
    }
    None
}

#[derive(clap::Subcommand)]
pub enum Action {
    #[command(about = "보관소 설정, rclone 판, 승인 여부와 색인 건수를 보여 줍니다")]
    Status,
    #[command(about = "보관소로의 전송을 승인하거나 거둡니다. 사용자가 터미널에서 직접 실행합니다")]
    Approve {
        #[arg(long)]
        revoke: bool,
    },
}

#[derive(Serialize, Deserialize, Default)]
struct Approvals {
    #[serde(default)]
    approvals: Vec<Approval>,
}

#[derive(Serialize, Deserialize, Clone)]
struct Approval {
    kind: String,
    destination: String,
    approved_at: String,
    host: String,
}

#[derive(Serialize, Deserialize, Clone)]
struct Entry {
    bytes: u64,
    location: String,
    #[serde(default)]
    id: Option<String>,
    first_stored: String,
    names: Vec<String>,
}

fn folder(c: &Config) -> PathBuf {
    c.state.join("store")
}

fn read<T: serde::de::DeserializeOwned + Default>(path: &Path) -> Result<T> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)
            .with_context(|| format!("{} 형식 오류", path.display()))?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

fn approvals(c: &Config) -> Result<Approvals> {
    read(&folder(c).join("approval.json"))
}

type Index = std::collections::BTreeMap<String, Entry>;

fn index(c: &Config) -> Result<Index> {
    read_index(&folder(c))
}

fn read_index(dir: &Path) -> Result<Index> {
    read(&dir.join("index.json"))
}

pub struct Record {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
    pub location: String,
    pub id: Option<String>,
    pub result: &'static str,
    pub seconds: f64,
    pub error: Option<String>,
}

fn log(dir: &Path, version: &str, records: &[Record]) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(dir)?;
    let mut lines = String::new();
    let time = kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    for r in records {
        lines.push_str(&json!({"time":time,"name":r.name,"sha256":r.sha256,"bytes":r.bytes,"location":r.location,"result":r.result,"error":r.error,"rclone":version,"seconds":r.seconds,"attempts":1}).to_string());
        lines.push('\n');
    }
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("log.jsonl"))?
        .write_all(lines.as_bytes())?;
    Ok(())
}

fn remember(dir: &Path, records: &[Record]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut entries = read_index(dir).unwrap_or_default();
    let time = kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    for r in records.iter().filter(|r| r.result != "failed") {
        let entry = entries.entry(r.sha256.clone()).or_insert_with(|| Entry {
            bytes: r.bytes,
            location: r.location.clone(),
            id: None,
            first_stored: time.clone(),
            names: vec![],
        });
        if entry.id.is_none() {
            entry.id = r.id.clone();
        }
        if !entry.names.contains(&r.name) {
            entry.names.push(r.name.clone());
        }
    }
    storage::write_json(&dir.join("index.json"), &entries)
}

fn approved(c: &Config, s: &Settings) -> Result<Option<Approval>> {
    approved_in(&folder(c), s, &service::host()?)
}

fn approved_in(dir: &Path, s: &Settings, host: &str) -> Result<Option<Approval>> {
    Ok(read::<Approvals>(&dir.join("approval.json"))?
        .approvals
        .into_iter()
        .find(|a| a.kind == "memo" && a.destination == s.remote && a.host == host))
}

fn grant(
    dir: &Path,
    s: &Settings,
    host: &str,
    input: &mut impl io::BufRead,
    out: &mut impl Write,
) -> Result<Option<Approval>> {
    let path = dir.join("approval.json");
    let mut all: Approvals = read(&path)?;
    if !confirm(s, host, input, out)? {
        return Ok(None);
    }
    all.approvals.retain(|a| a.kind != "memo");
    let approval = Approval {
        kind: "memo".into(),
        destination: s.remote.clone(),
        approved_at: kst().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        host: host.into(),
    };
    all.approvals.push(approval.clone());
    fs::create_dir_all(dir)?;
    storage::write_json(&path, &all)?;
    Ok(Some(approval))
}

pub fn command(c: &Config, action: Action) -> Result<Value> {
    match action {
        Action::Status => status(c),
        Action::Approve { revoke } => approve(c, revoke),
    }
}

fn confirm(
    s: &Settings,
    host: &str,
    input: &mut impl io::BufRead,
    out: &mut impl Write,
) -> Result<bool> {
    write!(
        out,
        "보관소 전송 승인\n목적지: {}\n범위: 이 기기({host})의 wiki memo가 메모 한 건에 최대 {}개, 파일당 {}바이트까지 큰 첨부와 동영상을 이 목적지로 보냅니다.\n끝나는 때: store.remote가 바뀌거나 wiki store approve --revoke를 실행할 때\n{}\n승인하려면 y를 입력하십시오: ",
        s.remote,
        s.max_per_memo,
        s.max_bytes,
        attachments::PRIVACY_RULE
    )?;
    out.flush()?;
    let mut line = String::new();
    input.read_line(&mut line)?;
    Ok(matches!(line.trim(), "y" | "Y"))
}

fn approve(c: &Config, revoke: bool) -> Result<Value> {
    use std::io::IsTerminal;
    let s = c.store.as_ref().ok_or_else(|| {
        problem(
            "보관소 꺼짐: 설정에 [store] remote가 없어 승인할 목적지가 없습니다.",
            Fix::Store,
        )
    })?;
    if revoke {
        let path = folder(c).join("approval.json");
        let mut all = approvals(c)?;
        let before = all.approvals.len();
        all.approvals.retain(|a| a.kind != "memo");
        let revoked = before - all.approvals.len();
        if revoked > 0 {
            storage::write_json(&path, &all)?;
        }
        return Ok(json!({"revoked":revoked,"destination":s.remote}));
    }
    ensure!(
        io::stdin().is_terminal(),
        problem(
            "wiki store approve는 사용자가 터미널에서 직접 실행하는 명령입니다. 표준 입력이 터미널이 아니어서 거부합니다.",
            Fix::StoreApproval
        )
    );
    let host = service::host()?;
    let Some(approval) = grant(
        &folder(c),
        s,
        &host,
        &mut io::stdin().lock(),
        &mut io::stderr(),
    )?
    else {
        return Ok(json!({"approved":false,"destination":s.remote}));
    };
    Ok(
        json!({"approved":true,"destination":approval.destination,"approved_at":approval.approved_at,"host":approval.host}),
    )
}

fn status(c: &Config) -> Result<Value> {
    let Some(s) = &c.store else {
        return Ok(
            json!({"store":"꺼짐","message":"보관소 꺼짐: 설정에 [store] remote가 없어 큰 첨부와 동영상은 지금처럼 거부됩니다."}),
        );
    };
    let version = version(s);
    let ready = version
        .as_ref()
        .map_err(|e| e.to_string())
        .and_then(|_| ready(s).map(|_| ()).map_err(|e| e.to_string()));
    let approval = approved(c, s);
    let index = index(c);
    Ok(json!({
        "store": "켜짐",
        "remote": s.remote,
        "remote_kind": if s.remote_name().is_some() {"rclone"} else {"local"},
        "link_template": s.link_template,
        "max_bytes": s.max_bytes,
        "max_per_memo": s.max_per_memo,
        "timeout_secs": s.timeout_secs,
        "rclone": {
            "version": version.as_ref().ok(),
            "ready": ready.is_ok(),
            "problem": ready.err(),
        },
        "approved": approval.as_ref().is_ok_and(Option::is_some),
        "approval": approval.as_ref().ok().and_then(Option::as_ref).map(|a| json!({"destination":a.destination,"approved_at":a.approved_at,"host":a.host})),
        "approval_problem": approval.err().map(|e| e.to_string()),
        "indexed": index.as_ref().ok().map(|i| i.len()),
        "index_problem": index.err().map(|e| e.to_string()),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str, backup: &str) -> Result<Option<Settings>> {
        let doc = text.parse::<DocumentMut>().unwrap();
        settings::validate(&doc)?;
        settings(&doc, backup)
    }

    fn absolute(tail: &str) -> String {
        if cfg!(windows) {
            format!("C:/work/{tail}")
        } else {
            format!("/work/{tail}")
        }
    }

    #[test]
    fn store_settings_accept_valid_and_default_limits() {
        let s = parse("[store]\nremote = \"gdrive:wiki-librarian-store/\"\n", "")
            .unwrap()
            .unwrap();
        assert_eq!(s.remote, "gdrive:wiki-librarian-store");
        assert_eq!(
            (s.max_bytes, s.max_per_memo, s.timeout_secs),
            (1 << 30, 5, 600)
        );
        assert!(s.link_template.is_none());
        let local = absolute("store");
        let s = parse(
            &format!(
                "[store]\nremote = {local:?}\nlink_template = \"https://drive.google.com/file/d/{{id}}/view\"\nmax_bytes = 10\nmax_per_memo = 2\ntimeout_secs = 3\n"
            ),
            "",
        )
        .unwrap()
        .unwrap();
        assert_eq!(s.remote, local);
        assert_eq!((s.max_bytes, s.max_per_memo, s.timeout_secs), (10, 2, 3));
        assert!(parse("[store]\nmax_bytes = 10\n", "").unwrap().is_none());
        assert!(parse("wiki_dir = \"x\"\n", "").unwrap().is_none());
    }

    #[test]
    fn store_settings_reject_unknown_and_bad_values() {
        let unknown = parse("[store]\nremote = \"gdrive:a\"\nfolder = \"b\"\n", "");
        assert!(unknown.err().unwrap().to_string().contains("store.folder"));
        for remote in [
            "gdrive:",
            "gdrive",
            ":folder",
            "g drive:folder",
            "gdrive:a/../b",
            "gdrive:a//b",
            "relative/folder",
        ] {
            let text = format!("[store]\nremote = {remote:?}\n");
            assert!(parse(&text, "").is_err(), "{remote}");
        }
        let parent = absolute("a/../b");
        assert!(parse(&format!("[store]\nremote = {parent:?}\n"), "").is_err());
        for bad in [
            "link_template = \"https://x/view\"",
            "max_bytes = 0",
            "max_per_memo = 0",
            "timeout_secs = -1",
        ] {
            let text = format!("[store]\nremote = \"gdrive:a\"\n{bad}\n");
            assert!(parse(&text, "").is_err(), "{bad}");
        }
    }

    #[test]
    fn store_settings_reject_overlap_with_backup() {
        let text = "[store]\nremote = \"gdrive:wiki/store\"\n";
        for backup in ["gdrive:wiki/store", "gdrive:wiki", "gdrive:wiki/store/old/"] {
            assert!(parse(text, backup).is_err(), "{backup}");
        }
        for backup in [
            "gdrive:wiki-backup",
            "gdrive:wiki/stores",
            "other:wiki/store",
        ] {
            assert!(parse(text, backup).unwrap().is_some(), "{backup}");
        }
        let local = absolute("store");
        let text = format!("[store]\nremote = {local:?}\n");
        assert!(parse(&text, &absolute("")).is_err());
        assert!(parse(&text, &absolute("backup")).unwrap().is_some());
    }

    fn scratch() -> PathBuf {
        let dir = env::temp_dir().join(format!("wl-store-unit-{}", model::nonce().unwrap()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn digest_and_location_follow_the_path_rule() {
        let dir = scratch();
        let file = dir.join("Big.PNG");
        fs::write(&file, "abc").unwrap();
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(digest(&file).unwrap(), (sha.to_owned(), 3));
        assert_eq!(
            location("gdrive:store", sha, "Big.PNG"),
            format!("gdrive:store/sha256/ba/{sha}.png")
        );
        assert_eq!(
            location("gdrive:store", sha, "README"),
            format!("gdrive:store/sha256/ba/{sha}")
        );
        assert_eq!(
            location("gdrive:store", sha, "clip.tar.MP4"),
            format!("gdrive:store/sha256/ba/{sha}.mp4")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn large_means_video_or_over_the_vault_limit() {
        assert!(!large(Path::new("a.png"), 100, 100));
        assert!(large(Path::new("a.png"), 101, 100));
        assert!(large(Path::new("a.MP4"), 1, 100));
        assert!(large(Path::new("a.mkv"), 0, 100));
        assert!(!large(Path::new("noext"), 100, 100));
        assert!(large(Path::new("noext"), 101, 100));
    }

    fn local(remote: &Path) -> Settings {
        Settings {
            remote: normalized(&remote.to_string_lossy()),
            link_template: None,
            max_bytes: 1 << 30,
            max_per_memo: 5,
            timeout_secs: 60,
        }
    }

    #[test]
    fn rclone_version_rule_and_error_lines() {
        assert!(supported("1.60.1-DEV"));
        assert!(supported("1.76.0"));
        assert!(supported("2.0.0"));
        assert!(!supported("1.59.2"));
        assert!(!supported("x"));
        assert_eq!(
            last_line(
                b"2026/11/29 13:12:28 NOTICE: config\n2026/11/29 13:12:28 ERROR : a.txt: failed\n\n",
                Some(1)
            ),
            "ERROR : a.txt: failed"
        );
        assert_eq!(
            last_line(b"token = abcdefgh12345678\n", Some(1)),
            "rclone 오류(내용 가림)"
        );
        assert_eq!(last_line(b"", Some(7)), "rclone 종료 코드 7");
    }

    #[test]
    fn rclone_copies_checks_and_reports_failures_on_a_local_folder() {
        let dir = scratch();
        let s = local(&dir.join("store"));
        let file = dir.join("big.png");
        fs::write(&file, "content").unwrap();
        let (sha, bytes) = digest(&file).unwrap();
        let at = location(&s.remote, &sha, "big.png");
        assert!(supported(&ready(&s).unwrap()));
        assert!(stat(&s, &at).unwrap().is_none());
        copy(&s, &file, &at).unwrap();
        assert_eq!(stat(&s, &at).unwrap().unwrap().bytes, bytes);
        assert_eq!(stat(&s, &at).unwrap().unwrap().bytes, bytes);
        let blocked = local(&dir.join("blocked"));
        fs::create_dir_all(dir.join("blocked/sha256")).unwrap();
        fs::write(dir.join(format!("blocked/sha256/{}", &sha[..2])), "x").unwrap();
        let at = location(&blocked.remote, &sha, "big.png");
        let failure = stat(&blocked, &at)
            .err()
            .or_else(|| copy(&blocked, &file, &at).err())
            .unwrap()
            .to_string();
        assert!(!failure.is_empty() && !failure.starts_with("rclone 종료 코드"));
        assert!(!remedy::issue(&anyhow::anyhow!(failure)));
        let missing = Settings {
            remote: "wlnosuchremote:store".into(),
            ..local(&dir)
        };
        let e = ready(&missing).err().unwrap();
        assert!(remedy::issue(&e));
        assert!(
            e.to_string()
                .contains("원격 wlnosuchremote이 rclone 설정에 없음")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn approval_prompt_shows_scope_and_needs_y() {
        let s = Settings {
            remote: "gdrive:wiki-librarian-store".into(),
            ..local(Path::new("/"))
        };
        for (input, expected) in [
            ("y\n", true),
            ("Y\r\n", true),
            ("n\n", false),
            ("", false),
            ("yes\n", false),
        ] {
            let mut out = Vec::new();
            assert_eq!(
                confirm(&s, "desk", &mut input.as_bytes(), &mut out).unwrap(),
                expected,
                "{input:?}"
            );
            let shown = String::from_utf8(out).unwrap();
            assert!(shown.contains("목적지: gdrive:wiki-librarian-store"));
            assert!(shown.contains("이 기기(desk)"));
            assert!(shown.contains("최대 5개"));
            assert!(shown.contains(attachments::PRIVACY_RULE));
        }
    }

    #[test]
    fn granted_approval_is_written_and_valid_only_for_its_destination_and_host() {
        let root = scratch();
        let dir = root.join("store");
        let s = Settings {
            remote: "gdrive:wiki-librarian-store".into(),
            ..local(Path::new("/"))
        };
        let mut out = Vec::new();
        assert!(
            grant(&dir, &s, "desk", &mut "n\n".as_bytes(), &mut out)
                .unwrap()
                .is_none()
        );
        assert!(!dir.join("approval.json").exists());
        assert!(approved_in(&dir, &s, "desk").unwrap().is_none());

        let granted = grant(&dir, &s, "desk", &mut "y\n".as_bytes(), &mut out)
            .unwrap()
            .unwrap();
        assert_eq!(granted.destination, "gdrive:wiki-librarian-store");
        assert_eq!(granted.host, "desk");
        assert!(granted.approved_at.ends_with("+09:00"));
        let found = approved_in(&dir, &s, "desk").unwrap().unwrap();
        assert_eq!(found.approved_at, granted.approved_at);
        assert!(approved_in(&dir, &s, "other").unwrap().is_none());
        let moved = Settings {
            remote: "gdrive:elsewhere".into(),
            ..local(Path::new("/"))
        };
        assert!(approved_in(&dir, &moved, "desk").unwrap().is_none());

        grant(&dir, &moved, "desk", &mut "y\n".as_bytes(), &mut out).unwrap();
        let saved: Approvals = read(&dir.join("approval.json")).unwrap();
        assert_eq!(saved.approvals.len(), 1);
        assert!(approved_in(&dir, &s, "desk").unwrap().is_none());
        assert!(approved_in(&dir, &moved, "desk").unwrap().is_some());
        fs::remove_dir_all(root).unwrap();
    }

    fn record(name: &str, sha: &str, result: &'static str, id: Option<&str>) -> Record {
        Record {
            name: name.into(),
            sha256: sha.into(),
            bytes: 7,
            location: format!("gdrive:s/sha256/{}/{sha}.png", &sha[..2]),
            id: id.map(str::to_owned),
            result,
            seconds: 0.5,
            error: (result == "failed").then(|| "rclone 오류".into()),
        }
    }

    #[test]
    fn state_files_keep_one_index_entry_per_hash_and_one_log_line_per_transfer() {
        let dir = scratch().join("store");
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let first = [
            record("big.png", &a, "sent", Some("id-1")),
            record("other.png", &b, "failed", None),
        ];
        log(&dir, "1.76.0", &first).unwrap();
        remember(&dir, &first).unwrap();
        let again = [record("copy.png", &a, "reused", None)];
        log(&dir, "1.76.0", &again).unwrap();
        remember(&dir, &again).unwrap();
        let entries = read_index(&dir).unwrap();
        assert_eq!(entries.len(), 1);
        let entry = &entries[&a];
        assert_eq!(entry.names, ["big.png", "copy.png"]);
        assert_eq!(entry.id.as_deref(), Some("id-1"));
        assert_eq!(
            (entry.bytes, entry.location.as_str()),
            (7, first[0].location.as_str())
        );
        let lines: Vec<Value> = fs::read_to_string(dir.join("log.jsonl"))
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines
                .iter()
                .map(|l| l["result"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["sent", "failed", "reused"]
        );
        assert!(
            lines
                .iter()
                .all(|l| l["rclone"] == "1.76.0" && l["attempts"] == 1)
        );
        assert!(lines[0]["time"].as_str().unwrap().ends_with("+09:00"));
        assert_eq!(lines[1]["error"], "rclone 오류");
        fs::write(dir.join("index.json"), "{broken").unwrap();
        assert!(read_index(&dir).is_err());
        remember(&dir, &again).unwrap();
        assert_eq!(read_index(&dir).unwrap()[&a].names, ["copy.png"]);
        fs::remove_dir_all(dir.parent().unwrap()).unwrap();
    }

    fn planned(name: &str, bytes: u64, link: Option<&str>) -> Planned {
        let sha = "3f9a1c0b7d2e4f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c62b3c".to_owned();
        Planned {
            name: name.into(),
            path: PathBuf::new(),
            bytes,
            location: location("gdrive:wiki-librarian-store", &sha, name),
            sha256: sha,
            link: link.map(str::to_owned),
            reused: false,
            id: None,
        }
    }

    #[test]
    fn memo_lines_and_header_follow_the_design_shape() {
        assert_eq!(grouped(3412556), "3,412,556");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1000), "1,000");
        let items = [
            planned("big.png", 3412556, None),
            planned(
                "a[1].mp4",
                12,
                Some("https://drive.google.com/file/d/1Ab-C_d9/view"),
            ),
        ];
        assert_eq!(
            lines(&items),
            format!(
                "\n\n보관 · big.png · 3,412,556바이트 · `{}`\n\n보관 · [a\\[1\\].mp4](https://drive.google.com/file/d/1Ab-C_d9/view) · 12바이트 · `{}`",
                items[0].location, items[1].location
            )
        );
        let yaml = serde_yaml::to_string(&header(&items)).unwrap();
        assert!(yaml.starts_with("- 이름: big.png\n  크기: 3412556\n  sha256: 3f9a1c"));
        assert!(yaml.contains("  위치: gdrive:wiki-librarian-store/sha256/3f/3f9a1c"));
        assert!(yaml.contains("  링크: https://drive.google.com/file/d/1Ab-C_d9/view"));
        assert_eq!(yaml.matches("링크").count(), 1);
    }

    #[test]
    fn store_lines_and_header_pass_the_sensitive_check() {
        let items = [
            planned(
                "big.png",
                3412556,
                Some("https://drive.google.com/file/d/1Xy_Z-0aB3cD4eF5gH6iJ7kL8mN9oP0qR/view"),
            ),
            planned(
                "clip.mp4",
                48211004,
                Some("https://drive.google.com/file/d/0B-ab_CD12ef34GH56ij78KL90mn/view"),
            ),
            planned("점수22-프린트.png", 1048577, None),
        ];
        let text = format!(
            "---\n보관:\n{}---\n본문\n{}",
            serde_yaml::to_string(&header(&items)).unwrap(),
            lines(&items)
        );
        assert_eq!(sensitive(&text), None, "{text}");
    }
}

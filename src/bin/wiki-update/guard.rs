use crate::fsx::{atomic_write, plain_path, sha256_hex};
use crate::platform::{Host, Platform};
use crate::settings::{Limits, Settings};
use crate::state::{Event, Journal, python_json};
use crate::syncthing::{Method, Syncthing, quote};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, FixedOffset, Utc};
use regex::Regex;
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use unicode_normalization::UnicodeNormalization;

const PAGE: usize = 100;
const STABLE_SECONDS: f64 = 60.0;
const NAME_LIMIT: usize = 117;
const PRIVATE: &str = "비공개";
const PERSONAL: &str = "개인";
const DIRECTORY: &str = "FILE_INFO_TYPE_DIRECTORY";
const FILE: &str = "FILE_INFO_TYPE_FILE";
const ROOT_FILES: [&str; 4] = ["index.md", "log.md", "SCHEMA.md", "AGENTS.md"];
static CONFLICT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\.sync-conflict-\d{8}-\d{6}-[A-Za-z0-9]+").expect("fixed pattern")
});
static UNSAFE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"\.{2,}|[\\/:*?"<>|\x00-\x1f\x7f-\x9f]"#).expect("fixed pattern")
});

pub fn kst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("fixed offset")
}

#[derive(Deserialize)]
struct Share {
    #[serde(rename = "type")]
    kind: String,
    path: String,
}

#[derive(Deserialize)]
struct FolderStatus {
    state: String,
    #[serde(rename = "receiveOnlyTotalItems")]
    total: usize,
}

#[derive(Deserialize, Clone)]
struct Row {
    name: String,
    deleted: bool,
    #[serde(rename = "type")]
    kind: String,
    modified: String,
}

#[derive(Deserialize)]
struct Page {
    files: Vec<Row>,
    page: usize,
}

fn changed_files(api: &Syncthing, folder: &str) -> Result<Vec<(String, Row)>> {
    let mut changes: Vec<(String, Row)> = Vec::new();
    let mut page = 1;
    loop {
        let number = page.to_string();
        let per = PAGE.to_string();
        let response: Page = api.request(
            "db/localchanged",
            &[("folder", folder), ("page", &number), ("perpage", &per)],
        )?;
        if response.page != page {
            bail!("Syncthing 변경 목록의 쪽을 확인할 수 없습니다. 버전을 확인하십시오.");
        }
        let count = response.files.len();
        for row in response.files {
            let name = row.name.replace('\\', "/");
            if name.contains(':')
                || name.split('/').any(|p| matches!(p, "" | "." | ".."))
                || changes.iter().any(|(n, _)| *n == name)
            {
                bail!("Syncthing 변경 경로나 목록이 잘못되었습니다. 폴더의 색인을 확인하십시오.");
            }
            changes.push((name, row));
        }
        if count < PAGE {
            return Ok(changes);
        }
        page += 1;
    }
}

enum Revision {
    Deleted,
    Directory,
    File(String, Vec<u8>),
}

impl Revision {
    fn digest(&self) -> &str {
        match self {
            Self::Deleted => "삭제",
            Self::Directory => "폴더",
            Self::File(digest, _) => digest,
        }
    }
}

fn revision(root: &Path, name: &str, row: &Row) -> Result<Revision> {
    let path = plain_path(&root.join(name))?;
    if row.deleted {
        if path.exists() {
            bail!("삭제 목록과 디스크 상태가 다릅니다. Syncthing 재검색 뒤 실행하십시오.");
        }
        return Ok(Revision::Deleted);
    }
    if row.kind == DIRECTORY && path.is_dir() {
        return Ok(Revision::Directory);
    }
    if row.kind != FILE || !path.is_file() {
        bail!("색인과 파일 종류가 다릅니다. 일반 파일인지 확인하고 재검색하십시오.");
    }
    let data = fs::read(&path).with_context(|| format!("{}을 읽지 못했습니다", path.display()))?;
    Ok(Revision::File(sha256_hex(&data), data))
}

fn part_matches(part: &str, pattern: &str) -> bool {
    glob::Pattern::new(pattern).map_or(part == pattern, |p| p.matches(part))
}

fn pattern_matches(path: &[String], pattern: &[String]) -> bool {
    match pattern.split_first() {
        None => path.is_empty(),
        Some((first, rest)) if first == "**" => {
            (0..=path.len()).any(|i| pattern_matches(&path[i..], rest))
        }
        Some((first, rest)) => path
            .split_first()
            .is_some_and(|(p, others)| part_matches(p, first) && pattern_matches(others, rest)),
    }
}

fn lower_parts(text: &str) -> Vec<String> {
    text.to_lowercase().split('/').map(str::to_owned).collect()
}

fn private_target(name: &str, limits: &Limits) -> bool {
    let parts = lower_parts(name);
    let private = lower_parts(&limits.private_folder);
    if parts.starts_with(&private)
        || (matches!(parts[0].as_str(), "inbox" | "raw")
            && parts.iter().any(|p| p == PRIVATE || p == PERSONAL))
        || (parts[0] == "wiki" && parts.get(1).is_some_and(|p| p == PERSONAL))
    {
        return true;
    }
    limits
        .never_send
        .iter()
        .any(|p| pattern_matches(&parts, &lower_parts(p)))
}

fn suffix(name: &str) -> &str {
    match name.rfind('.') {
        Some(i) if 0 < i && i < name.len() - 1 => &name[i..],
        _ => "",
    }
}

fn stem(name: &str) -> &str {
    &name[..name.len() - suffix(name).len()]
}

fn unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_nanos()
}

fn held_filename(title: &str, host: &str, ns: u128) -> String {
    let seconds = i64::try_from(ns / 1_000_000_000).expect("time fits");
    let stamp = DateTime::from_timestamp(seconds, 0)
        .expect("valid time")
        .with_timezone(&kst())
        .format("%Y%m%d-%H%M%S");
    let raw = format!("{stamp}{:09}-{host}-외부 수정 {title}", ns % 1_000_000_000);
    let normal: String = raw.nfc().collect();
    let safe = UNSAFE.replace_all(&normal, "_");
    let cut: String = safe.chars().take(NAME_LIMIT).collect();
    format!("{}.md", cut.trim_end_matches(['.', ' ']))
}

fn without_conflict(name: &str) -> String {
    let mut out = String::new();
    let mut last = 0;
    for m in CONFLICT.find_iter(name) {
        let next = name[m.end()..].chars().next();
        if matches!(next, None | Some('.')) {
            out.push_str(&name[last..m.start()]);
            last = m.end();
        }
    }
    out.push_str(&name[last..]);
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    let parts = |p: &Path| -> Vec<String> {
        p.components()
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect()
    };
    parts(a) == parts(b)
}

struct Hold<'a> {
    directory: &'a Path,
    filename: &'a str,
    title: &'a str,
    host: &'a str,
    fields: Vec<(&'a str, Value)>,
    reason: String,
    body: &'a str,
    attachment: Option<(&'a str, &'a [u8])>,
}

fn publish_hold(hold: Hold) -> Result<()> {
    let Hold {
        directory,
        filename,
        title,
        host,
        fields,
        reason,
        body,
        attachment,
    } = hold;
    let now = Utc::now().with_timezone(&kst());
    let mut header: Vec<(&str, Value)> = vec![
        ("제목", json!(format!("외부 수정 {title}"))),
        ("날짜", json!(now.format("%Y-%m-%d").to_string())),
        ("호스트", json!(host)),
        (
            "근거",
            json!(format!(
                "외부 수정 감지 (데스크톱 로컬 변경, {})",
                now.format("%Y-%m-%dT%H:%M:%S%:z")
            )),
        ),
        ("출처 구분", json!("외부 수정")),
    ];
    header.extend(fields);
    atomic_write(
        &plain_path(&directory.join(format!("{filename}.reason")))?,
        format!("외부 수정 · {reason}").as_bytes(),
    )?;
    if let Some((name, data)) = attachment {
        atomic_write(
            &plain_path(&directory.join("첨부").join(filename).join(name))?,
            data,
        )?;
        header.push(("첨부", json!([name])));
    }
    let mut lines = vec!["---".to_owned()];
    lines.extend(
        header
            .iter()
            .map(|(k, v)| format!("{k}: {}", python_json(v))),
    );
    lines.push("---".to_owned());
    lines.push(String::new());
    atomic_write(
        &plain_path(&directory.join(filename))?,
        format!("{}{body}", lines.join("\n")).as_bytes(),
    )
}

struct Target {
    source_name: String,
    original: String,
    path: String,
}

impl Target {
    fn new(name: &str) -> Result<Target> {
        let (parent, source_name) = match name.rsplit_once('/') {
            Some((parent, file)) => (Some(parent), file),
            None => (None, name),
        };
        let original = without_conflict(source_name);
        if original.is_empty() {
            bail!("충돌 사본 이름에서 원래 이름을 찾지 못했습니다. {name}의 이름을 확인하십시오.");
        }
        let path = match parent {
            Some(parent) => format!("{parent}/{original}"),
            None => original.clone(),
        };
        Ok(Target {
            source_name: source_name.to_owned(),
            original,
            path,
        })
    }

    fn parts(&self) -> std::str::Split<'_, char> {
        self.path.split('/')
    }

    fn protected(&self) -> bool {
        matches!(self.parts().next(), Some("wiki" | "raw"))
            || ROOT_FILES.contains(&self.path.as_str())
    }

    fn is_conflict(&self) -> bool {
        self.original != self.source_name
    }
}

fn digest_key(name: &str, digest: &str) -> String {
    python_json(&[name, digest])
}

fn modified_recently(row: &Row) -> Result<bool> {
    let modified = DateTime::parse_from_rfc3339(&row.modified).with_context(|| {
        format!(
            "Syncthing 수정 시각 {}을 읽지 못했습니다. 버전을 확인하십시오",
            row.modified
        )
    })?;
    let age = (unix_nanos() as f64 / 1e9) - modified.timestamp_micros() as f64 / 1e6;
    Ok(age < STABLE_SECONDS)
}

pub fn local_changes(settings: &Settings, event: &mut Event, dry: bool) -> Result<&'static str> {
    let Some(folder) = settings.syncthing_folder.as_deref() else {
        return Ok("off");
    };
    let wiki_dir = settings
        .wiki_dir()?
        .context("설정의 wiki_dir 경로를 확인하십시오.")?;
    let root = plain_path(&wiki_dir)?;
    let host = Host::host_name()?;
    let marker = plain_path(&root.join("사서 담당.md"))?;
    if marker.exists() {
        let owner =
            fs::read_to_string(&marker).context("사서 담당.md를 UTF-8로 읽지 못했습니다")?;
        if owner.trim().to_lowercase() == host.to_lowercase() {
            bail!("이 기기가 사서 담당입니다. 받기만 공유 설정을 제거하십시오.");
        }
    }
    let api = Syncthing::load(&Host::syncthing_config()?)?;
    let share: Share = api.request(&format!("config/folders/{}", quote(folder)), &[])?;
    if share.kind != "receiveonly" || !same_path(Path::new(&share.path), &root) {
        bail!("받기만 공유와 wiki_dir가 일치하지 않습니다. 폴더 ID와 경로를 확인하십시오.");
    }
    let status: FolderStatus = api.request("db/status", &[("folder", folder)])?;
    if status.state != "idle" {
        return Ok("skipped");
    }
    let log = settings.state_dir.join("guard.json");
    if status.total == 0 {
        if !dry {
            match fs::remove_file(&log) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(e)
                        .context("guard.json을 지우지 못했습니다. 상태 폴더 권한을 확인하십시오");
                }
                _ => {}
            }
        }
        return Ok("clean");
    }
    let changes = changed_files(&api, folder)?;
    if changes.len() != status.total {
        return Ok("skipped");
    }
    for (_, row) in &changes {
        if modified_recently(row)? {
            return Ok("skipped");
        }
    }
    let held = plain_path(&root.join("inbox").join("보류"))?;
    let private_held = held.join(PRIVATE);
    let limits = settings.limits()?;
    let mut journal: Journal = match fs::read(&log) {
        Ok(data) => serde_json::from_slice(&data).context(
            "guard.json 형식이 틀렸습니다. 내용을 확인하거나 보류를 확인한 뒤 지우십시오",
        )?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Journal::default(),
        Err(e) => {
            return Err(e).context("guard.json을 읽지 못했습니다. 상태 폴더 권한을 확인하십시오");
        }
    };
    event.set("held", json!([]));
    event.set("outside", json!([]));
    let mut deletions: Vec<(String, String, PathBuf)> = Vec::new();
    let mut copied: Vec<String> = Vec::new();
    let persist = |journal: &Journal| atomic_write(&log, journal.render().as_bytes());
    for (name, row) in &changes {
        let revision = revision(&root, name, row)?;
        let target = Target::new(name)?;
        let key = digest_key(name, revision.digest());
        copied.push(key.clone());
        if !target.protected()
            || target.parts().any(|p| p.starts_with('.'))
            || row.kind == DIRECTORY
        {
            journal.set(&key, None);
            event.append("outside", name);
            continue;
        }
        let directory = if private_target(&target.path, &limits) {
            private_held.clone()
        } else {
            held.clone()
        };
        if row.deleted {
            deletions.push((key, name.clone(), directory));
            continue;
        }
        let title = stem(&target.original);
        let candidate = held_filename(title, &host, unix_nanos());
        let filename = journal
            .set_default(&key, candidate)
            .context("guard.json의 보류 이름이 비어 있습니다. 일지를 확인하십시오")?;
        event.append("held", &filename);
        if dry || plain_path(&directory.join(&filename))?.is_file() {
            continue;
        }
        persist(&journal)?;
        let Revision::File(digest, data) = &revision else {
            bail!("색인과 파일 종류가 다릅니다. 일반 파일인지 확인하고 재검색하십시오.");
        };
        let kind = if target.is_conflict() {
            "수정"
        } else {
            let file: Value = api.request("db/file", &[("folder", folder), ("file", name)])?;
            let global = &file["global"];
            let live = global.as_object().is_some_and(|g| !g.is_empty())
                && global["deleted"] != json!(true)
                && global["invalid"] != json!(true);
            if live { "수정" } else { "새 파일" }
        };
        let mut fields = vec![
            ("대상", json!(target.path)),
            ("수정 종류", json!(kind)),
            ("고친 판 지문", json!(format!("sha256:{digest}"))),
        ];
        if target.is_conflict() {
            fields.push(("충돌 사본", json!(target.source_name)));
        }
        let text_kind = matches!(
            suffix(&target.original).to_lowercase().as_str(),
            ".md" | ".txt"
        );
        let body = if text_kind {
            std::str::from_utf8(data).ok()
        } else {
            None
        };
        publish_hold(Hold {
            directory: &directory,
            filename: &filename,
            title,
            host: &host,
            fields,
            reason: format!("{kind} · {}", target.path),
            body: body.unwrap_or("고친 파일을 첨부합니다."),
            attachment: if body.is_none() {
                Some((target.original.as_str(), data.as_slice()))
            } else {
                None
            },
        })?;
    }
    if !deletions.is_empty() {
        let directory = if deletions.iter().any(|(_, _, d)| *d != held) {
            private_held.clone()
        } else {
            held.clone()
        };
        let new_name = held_filename("구조 변경", &host, unix_nanos());
        let mut groups: Vec<(String, Vec<String>)> = Vec::new();
        for (key, name, _) in &deletions {
            let filename = journal
                .set_default(key, new_name.clone())
                .context("guard.json의 보류 이름이 비어 있습니다. 일지를 확인하십시오")?;
            match groups.iter_mut().find(|(f, _)| *f == filename) {
                Some((_, names)) => names.push(name.clone()),
                None => groups.push((filename, vec![name.clone()])),
            }
        }
        for (filename, names) in &groups {
            event.append("held", filename);
            if dry {
                continue;
            }
            let mut exists = false;
            for d in [&held, &private_held] {
                exists = exists || plain_path(&d.join(filename))?.is_file();
            }
            if exists {
                continue;
            }
            persist(&journal)?;
            let rows: String = names
                .iter()
                .map(|n| format!("| 삭제 | {n} | |\n"))
                .collect();
            let body = format!("| 종류 | 경로 | 새 경로 |\n|---|---|---|\n{rows}");
            publish_hold(Hold {
                directory: &directory,
                filename,
                title: "구조 변경",
                host: &host,
                fields: vec![("수정 종류", json!("구조 변경"))],
                reason: format!("삭제 {}건", names.len()),
                body: &body,
                attachment: None,
            })?;
        }
    }
    if dry {
        return Ok("skipped");
    }
    persist(&journal)?;
    let current = changed_files(&api, folder)?;
    if current.is_empty() {
        return Ok("skipped");
    }
    for (name, row) in &current {
        if !copied.contains(&digest_key(name, revision(&root, name, row)?.digest())) {
            return Ok("skipped");
        }
    }
    api.request_raw("db/revert", Method::Post, &[("folder", folder)])?;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !changed_files(&api, folder)?.is_empty() {
        if Instant::now() >= deadline {
            bail!("되돌린 뒤 로컬 변경이 남았습니다. 동기화 상태를 확인하고 다시 실행하십시오.");
        }
        thread::sleep(Duration::from_millis(250));
    }
    fs::remove_file(&log)
        .context("guard.json을 지우지 못했습니다. 상태 폴더 권한을 확인하십시오")?;
    Ok("reverted")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hold_name_matches_python_rules() {
        let ns = 1_764_300_000_123_456_789u128;
        assert_eq!(
            held_filename("a..b:c", "PC", ns),
            "20251128-122000123456789-PC-외부 수정 a_b_c.md"
        );
        let long = held_filename(&"가".repeat(200), "PC", ns);
        assert_eq!(long.chars().count(), NAME_LIMIT + 3);
        assert_eq!(
            held_filename("끝. ", "PC", ns),
            "20251128-122000123456789-PC-외부 수정 끝.md"
        );
    }

    #[test]
    fn conflict_suffix_needs_dot_or_end() {
        assert_eq!(
            without_conflict("a.sync-conflict-20261127-101010-ABC123.md"),
            "a.md"
        );
        assert_eq!(
            without_conflict("a.sync-conflict-20261127-101010-ABC123"),
            "a"
        );
        assert_eq!(
            without_conflict("a.sync-conflict-20261127-101010-ABC-x.md"),
            "a.sync-conflict-20261127-101010-ABC-x.md"
        );
    }

    #[test]
    fn private_rules_follow_python() {
        let limits = Limits {
            private_folder: "wiki/비공개 자료".into(),
            never_send: vec!["**/secret*".into()],
        };
        assert!(private_target("wiki/비공개 자료/a.md", &limits));
        assert!(private_target("raw/x/비공개/a.md", &limits));
        assert!(private_target("wiki/deep/Secret-a.md", &limits));
        assert!(!private_target("wiki/a.md", &limits));
        assert_eq!((stem("a."), suffix("a.")), ("a.", ""));
        assert_eq!((stem(".env"), suffix(".env")), (".env", ""));
    }
}

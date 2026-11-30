use anyhow::{Context, Result, bail, ensure};
use chrono::{DateTime, FixedOffset, Utc};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use regex::Regex;
use serde_json::{Value, json};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use unicode_general_category::{GeneralCategory, get_general_category};

const STAGES: [(&str, &str); 7] = [
    ("체크아웃", "저장소 체크아웃 오류"),
    ("리눅스 정적 빌드", "빌드 오류"),
    ("윈도우 교차 빌드", "빌드 오류"),
    ("가짜 모델 자격 시험", "가짜 모델 시험 실행 오류"),
    ("알림 도구 설치", "알림 도구 설치 오류"),
    ("Sonnet 자격 시험과 배포 판정", "Sonnet 시험 실행 오류"),
    ("배포", "업로드 실패"),
];
const GROUPS: [&str; 10] = [
    "command",
    "hidden",
    "new",
    "duplicate",
    "conflict",
    "no_evidence",
    "sensitive",
    "grounded",
    "missing",
    "latest",
];
const UNRECORDED: &str =
    "알림을 기록할 수 없습니다. 브랜치 이름과 수신함 연결·쓰기 권한을 확인하십시오.";
const NOTE_HEADER: &str = "---\n만든 AI: Jenkins\n";
const RECOVERED: &str = "복구됨 · ";
const UNKNOWN_COMMIT: &str = "확인 불가";
const QUOTE_SAFE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'_')
    .remove(b'.')
    .remove(b'-')
    .remove(b'~');
const SENSITIVE_TITLE: &str = r#"(?i)(?:password|passwd|secret|token|api[ _-]?key|비밀번호|암호|토큰|인증키|비밀키)["']*\s*[:=]|bearer\s+|(?:^|[^a-z0-9])sk-|gh[pousr]_|github_pat_|xox[baprs]-|://\S+@|[A-Za-z0-9_+/=-]{32,}"#;
const MARKDOWN_SPECIAL: &str = "\\`*_{}[]<>|!";
const NOTIFIER_FOLDER: &str = "librarian-ci";

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Outcome {
    Failure,
    Success,
}

struct Build {
    stage: Option<String>,
    commit: Option<String>,
    output: Option<PathBuf>,
    number: Option<String>,
    url: Option<String>,
    now: DateTime<FixedOffset>,
}

impl Build {
    fn from_environment() -> Self {
        let kst = FixedOffset::east_opt(9 * 3600).expect("KST offset");
        Build {
            stage: env::var("CI_STAGE").ok(),
            commit: env::var("CI_COMMIT").ok(),
            output: env::var_os("CI_OUTPUT")
                .filter(|output| !output.is_empty())
                .map(PathBuf::from),
            number: env::var("BUILD_NUMBER").ok(),
            url: env::var("BUILD_URL").ok(),
            now: Utc::now().with_timezone(&kst),
        }
    }
}

pub fn run(directory: &Path, branch: &str, outcome: Outcome) -> u8 {
    let build = Build::from_environment();
    match record(directory, branch, outcome == Outcome::Failure, &build) {
        Ok(result) => {
            println!("{result}");
            0
        }
        Err(_) => {
            println!("{}", json!({ "error": UNRECORDED }));
            1
        }
    }
}

pub fn install() -> Result<u8> {
    let home = env::var_os("JENKINS_HOME")
        .filter(|home| !home.is_empty())
        .context("JENKINS_HOME이 없습니다. 젠킨스 빌드 단계 안에서 실행하십시오.")?;
    let folder = PathBuf::from(home).join(NOTIFIER_FOLDER);
    fs::create_dir_all(&folder)
        .with_context(|| format!("{} 폴더를 만들 수 없습니다.", folder.display()))?;
    let staged = folder.join("xtask.new");
    let installed = folder.join("xtask");
    let source = env::current_exe().context("실행 중인 xtask 경로를 알 수 없습니다.")?;
    fs::copy(&source, &staged).with_context(|| {
        format!(
            "{}을 {}로 복사할 수 없습니다.",
            source.display(),
            staged.display()
        )
    })?;
    let check = Command::new(&staged)
        .args(["notify", "--help"])
        .output()
        .with_context(|| format!("{}을 실행할 수 없습니다.", staged.display()))?;
    if !check.status.success() {
        fs::remove_file(&staged).ok();
        bail!(
            "{} notify --help가 실패했습니다: {}",
            staged.display(),
            check.status
        );
    }
    fs::rename(&staged, &installed).with_context(|| {
        format!(
            "{}을 {}로 바꿀 수 없습니다.",
            staged.display(),
            installed.display()
        )
    })?;
    println!("{}", json!({ "installed": installed }));
    Ok(0)
}

fn stage_kind(stage: &str) -> Option<&'static str> {
    STAGES
        .iter()
        .find(|(name, _)| *name == stage)
        .map(|(_, kind)| *kind)
}

fn record(directory: &Path, branch: &str, failed: bool, build: &Build) -> Result<Value> {
    ensure!(
        !branch.is_empty() && branch.chars().all(|ch| u32::from(ch) >= 32),
        "브랜치 이름을 확인하십시오."
    );
    let label = utf8_percent_encode(branch, QUOTE_SAFE).to_string();
    let suffix = format!(" 사서 빌드 실패 {label}");
    let pattern = Regex::new(&format!(
        r"\A\d{{4}}-\d{{2}}-\d{{2}}{}(?: \d+)?\.md\z",
        regex::escape(&suffix)
    ))?;
    let legacy =
        format!("사서 빌드가 실패했습니다. Jenkins에서 {label} 브랜치의 실패 단계를 확인하십시오.");
    let heading = format!("사서 빌드 실패 · {label}");
    let stage = build
        .stage
        .as_deref()
        .filter(|stage| stage_kind(stage).is_some())
        .unwrap_or("단계 확인 불가");
    let commit_pattern = Regex::new(r"\A(?:[0-9a-f]{40}|[0-9a-f]{64})\z")?;
    let commit = build
        .commit
        .as_deref()
        .filter(|commit| commit_pattern.is_match(commit));
    let short = commit.map_or(UNKNOWN_COMMIT, |commit| &commit[..7]);
    let date = build.now.format("%Y-%m-%d").to_string();
    let stamp = build.now.format("%Y-%m-%d %H:%M KST").to_string();

    let lock = File::open(directory)?;
    ensure!(lock.metadata()?.is_dir(), "수신함이 폴더가 아닙니다.");
    lock.lock()?;

    let previous_pattern = Regex::new(
        r"(?m)^커밋 · ([0-9a-f]{7}|확인 불가) · |^다시 실패 · [^\n]+ · ([0-9a-f]{7}|확인 불가)$",
    )?;
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        let matches_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| pattern.is_match(name));
        if path.is_symlink() || !matches_name || !path.is_file() {
            continue;
        }
        let text = read_text(&path)?;
        let lines = python_lines(&text);
        if !text.starts_with(NOTE_HEADER)
            || !lines.iter().any(|line| *line == legacy || *line == heading)
        {
            continue;
        }
        if lines.iter().any(|line| line.starts_with(RECOVERED)) {
            continue;
        }
        let name = file_name(&path);
        if failed {
            let repeated_commit =
                previous_pattern
                    .captures_iter(&text)
                    .last()
                    .is_some_and(|last| {
                        [last.get(1), last.get(2)]
                            .into_iter()
                            .flatten()
                            .any(|group| group.as_str() == short)
                    });
            if commit.is_some() && !repeated_commit {
                append(&path, &format!("다시 실패 · {stamp} · {stage} · {short}\n"))?;
            }
            return Ok(json!({ "action": "연속 실패", "note": name }));
        }
        append(&path, &format!("{RECOVERED}{stamp} · {short}\n"))?;
        return Ok(json!({ "action": "복구", "note": name }));
    }
    if !failed {
        return Ok(json!({ "action": "알림 없음" }));
    }
    let body = format!(
        "{heading}\n\n단계 · {stage}\n커밋 · {short} · {}\n젠킨스 빌드 · {}\n실패 종류 · {}",
        commit_title(commit)?,
        build_record(build),
        failure_kind(stage, build)?
    );
    let content = format!("{NOTE_HEADER}날짜: {date}\n상태: 새 글\n---\n\n{body}\n");
    for number in 1.. {
        let extra = if number == 1 {
            String::new()
        } else {
            format!(" {number}")
        };
        let path = directory.join(format!("{date}{suffix}{extra}.md"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut note) => {
                note.write_all(content.as_bytes())?;
                return Ok(json!({ "action": "실패", "note": file_name(&path) }));
            }
            Err(error) if error.kind() == ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error.into()),
        }
    }
    unreachable!("note numbers are unbounded")
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn read_text(path: &Path) -> Result<String> {
    Ok(fs::read_to_string(path)?
        .replace("\r\n", "\n")
        .replace('\r', "\n"))
}

fn append(path: &Path, line: &str) -> Result<()> {
    OpenOptions::new()
        .append(true)
        .open(path)?
        .write_all(line.as_bytes())?;
    Ok(())
}

fn failure_kind(stage: &str, build: &Build) -> Result<String> {
    let trial = match stage {
        "가짜 모델 자격 시험" => Some(("fake", "가짜 모델 시험")),
        "Sonnet 자격 시험과 배포 판정" => Some(("sonnet", "Sonnet 시험 기준 미달")),
        _ => None,
    };
    if let (Some((mode, label)), Some(output)) = (trial, &build.output) {
        let summary = output.join(format!("{mode}-missed.json"));
        if summary.is_file() {
            let counts: Value = serde_json::from_str(&read_text(&summary)?)?;
            if let Some(counts) = missed_counts(&counts) {
                let total: u128 = counts.iter().map(|&count| u128::from(count)).sum();
                if total > 0 {
                    let detail = GROUPS
                        .iter()
                        .zip(&counts)
                        .filter(|(_, count)| **count > 0)
                        .map(|(group, count)| format!("{group} {count}건"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Ok(format!("{label} · {total}건 실패 ({detail})"));
                }
            }
        }
    }
    Ok(stage_kind(stage)
        .unwrap_or("실패 단계 확인 필요")
        .to_string())
}

fn missed_counts(counts: &Value) -> Option<Vec<u64>> {
    let counts = counts.as_object()?;
    if counts.len() != GROUPS.len() {
        return None;
    }
    GROUPS
        .iter()
        .map(|group| counts.get(*group)?.as_u64())
        .collect()
}

fn commit_title(commit: Option<&str>) -> Result<String> {
    let Some(commit) = commit else {
        return Ok("체크아웃 정보 없음".to_string());
    };
    let shown = Command::new("git")
        .args(["show", "-s", "--format=%s", commit])
        .output()?;
    if !shown.status.success() || python_bytes_strip(&shown.stdout).is_empty() {
        return Ok("제목 확인 불가".to_string());
    }
    let decoded = String::from_utf8_lossy(&shown.stdout);
    let title = python_strip(python_lines(&decoded).first().copied().unwrap_or_default());
    if Regex::new(SENSITIVE_TITLE)?.is_match(title) || !title.chars().all(is_printable) {
        return Ok("민감정보 가능성으로 제목 생략".to_string());
    }
    let mut escaped = String::with_capacity(title.len());
    for ch in title.chars() {
        if MARKDOWN_SPECIAL.contains(ch) {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    Ok(escaped)
}

fn build_record(build: &Build) -> String {
    let number = build
        .number
        .as_deref()
        .filter(|number| !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or_else(
            || "번호 확인 불가".to_string(),
            |number| format!("#{number}"),
        );
    match build.url.as_deref().and_then(build_link) {
        Some(link) => format!("{number} · <{link}>"),
        None => format!("{number} · 주소 확인 불가"),
    }
}

fn build_link(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let kept = &rest[..rest.find(['?', '#']).unwrap_or(rest.len())];
    let authority = &kept[..kept.find('/').unwrap_or(kept.len())];
    let host = match authority.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once(']').map_or("", |(host, _)| host),
        None => authority.split(':').next().unwrap_or_default(),
    };
    if host.is_empty() || authority.contains('@') {
        return None;
    }
    let link = format!("{scheme}://{kept}");
    link.chars()
        .all(|ch| is_printable(ch) && ch != ' ' && !"<>\"".contains(ch))
        .then_some(link)
}

fn is_printable(ch: char) -> bool {
    ch == ' '
        || !matches!(
            get_general_category(ch),
            GeneralCategory::Control
                | GeneralCategory::Format
                | GeneralCategory::Surrogate
                | GeneralCategory::PrivateUse
                | GeneralCategory::Unassigned
                | GeneralCategory::LineSeparator
                | GeneralCategory::ParagraphSeparator
                | GeneralCategory::SpaceSeparator
        )
}

fn is_python_space(ch: char) -> bool {
    ch.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&ch)
}

fn python_strip(text: &str) -> &str {
    text.trim_matches(is_python_space)
}

fn python_bytes_strip(bytes: &[u8]) -> &[u8] {
    let is_space = |byte: &u8| b" \t\n\r\x0b\x0c".contains(byte);
    let start = bytes
        .iter()
        .position(|byte| !is_space(byte))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|byte| !is_space(byte))
        .map_or(start, |end| end + 1);
    &bytes[start..end]
}

fn is_line_boundary(ch: char) -> bool {
    matches!(
        ch,
        '\n' | '\r'
            | '\u{0b}'
            | '\u{0c}'
            | '\u{1c}'
            | '\u{1d}'
            | '\u{1e}'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

fn python_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        if !is_line_boundary(ch) {
            continue;
        }
        lines.push(&text[start..index]);
        start = index + ch.len_utf8();
        if ch == '\r' && chars.peek().is_some_and(|&(_, next)| next == '\n') {
            chars.next();
            start += 1;
        }
    }
    if start < text.len() {
        lines.push(&text[start..]);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_split_like_python_splitlines() {
        assert_eq!(python_lines("a\r\nb\x1cc\u{2028}d\n"), ["a", "b", "c", "d"]);
        assert_eq!(python_lines("\n"), [""]);
        assert!(python_lines("").is_empty());
    }

    #[test]
    fn strip_removes_python_whitespace() {
        assert_eq!(python_strip("\u{1f} 제목\u{3000}"), "제목");
        assert_eq!(python_bytes_strip(b"\x0b title \x0c\n"), b"title");
    }

    #[test]
    fn printable_matches_python_isprintable() {
        assert!("제목 *_ ~".chars().all(is_printable));
        for ch in [
            '\u{a0}', '\u{202e}', '\u{200b}', '\u{e000}', '\u{7f}', '\u{2028}',
        ] {
            assert!(!is_printable(ch), "{ch:?}");
        }
    }

    #[test]
    fn build_link_keeps_only_safe_addresses() {
        assert_eq!(
            build_link("HTTPS://jenkins.local:8080/job/x/1/?a=b#c").as_deref(),
            Some("https://jenkins.local:8080/job/x/1/")
        );
        for url in [
            "ftp://host/",
            "https://user:pass@host/",
            "https://:8080/",
            "https:///path",
            "https://host/a b",
            "https://host/<x>",
            "https://[::1/x",
        ] {
            assert_eq!(build_link(url), None, "{url}");
        }
    }

    #[test]
    fn sensitive_titles_are_withheld() {
        let pattern = Regex::new(SENSITIVE_TITLE).unwrap();
        for title in [
            "token: x",
            "use sk-abc",
            "Bearer abc",
            "https://u@h",
            "ghp_abc",
        ] {
            assert!(pattern.is_match(title), "{title}");
        }
        for title in ["risk-free change", "Add notify command"] {
            assert!(!pattern.is_match(title), "{title}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn failure_repeat_and_recovery_share_one_note() {
        let directory = env::temp_dir().join(format!("xtask-notify-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        let kst = FixedOffset::east_opt(9 * 3600).unwrap();
        let build = |commit: &str| Build {
            stage: Some("배포".to_string()),
            commit: Some(commit.to_string()),
            output: None,
            number: Some("7".to_string()),
            url: None,
            now: Utc::now().with_timezone(&kst),
        };
        let first = "a".repeat(40);
        let second = "b".repeat(40);
        let created = record(&directory, "feat/x y", true, &build(&first)).unwrap();
        assert_eq!(created["action"], "실패");
        let note = directory.join(created["note"].as_str().unwrap());
        assert!(
            note.to_str()
                .unwrap()
                .ends_with(" 사서 빌드 실패 feat%2Fx%20y.md")
        );
        assert_eq!(
            record(&directory, "feat/x y", true, &build(&first)).unwrap()["action"],
            "연속 실패"
        );
        assert_eq!(
            record(&directory, "feat/x y", true, &build(&second)).unwrap()["action"],
            "연속 실패"
        );
        assert_eq!(
            record(&directory, "feat/x y", false, &build(&second)).unwrap()["action"],
            "복구"
        );
        assert_eq!(
            record(&directory, "feat/x y", false, &build(&second)).unwrap(),
            json!({ "action": "알림 없음" })
        );
        let text = fs::read_to_string(&note).unwrap();
        assert_eq!(text.matches("다시 실패 · ").count(), 1);
        assert!(text.contains("젠킨스 빌드 · #7 · 주소 확인 불가\n실패 종류 · 업로드 실패\n"));
        assert!(text.lines().last().unwrap().starts_with("복구됨 · "));
        fs::remove_dir_all(&directory).unwrap();
    }
}

use super::*;
use editor_guard::{DENIAL, GuardContext, GuardLimits};
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const REVIEW: &str = "연습 모드 7일 끝, 검토 필요";
const PROMPT: &str = include_str!("../docs/editor.md");
const RULE_NAMES: [&str; 9] = [
    "broken_link",
    "large_document",
    "duplicate_title",
    "missing_footer",
    "external_pile",
    "cleanup_proposal",
    "duplicate_hold",
    "stale_state",
    "contradiction",
];
const TRACKED_COMMANDS: [&str; 4] = [
    "wiki lint",
    "wiki memo --editor",
    "wiki editor-record",
    "wiki editor-report",
];
const REPORT_TOOL: &str = "Bash(wiki editor-report --dry-run)";
const CLAUDE_TIMEOUT: Duration = Duration::from_secs(55 * 60);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(10);
const CLAUDE_FAILED: &str = "편집자 실행 · claude -p · 프로세스 실행 실패";
const DUPLICATE_KEY: &str = "중복된 JSON 키";

#[derive(Serialize)]
struct RunContext {
    wiki_dir: String,
    vault_root: String,
    state_file: String,
    limits: TopicLimits,
    editor: EditorContext,
    date: String,
    review_notice: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    report_state_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    project_codes: Option<Vec<String>>,
}

#[derive(Serialize)]
struct TopicLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    max_topic_chars: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    external_topic: Option<String>,
}

#[derive(Serialize)]
struct EditorContext {
    dry_run: bool,
    max_retracts_per_day: usize,
    rules: RuleLimits,
}

struct RuleLimits(Vec<(&'static str, RuleLimit)>);

impl Serialize for RuleLimits {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(name, limit)| (name, limit)))
    }
}

#[derive(Serialize)]
struct RuleLimit {
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    per_day: Option<i64>,
}

pub struct Stream {
    pub result: Option<Value>,
    pub failures: Vec<(&'static str, String)>,
    pub denials: usize,
}

pub struct Answer {
    pub status: BTreeMap<String, Vec<String>>,
    pub notes: Vec<String>,
}

enum Json {
    Scalar,
    String(String),
    Array(Vec<Json>),
    Object(Vec<(String, Json)>),
}

impl<'de> Deserialize<'de> for Json {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Ordered;
        impl<'de> Visitor<'de> for Ordered {
            type Value = Json;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("JSON")
            }
            fn visit_unit<E>(self) -> Result<Json, E> {
                Ok(Json::Scalar)
            }
            fn visit_bool<E>(self, _: bool) -> Result<Json, E> {
                Ok(Json::Scalar)
            }
            fn visit_i64<E>(self, _: i64) -> Result<Json, E> {
                Ok(Json::Scalar)
            }
            fn visit_u64<E>(self, _: u64) -> Result<Json, E> {
                Ok(Json::Scalar)
            }
            fn visit_f64<E>(self, _: f64) -> Result<Json, E> {
                Ok(Json::Scalar)
            }
            fn visit_str<E>(self, v: &str) -> Result<Json, E> {
                Ok(Json::String(v.into()))
            }
            fn visit_string<E>(self, v: String) -> Result<Json, E> {
                Ok(Json::String(v))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Json, A::Error> {
                let mut items = Vec::new();
                while let Some(item) = seq.next_element()? {
                    items.push(item);
                }
                Ok(Json::Array(items))
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Json, A::Error> {
                let mut fields: Vec<(String, Json)> = Vec::new();
                while let Some((key, value)) = map.next_entry::<String, Json>()? {
                    if fields.iter().any(|(k, _)| *k == key) {
                        return Err(de::Error::custom(DUPLICATE_KEY));
                    }
                    fields.push((key, value));
                }
                Ok(Json::Object(fields))
            }
        }
        deserializer.deserialize_any(Ordered)
    }
}

fn py_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

fn py_strip(s: &str) -> &str {
    s.trim_matches(py_space)
}

fn py_line_break(c: char) -> bool {
    matches!(
        c,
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

fn first_line(s: &str) -> &str {
    s.split(py_line_break).next().unwrap_or("")
}

fn byte_lines(bytes: &[u8]) -> Vec<&[u8]> {
    let mut lines = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' || bytes[i] == b'\r' {
            lines.push(&bytes[start..i]);
            i += if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            start = i;
        } else {
            i += 1;
        }
    }
    if start < bytes.len() {
        lines.push(&bytes[start..]);
    }
    lines
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

fn py_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(true)) => "True".into(),
        Some(Value::Bool(false)) => "False".into(),
        Some(other) => other.to_string(),
    }
}

fn file_name(target: &str) -> String {
    match Path::new(target).components().next_back() {
        Some(std::path::Component::Normal(name)) => name.to_string_lossy().into_owned(),
        Some(std::path::Component::ParentDir) => "..".into(),
        _ => String::new(),
    }
}

fn path_text(path: &Path) -> Result<String> {
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("경로를 문자로 표시할 수 없습니다: {}", path.display()))
}

pub fn review_due(folder: &Path, day: chrono::NaiveDate, notices: &Path) -> Result<bool> {
    let mut names = Vec::new();
    match fs::read_dir(folder) {
        Ok(entries) => {
            for entry in entries {
                let Ok(name) = entry?.file_name().into_string() else {
                    continue;
                };
                let chars: Vec<char> = name.chars().collect();
                if chars.len() == 13 && chars[4] == '-' && chars[7] == '-' && name.ends_with(".md")
                {
                    names.push(name);
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    names.sort();
    let mut first = day;
    for name in names {
        let stem = &name[..name.len() - 3];
        let recorded = stem
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
            .then(|| chrono::NaiveDate::parse_from_str(stem, "%Y-%m-%d").ok())
            .flatten()
            .filter(|d| chrono::Datelike::year(d) >= 1)
            .with_context(|| format!("요약 파일 이름이 날짜가 아닙니다: {name}"))?;
        if recorded > day {
            continue;
        }
        let content = fs::read_to_string(folder.join(&name))?;
        if content.contains("시험 운전: 예") {
            first = first.min(recorded);
        }
        let notice = notices.join(format!("위키 하루 정리 {recorded}.md"));
        if content.contains(REVIEW)
            && notice.is_file()
            && fs::read_to_string(&notice)?.contains(REVIEW)
        {
            return Ok(false);
        }
    }
    Ok((day - first).num_days() >= 6)
}

fn check_items(state: &editor::State) -> Result<()> {
    for (field, table) in [("paragraphs", &state.paragraphs), ("held", &state.held)] {
        for item in table.values() {
            let text = |key: &str| item.get(key).and_then(Value::as_str);
            ensure!(
                item.is_object() && text("rule").is_some() && text("result").is_some(),
                "상태 파일의 {field} 항목에 규칙과 결과가 필요합니다."
            );
            ensure!(
                ["memo", "path"]
                    .iter()
                    .all(|key| item.get(key).is_none_or(Value::is_string)),
                "상태 파일의 {field} 메모와 문서 경로는 문자열이어야 합니다."
            );
            ensure!(
                text("result") != Some("사용자몫")
                    || (text("checked").is_some() && text("note").is_some()),
                "상태 파일의 사용자몫 항목에 checked와 note가 필요합니다."
            );
        }
    }
    Ok(())
}

fn snapshot(file: &Path, failures: &mut Vec<String>) -> Option<editor::State> {
    match editor::read(file).and_then(|state| check_items(&state).map(|()| state)) {
        Ok(state) => Some(state),
        Err(e) => {
            failures.push(format!("상태 확인 · 편집자 상태 파일 읽기 · {e}"));
            None
        }
    }
}

fn exit_number(status: std::process::ExitStatus) -> i32 {
    use std::os::unix::process::ExitStatusExt;
    status
        .code()
        .or_else(|| status.signal().map(|s| -s))
        .unwrap_or(-1)
}

fn invoke(wiki: &str, dir: &Path, args: &[&str]) -> Result<Value, String> {
    let run = Command::new(wiki)
        .args(args)
        .current_dir(dir)
        .output()
        .map_err(|e| e.to_string())?;
    let decode = |bytes: Vec<u8>| String::from_utf8(bytes).map_err(|e| e.to_string());
    let code = exit_number(run.status);
    if code != 0 {
        let stderr = decode(run.stderr)?;
        let stdout = decode(run.stdout)?;
        let output = match py_strip(&stderr) {
            "" => py_strip(&stdout),
            text => text,
        };
        let detail = serde_json::from_str::<Value>(output)
            .ok()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        if args[0] == "editor-report" && truthy(detail.get("errors")) {
            return Ok(detail);
        }
        let reason = match detail["error"]["what"].as_str() {
            Some(what) if !what.is_empty() => what.to_owned(),
            _ if !output.is_empty() => output.to_owned(),
            _ => format!("종료 {code}"),
        };
        return Err(first_line(&reason).to_owned());
    }
    serde_json::from_str(&decode(run.stdout)?).map_err(|e| e.to_string())
}

pub fn claude(command: &mut Command, timeout: Duration) -> (Vec<u8>, Option<String>) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return (Vec::new(), Some(CLAUDE_FAILED.into()));
    };
    let mut stdout = child.stdout.take().expect("piped stdout");
    let collected = Arc::new(Mutex::new(Vec::new()));
    let (done, drained) = mpsc::channel();
    std::thread::spawn({
        let collected = Arc::clone(&collected);
        move || {
            let mut chunk = [0u8; 65536];
            while let Ok(n @ 1..) = io::Read::read(&mut stdout, &mut chunk) {
                collected.lock().unwrap().extend_from_slice(&chunk[..n]);
            }
            let _ = done.send(());
        }
    });
    let deadline = Instant::now() + timeout;
    let mut finished = false;
    let mut status = None;
    let failure = loop {
        finished = finished || !matches!(drained.try_recv(), Err(mpsc::TryRecvError::Empty));
        if status.is_none() {
            status = child.try_wait().ok().flatten();
        }
        if let (true, Some(status)) = (finished, status) {
            let code = exit_number(status);
            break (code != 0).then(|| format!("{CLAUDE_FAILED} ({code})"));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            if !finished {
                let _ = drained.recv_timeout(DRAIN_TIMEOUT);
            }
            break Some("편집자 실행 · claude -p · 실행 시간 초과".into());
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let stream = std::mem::take(&mut *collected.lock().unwrap());
    (stream, failure)
}

pub fn stream_results(stream: &[u8]) -> Stream {
    let id = |value: Option<&Value>| value.cloned().unwrap_or(Value::Null).to_string();
    let mut result = None;
    let mut denied = HashSet::new();
    let mut commands: HashMap<String, &'static str> = HashMap::new();
    let mut failures = Vec::new();
    for line in byte_lines(stream) {
        let Ok(Value::Object(event)) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        let kind = event.get("type").and_then(Value::as_str);
        if kind == Some("result") {
            result = Some(Value::Object(event.clone()));
        }
        if kind == Some("system")
            && event.get("subtype").and_then(Value::as_str) == Some("permission_denied")
        {
            let key = if truthy(event.get("tool_use_id")) {
                id(event.get("tool_use_id"))
            } else {
                format!("event {}", denied.len())
            };
            denied.insert(key);
        }
        let Some(content) = event
            .get("message")
            .and_then(Value::as_object)
            .and_then(|m| m.get("content"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for block in content.iter().filter_map(Value::as_object) {
            let kind = block.get("type").and_then(Value::as_str);
            if kind == Some("tool_use") && block.get("name").and_then(Value::as_str) == Some("Bash")
            {
                let command = block
                    .get("input")
                    .and_then(|i| i.get("command"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let label = TRACKED_COMMANDS
                    .into_iter()
                    .find(|label| command == *label || command.starts_with(&format!("{label} ")));
                if let (Some(label), Some(tool)) = (label, block.get("id")) {
                    commands.insert(id(Some(tool)), label);
                }
            }
            if kind == Some("tool_result") && truthy(block.get("is_error")) {
                let content = match block.get("content") {
                    Some(Value::Array(parts)) => Some(
                        parts
                            .iter()
                            .filter_map(|p| p.get("text").and_then(Value::as_str))
                            .collect::<Vec<_>>()
                            .join("\n"),
                    ),
                    Some(Value::String(text)) => Some(text.clone()),
                    _ => None,
                };
                let tool = id(block.get("tool_use_id"));
                if content.as_deref().is_some_and(|c| c.contains(DENIAL)) {
                    denied.insert(tool.clone());
                }
                let Some(label) = commands.remove(&tool) else {
                    continue;
                };
                let first = content
                    .as_deref()
                    .map(py_strip)
                    .filter(|c| !c.is_empty())
                    .map(|c| first_line(c).chars().take(500).collect())
                    .unwrap_or_else(|| "명령 실행 실패".to_string());
                failures.push((label, first));
            }
        }
    }
    if let Some(denials) = result
        .as_ref()
        .and_then(|r| r.get("permission_denials"))
        .and_then(Value::as_array)
    {
        for denial in denials {
            if truthy(denial.get("tool_use_id")) {
                denied.insert(id(denial.get("tool_use_id")));
            }
        }
    }
    Stream {
        result,
        failures,
        denials: denied.len(),
    }
}

pub fn final_answer(event: Option<&Value>, codes: &[String]) -> Result<Answer, String> {
    let event = event.ok_or("결과 이벤트 없음")?;
    if event.get("subtype").and_then(Value::as_str) != Some("success")
        || truthy(event.get("is_error"))
    {
        return Err(py_text(event.get("subtype")));
    }
    let raw = event
        .get("result")
        .and_then(Value::as_str)
        .ok_or("결과 문자열 없음")?;
    let mut lines: Vec<&str> = py_strip(raw).split('\n').collect();
    if lines.len() >= 2
        && matches!(lines[0].trim_end_matches('\r'), "```" | "```json")
        && lines.last() == Some(&"```")
    {
        lines = lines[1..lines.len() - 1].to_vec();
    }
    let answer: Json = serde_json::from_str(&lines.join("\n")).map_err(|e| {
        if e.is_data() {
            DUPLICATE_KEY.to_string()
        } else {
            e.to_string()
        }
    })?;
    let fields = match answer {
        Json::Object(fields)
            if fields.len() == 2
                && fields.iter().any(|(k, _)| k == "status")
                && fields.iter().any(|(k, _)| k == "notes") =>
        {
            fields
        }
        _ => return Err("status와 notes가 필요합니다.".into()),
    };
    let mut status_rows = None;
    let mut note_rows = None;
    for (key, value) in fields {
        if key == "status" {
            status_rows = Some(value);
        } else {
            note_rows = Some(value);
        }
    }
    let expected: BTreeSet<&str> = codes.iter().map(String::as_str).collect();
    let status_rows = match status_rows {
        Some(Json::Object(rows))
            if rows
                .iter()
                .map(|(k, _)| k.as_str())
                .collect::<BTreeSet<_>>()
                == expected =>
        {
            rows
        }
        _ => return Err("코드 집합 불일치".into()),
    };
    let mut status = BTreeMap::new();
    for (code, rows) in status_rows {
        let Json::Array(rows) = rows else {
            return Err(format!("코드 {code} 세 줄 아님"));
        };
        if rows.len() != 3 {
            return Err(format!("코드 {code} 세 줄 아님"));
        }
        let mut lines = Vec::new();
        for row in rows {
            let Json::String(row) = row else {
                return Err(format!("코드 {code} 상태 줄 형식 오류"));
            };
            let stripped = py_strip(&row);
            if !(1..=200).contains(&stripped.chars().count())
                || row
                    .chars()
                    .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
            {
                return Err(format!("코드 {code} 상태 줄 형식 오류"));
            }
            lines.push(stripped.to_owned());
        }
        status.insert(code, lines);
    }
    let notes = match note_rows {
        Some(Json::Array(notes)) if notes.len() <= 10 => notes,
        _ => return Err("참고는 10줄 이하 배열이어야 합니다.".into()),
    };
    let mut kept = Vec::new();
    for note in notes {
        let Json::String(note) = note else {
            return Err("참고 줄 형식 오류".into());
        };
        let stripped = py_strip(&note);
        if !(1..=300).contains(&stripped.chars().count())
            || stripped.starts_with('#')
            || note.contains(py_line_break)
        {
            return Err("참고 줄 형식 오류".into());
        }
        kept.push(stripped.to_owned());
    }
    Ok(Answer {
        status,
        notes: kept,
    })
}

fn text_of<'a>(item: &'a Value, key: &str) -> &'a str {
    item.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn pending_lines(
    after: Option<&editor::State>,
    owed: Option<&[Value]>,
    board: bool,
    held: &[Value],
) -> Vec<String> {
    let empty = BTreeMap::new();
    let state = after.map_or(&empty, |s| &s.held);
    let reasons: HashMap<String, &str> = held
        .iter()
        .map(|item| {
            (
                format!("inbox/보류/{}", py_text(item.get("name"))),
                text_of(item, "reason"),
            )
        })
        .collect();
    let mut lines = Vec::new();
    let targets: Vec<(String, String)> = match owed {
        None => {
            if after.is_none() {
                lines.push("- 상태 파일 읽기 실패로 미확인".to_string());
            }
            state
                .iter()
                .filter(|(_, item)| text_of(item, "result") == "사용자몫")
                .map(|(key, _)| (key.clone(), String::new()))
                .collect()
        }
        Some(owed) => owed
            .iter()
            .map(|item| {
                (
                    text_of(item, "target").to_owned(),
                    text_of(item, "label").to_owned(),
                )
            })
            .collect(),
    };
    for (target, label) in targets {
        let user_note = state
            .get(&target)
            .filter(|item| text_of(item, "result") == "사용자몫")
            .map(|item| text_of(item, "note"));
        let outside_reason = reasons.get(&target).copied().unwrap_or("");
        let reason = match user_note {
            Some(note) if owed.is_none() || target.starts_with("inbox/보류/") => note.to_owned(),
            _ if outside_reason.starts_with("외부 수정 · ") => outside_reason.to_owned(),
            _ => {
                lines.push(format!("- {label} ({target})"));
                continue;
            }
        };
        let name = file_name(&target);
        lines.push(format!("- {name}: {reason}"));
        lines.push(format!(
            "  → 로컬 세션에서 \"위키 판정: {name} 반영\" 또는 \"위키 판정: {name} 버림\""
        ));
    }
    if board && owed.is_none() {
        lines.push("- 보고판 미확인".into());
    }
    if lines.is_empty() {
        lines.push("- 없음".into());
    }
    lines
}

pub struct Day<'a> {
    pub day: chrono::NaiveDate,
    pub practice: bool,
    pub lint: &'a str,
    pub before: Option<&'a editor::State>,
    pub after: Option<&'a editor::State>,
    pub candidate: &'a str,
    pub due: bool,
    pub failures: &'a [String],
    pub notes: &'a [String],
    pub pending: &'a [String],
}

pub fn summary(d: &Day) -> String {
    let mut processing = "미확인".to_string();
    let mut cleanup = "미확인".to_string();
    let mut memos = Vec::new();
    match (d.before, d.after) {
        (Some(before), Some(after)) => {
            let mut counts: BTreeMap<&str, HashMap<&str, usize>> = BTreeMap::new();
            let mut proposals: HashMap<&str, usize> = HashMap::new();
            let mut by_memo: BTreeMap<&str, Vec<(&str, &Value)>> = BTreeMap::new();
            for (field, now, then) in [
                ("paragraphs", &after.paragraphs, &before.paragraphs),
                ("held", &after.held, &before.held),
            ] {
                for (key, item) in now {
                    if then.get(key) == Some(item) {
                        continue;
                    }
                    let (rule, result) = (text_of(item, "rule"), text_of(item, "result"));
                    *counts.entry(rule).or_default().entry(result).or_default() += 1;
                    if field == "held" && rule == "cleanup_proposal" {
                        *proposals.entry(result).or_default() += 1;
                    }
                    let memo = text_of(item, "memo");
                    if !memo.is_empty() {
                        by_memo.entry(memo).or_default().push((key, item));
                    }
                }
            }
            let count = |n: &HashMap<&str, usize>, k: &str| n.get(k).copied().unwrap_or(0);
            processing = counts
                .iter()
                .map(|(rule, n)| {
                    format!(
                        "{rule} 대체 {} · 철회 {} · 판정 불가 {}",
                        count(n, "대체"),
                        count(n, "철회"),
                        count(n, "판정불가")
                    )
                })
                .collect::<Vec<_>>()
                .join(" / ");
            if processing.is_empty() {
                processing = "없음".into();
            }
            cleanup = format!(
                "확인 {} · 반영 {} · 틀림 {} · 사용자 몫 {}",
                proposals.values().sum::<usize>(),
                count(&proposals, "반영"),
                count(&proposals, "틀림"),
                count(&proposals, "사용자몫")
            );
            for (memo, entries) in by_memo {
                let refs = entries
                    .iter()
                    .filter(|(_, item)| matches!(text_of(item, "result"), "대체" | "철회"))
                    .map(|(key, _)| *key)
                    .collect::<Vec<_>>()
                    .join(", ");
                let mut paths: Vec<&str> = Vec::new();
                for (_, item) in &entries {
                    let path = text_of(item, "path");
                    if !path.is_empty() && !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                memos.push(format!(
                    "- {} · {} · {refs} ({})",
                    file_name(memo),
                    text_of(entries[0].1, "rule"),
                    paths.join(", ")
                ));
            }
        }
        _ => memos.push("- 상태 파일 읽기 실패로 미확인".into()),
    }
    let mut lines = vec![
        format!("# 위키 하루 정리 {}", d.day),
        format!("시험 운전: {}", if d.practice { "예" } else { "아니오" }),
        format!("lint: {}", d.lint),
        format!("처리: {processing}"),
        format!("정리 제안: {cleanup}"),
    ];
    if !d.candidate.is_empty() {
        lines.push(d.candidate.into());
    }
    if d.due {
        lines.extend(["".into(), REVIEW.into()]);
    }
    lines.extend(["".into(), "## 올린 메모".into()]);
    if memos.is_empty() {
        memos.push("- 없음".into());
    }
    lines.extend(memos);
    lines.extend(["".into(), "## 사용자 몫".into()]);
    lines.extend(d.pending.iter().cloned());
    lines.extend(["".into(), "## 실패".into()]);
    if d.failures.is_empty() {
        lines.push("- 없음".into());
    }
    lines.extend(d.failures.iter().map(|f| format!("- {f}")));
    if !d.notes.is_empty() {
        lines.extend(["".into(), "## 참고".into()]);
        lines.extend(d.notes.iter().map(|n| format!("- {n}")));
    }
    lines.join("\n")
}

fn home_path(text: &str) -> Result<PathBuf> {
    Ok(match text.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            PathBuf::from(env::var("HOME").context("홈 폴더 누락")?)
                .join(rest.trim_start_matches('/'))
        }
        _ => PathBuf::from(text),
    })
}

fn wiki_command(doc: &DocumentMut) -> Result<String> {
    use std::os::unix::fs::PermissionsExt;
    let dir = doc
        .get("update")
        .and_then(|u| u.get("bin_dir"))
        .and_then(|v| v.as_str())
        .unwrap_or("~/.local/bin");
    let installed = home_path(dir)?.join("wiki");
    let runnable =
        fs::metadata(&installed).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
    if runnable {
        path_text(&installed)
    } else {
        Ok("wiki".into())
    }
}

fn run_context(
    c: &Config,
    doc: &DocumentMut,
    day: chrono::NaiveDate,
    due: bool,
) -> Result<RunContext> {
    let limits = doc.get("limits");
    let rules = doc.get("editor").and_then(|e| e.get("rules"));
    let report = c.report.as_ref();
    Ok(RunContext {
        wiki_dir: path_text(&c.wiki)?,
        vault_root: match doc.get("vault_root").and_then(|v| v.as_str()) {
            Some(raw) => raw.to_owned(),
            None => path_text(&c.vault_root)?,
        },
        state_file: path_text(&c.editor.state_file)?,
        limits: TopicLimits {
            max_topic_chars: limits
                .and_then(|l| l.get("max_topic_chars"))
                .and_then(|v| v.as_integer()),
            external_topic: limits
                .and_then(|l| l.get("external_topic"))
                .and_then(|v| v.as_str())
                .map(str::to_owned),
        },
        editor: EditorContext {
            dry_run: c.editor.dry_run,
            max_retracts_per_day: c.editor.max_retracts,
            rules: RuleLimits(
                RULE_NAMES
                    .into_iter()
                    .filter_map(|name| {
                        let rule = rules?.get(name)?;
                        Some((
                            name,
                            RuleLimit {
                                enabled: rule.get("enabled").and_then(|v| v.as_bool()),
                                per_day: rule.get("per_day").and_then(|v| v.as_integer()),
                            },
                        ))
                    })
                    .collect(),
            ),
        },
        date: day.to_string(),
        review_notice: if due { REVIEW } else { "" },
        report_state_file: report.map(|r| path_text(&r.state_file)).transpose()?,
        project_codes: report.map(|r| {
            r.projects
                .iter()
                .map(|p| p.code.clone())
                .chain([r.unclassified.code.clone()])
                .collect()
        }),
    })
}

fn guard_context(c: &Config, doc: &DocumentMut) -> Result<GuardContext> {
    let limits = doc.get("limits");
    Ok(GuardContext {
        wiki_dir: path_text(&c.wiki)?,
        state_file: path_text(&c.editor.state_file)?,
        report_state_file: c
            .report
            .as_ref()
            .map(|r| path_text(&r.state_file))
            .transpose()?,
        limits: GuardLimits {
            private_folder: limits
                .and_then(|l| l.get("private_folder"))
                .and_then(|v| v.as_str())
                .map(str::to_owned),
            never_send: limits
                .and_then(|l| l.get("never_send"))
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
        },
    })
}

pub fn run(cmd: &Cmd, claude_args: &[String]) -> Result<ExitCode> {
    let c = config(cmd).map_err(|e| remedy::assign(e, Fix::Config))?;
    let doc = fs::read_to_string(config_path()?)?
        .parse::<DocumentMut>()
        .map_err(|_| anyhow::anyhow!("설정 TOML 형식 오류"))?;
    let state = c.editor.state_file.clone();
    let dir = state
        .parent()
        .context("편집자 상태 폴더가 없습니다")?
        .to_path_buf();
    fs::create_dir_all(&dir)
        .map_err(|e| anyhow::anyhow!("상태 폴더 {} 생성 실패: {e}", dir.display()))?;
    let run = editor::run_lock_file(&c)?;
    run.lock()?;
    let practice = c.editor.dry_run;
    let day = kst().date_naive();
    let notices = c.vault_root.join(&c.editor.notice_dir);
    let due = practice && review_due(&dir.join("summaries"), day, &notices)?;
    let context = run_context(&c, &doc, day, due)?;
    let wiki = wiki_command(&doc)?;
    let hook = format!(
        "{} || exit 2",
        shlex::try_join([wiki.as_str(), "editor-guard"])
            .context("wiki 실행 파일 경로 인용 실패")?
    );
    let permissions = json!({"disableClaudeAiConnectors":true,"hooks":{"PreToolUse":[{"matcher":".*","hooks":[{"type":"command","command":hook}]}]}});
    let mut extra_dirs = Vec::new();
    if let Some(report) = &c.report
        && let Some(parent) = report.state_file.parent()
        && parent != dir
        && parent.is_dir()
    {
        extra_dirs.push(path_text(parent)?);
    }
    let mut command = Command::new("claude");
    command
        .current_dir(&dir)
        .env(
            "WIKI_EDITOR_CONTEXT",
            serde_json::to_string(&guard_context(&c, &doc)?)?,
        )
        .args(["-p", PROMPT])
        .args(
            claude_args
                .iter()
                .filter(|arg| c.report.is_some() || *arg != REPORT_TOOL),
        )
        .args([
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--add-dir",
        ])
        .args([
            path_text(&c.wiki.join("wiki"))?,
            path_text(&c.wiki.join("raw"))?,
        ])
        .args(&extra_dirs)
        .args([
            "--setting-sources",
            "",
            "--settings",
            &permissions.to_string(),
        ])
        .args(["--no-session-persistence", "--append-system-prompt"])
        .arg(serde_json::to_string(&context)?)
        .args(["--output-format", "stream-json", "--verbose"]);
    let codes = context.project_codes.clone().unwrap_or_default();
    let invoke = |args: &[&str]| invoke(&wiki, &dir, args);

    let mut failures = Vec::new();
    let before = snapshot(&state, &mut failures);
    let lint = match invoke(&["lint"]).and_then(|v| {
        let mut counts = BTreeMap::<String, usize>::new();
        for finding in v["findings"].as_array().ok_or("findings 없음")? {
            let rule = finding["rule"].as_str().ok_or("rule 없음")?;
            *counts.entry(rule.to_owned()).or_default() += 1;
        }
        Ok(counts)
    }) {
        Ok(counts) if counts.is_empty() => "없음".to_string(),
        Ok(counts) => counts
            .iter()
            .map(|(rule, n)| format!("{rule} {n}"))
            .collect::<Vec<_>>()
            .join(" · "),
        Err(e) => {
            failures.push(format!("lint · wiki lint · {e}"));
            "미확인".to_string()
        }
    };
    let (stream, claude_failure) = claude(&mut command, CLAUDE_TIMEOUT);
    fs::write(dir.join("last-run.jsonl"), &stream)?;
    failures.extend(claude_failure.iter().cloned());
    let parsed = stream_results(&stream);
    let answer = match final_answer(parsed.result.as_ref(), &codes) {
        Ok(answer) => Some(answer),
        Err(e) => {
            failures.push(format!("모델 답 · 마지막 답 · 모델 답 형식 오류: {e}"));
            None
        }
    };
    let mut notes = answer.as_ref().map(|a| a.notes.clone()).unwrap_or_default();
    let after = snapshot(&state, &mut failures);
    failures.extend(
        parsed
            .failures
            .iter()
            .map(|(command, reason)| format!("명령 실행 · {command} · {reason}")),
    );
    if parsed.denials > 0 {
        failures.push(format!("가드 거부 · {}건", parsed.denials));
    }
    let mut candidate = String::new();
    let mut owed = None;
    if c.report.is_some() {
        let last_status = dir.join("last-status.json");
        let board = (|| -> Result<Value, String> {
            if let Some(answer) = &answer {
                let draft = dir.join("last-status.tmp");
                let text = serde_json::to_string(&answer.status).map_err(|e| e.to_string())?;
                fs::write(&draft, text).map_err(|e| e.to_string())?;
                fs::rename(&draft, &last_status).map_err(|e| e.to_string())?;
            }
            let status_file = path_text(&last_status).map_err(|e| e.to_string())?;
            if last_status.exists() {
                invoke(&["editor-report", "--status-file", &status_file])
            } else {
                invoke(&["editor-report"])
            }
        })();
        match board {
            Ok(board) => {
                if truthy(board.get("errors")) {
                    let failure = &board["errors"][0];
                    failures.push(format!(
                        "보고판 · wiki editor-report · {} · {}",
                        py_text(failure.get("file")),
                        py_text(failure.get("error"))
                    ));
                } else {
                    owed = Some(
                        board["projects"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .flat_map(|p| p["owed"].as_array().into_iter().flatten().cloned())
                            .collect::<Vec<_>>(),
                    );
                }
                let group = &board["unclassified"];
                if truthy(group.get("alert")) {
                    let docs = group["docs"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|d| py_text(Some(d)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    candidate = format!(
                        "프로젝트 표 후보: {docs} (미분류 문단 {}개)",
                        py_text(group.get("paragraphs"))
                    );
                }
            }
            Err(e) => failures.push(format!("보고판 · wiki editor-report · {e}")),
        }
    }
    let today = day.to_string();
    let (held, external) = match invoke(&["held"]).and_then(|v| {
        v["held"]
            .as_array()
            .cloned()
            .ok_or_else(|| "held 목록 없음".to_string())
    }) {
        Ok(held) => {
            let external = held.iter().any(|item| {
                text_of(item, "reason").starts_with("외부 수정 · ")
                    && text_of(item, "held_at").starts_with(&today)
            });
            (held, external)
        }
        Err(e) => {
            failures.push(format!("상태 확인 · wiki held · {e}"));
            (Vec::new(), false)
        }
    };
    let new_pending = after.as_ref().is_some_and(|s| {
        s.held.values().any(|item| {
            text_of(item, "result") == "사용자몫" && text_of(item, "checked").starts_with(&today)
        })
    });
    let pending = pending_lines(after.as_ref(), owed.as_deref(), c.report.is_some(), &held);
    let draft = dir.join("summary-draft.md");
    let draft_text = path_text(&draft)?;
    loop {
        let text = summary(&Day {
            day,
            practice,
            lint: &lint,
            before: before.as_ref(),
            after: after.as_ref(),
            candidate: &candidate,
            due,
            failures: &failures,
            notes: &notes,
            pending: &pending,
        });
        fs::write(&draft, text)?;
        let mut args = vec!["editor-notice", "--file", draft_text.as_str()];
        if !failures.is_empty() || due || external || new_pending {
            args.push("--notify");
        }
        match invoke(&args) {
            Ok(_) => break,
            Err(e) => {
                let failure = format!("요약 저장 · wiki editor-notice · {e}");
                if notes.is_empty() {
                    eprintln!("{failure}");
                    return Ok(ExitCode::FAILURE);
                }
                failures.push(failure);
                notes.clear();
            }
        }
    }
    let failed =
        claude_failure.is_some() || before.is_none() || after.is_none() || answer.is_none();
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timed(script: &str) -> (Duration, Vec<u8>, Option<String>) {
        let started = Instant::now();
        let (stream, failure) = claude(
            Command::new("sh").args(["-c", script]),
            Duration::from_secs(1),
        );
        (started.elapsed(), stream, failure)
    }

    #[test]
    fn timeout_kills_the_child_and_keeps_its_output() {
        let (elapsed, stream, failure) = timed("echo first; exec sleep 30");
        assert!(elapsed < Duration::from_secs(5), "{elapsed:?}");
        assert_eq!(stream, b"first\n");
        assert_eq!(
            failure.as_deref(),
            Some("편집자 실행 · claude -p · 실행 시간 초과")
        );
    }

    #[test]
    fn timeout_does_not_wait_for_a_grandchild_holding_stdout() {
        let (elapsed, stream, failure) = timed("echo first; sleep 30 & sleep 30");
        assert!(elapsed < Duration::from_secs(1 + 10 + 2), "{elapsed:?}");
        assert_eq!(stream, b"first\n");
        assert_eq!(
            failure.as_deref(),
            Some("편집자 실행 · claude -p · 실행 시간 초과")
        );
    }

    #[test]
    fn exit_code_is_reported() {
        let (_, stream, failure) = timed("echo out; exit 3");
        assert_eq!(stream, b"out\n");
        assert_eq!(
            failure.as_deref(),
            Some("편집자 실행 · claude -p · 프로세스 실행 실패 (3)")
        );
    }

    fn answer(result: &str) -> Result<Answer, String> {
        let event = json!({"type":"result","subtype":"success","is_error":false,"result":result});
        final_answer(Some(&event), &["A".into(), "B".into()])
    }

    #[test]
    fn final_answer_rules() {
        let rows = r#"["하나","둘","셋"]"#;
        let good = format!(r#"{{"status":{{"A":{rows},"B":{rows}}},"notes":["참고"]}}"#);
        let parsed = answer(&format!("```json\n{good}\n```")).unwrap();
        assert_eq!(parsed.notes, ["참고"]);
        assert_eq!(parsed.status["B"], ["하나", "둘", "셋"]);
        let cases = [
            (
                format!(r#"{{"status":{{"A":{rows}}},"notes":[]}}"#),
                "코드 집합 불일치",
            ),
            (
                r#"{"status":{"B":["x"],"A":["y"]},"notes":[]}"#.to_string(),
                "코드 B 세 줄 아님",
            ),
            (
                format!(r#"{{"status":{{"A":{rows},"B":{rows}}},"notes":[],"notes":[]}}"#),
                DUPLICATE_KEY,
            ),
            (
                format!(r#"{{"status":{{"A":{rows},"B":{{"x":1,"x":2}}}},"notes":[]}}"#),
                DUPLICATE_KEY,
            ),
            (
                format!(r#"{{"status":{{"A":{rows},"B":{rows}}},"notes":["한\u001e줄"]}}"#),
                "참고 줄 형식 오류",
            ),
            (
                format!(r##"{{"status":{{"A":{rows},"B":{rows}}},"notes":["# 제목"]}}"##),
                "참고 줄 형식 오류",
            ),
            (
                format!(r#"{{"status":{{"A":["\u001f","둘","셋"],"B":{rows}}},"notes":[]}}"#),
                "코드 A 상태 줄 형식 오류",
            ),
        ];
        for (text, expected) in cases {
            assert_eq!(answer(&text).err().as_deref(), Some(expected), "{text}");
        }
        let missing = json!({"type":"result","is_error":false,"result":"{}"});
        assert_eq!(
            final_answer(Some(&missing), &[]).err().as_deref(),
            Some("None")
        );
    }
}

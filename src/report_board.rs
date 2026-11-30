use super::*;
use crate::report::{Project, Report, project_of};
use crate::report_notes::{self as notes, Counts};
use std::collections::{BTreeMap, BTreeSet};
use std::time::SystemTime;

type Time = chrono::DateTime<FixedOffset>;
type StatusLines = BTreeMap<String, [String; 3]>;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Status {
    Unread,
    InProgress,
    Completed,
    Archived,
}

impl Status {
    fn name(self) -> &'static str {
        match self {
            Self::Unread => "unread",
            Self::InProgress => "inProgress",
            Self::Completed => "completed",
            Self::Archived => "archived",
        }
    }

    fn open(self) -> bool {
        matches!(self, Self::Unread | Self::InProgress)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Card {
    number: String,
    file: String,
    status: Status,
    practice: bool,
    created: String,
    completed_date: Option<String>,
    reopened: Vec<String>,
    archived_by: Option<String>,
    judged_at: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Registry {
    version: u8,
    next: BTreeMap<String, usize>,
    tasks: BTreeMap<String, Card>,
    last_run: Option<String>,
    last_totals: Counts,
}

impl Registry {
    fn read(file: &Path) -> Result<Self> {
        if !file.try_exists()? {
            return Ok(Self {
                version: 1,
                next: BTreeMap::new(),
                tasks: BTreeMap::new(),
                last_run: None,
                last_totals: Counts::default(),
            });
        }
        storage::plain(file)?;
        let state: Self = serde_json::from_slice(&fs::read(file)?).with_context(|| {
            format!("보고판 상태 파일 {}의 JSON을 확인하십시오", file.display())
        })?;
        ensure!(state.version == 1, "보고판 상태 version을 확인하십시오");
        Ok(state)
    }
}

#[derive(Default, Serialize)]
struct Changes {
    created: Vec<String>,
    progressed: Vec<String>,
    completed: Vec<String>,
    archived: Vec<Value>,
    reverted: Vec<Value>,
    reopened: Vec<String>,
}

impl Changes {
    fn include(&mut self, other: Self) {
        self.created.extend(other.created);
        self.progressed.extend(other.progressed);
        self.completed.extend(other.completed);
        self.archived.extend(other.archived);
        self.reverted.extend(other.reverted);
        self.reopened.extend(other.reopened);
    }
}

pub fn daily_totals(file: &Path, now: Time) -> Result<Option<Counts>> {
    let registry = Registry::read(file)?;
    let Some(last) = registry.last_run else {
        return Ok(None);
    };
    let at = Time::parse_from_rfc3339(&last).with_context(|| {
        format!(
            "보고판 상태 {}의 last_run 시각을 확인하십시오",
            file.display()
        )
    })?;
    Ok(
        (at.with_timezone(now.offset()).date_naive() == now.date_naive())
            .then_some(registry.last_totals),
    )
}

#[derive(Default)]
struct Activity {
    counts: Counts,
    docs: BTreeMap<String, usize>,
    sources: BTreeSet<String>,
    held: BTreeSet<String>,
    rules: BTreeMap<String, usize>,
    states: BTreeMap<String, usize>,
    meetings: Vec<(Time, String)>,
    decisions: Vec<(Time, String)>,
    owed: Vec<notes::Owed>,
}

struct WikiData {
    titles: BTreeMap<String, String>,
    paragraphs: Vec<paragraph::Paragraph>,
    held: BTreeMap<String, Value>,
}

impl WikiData {
    fn read(c: &Config, db: &rusqlite::Connection) -> Result<Self> {
        let mut titles = db
            .prepare("SELECT path,title FROM files WHERE excluded IS NULL")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<BTreeMap<String, String>>>()?;
        titles.retain(|path, _| !c.denies_body(path));
        let mut paragraphs = Vec::new();
        let mut stmt =
            db.prepare("SELECT record FROM paragraphs WHERE id != '' ORDER BY file,rowid")?;
        for raw in stmt.query_map([], |row| row.get::<_, String>(0))? {
            let p: paragraph::Paragraph = serde_json::from_str(&raw?)?;
            if titles.contains_key(&p.path) {
                paragraphs.push(p);
            }
        }
        let mut held = BTreeMap::new();
        for item in catalog::held(c, None)?["held"]
            .as_array()
            .context("보류 목록 누락")?
        {
            let name = item["name"].as_str().context("보류 이름 누락")?;
            let detail = if item.get("withheld").is_some() {
                item.clone()
            } else {
                catalog::held(c, Some(name))?
            };
            held.insert(format!("inbox/보류/{name}"), detail);
        }
        Ok(Self {
            titles,
            paragraphs,
            held,
        })
    }

    fn title<'a>(&'a self, path: &'a str) -> &'a str {
        self.titles
            .get(path)
            .map(String::as_str)
            .or_else(|| {
                self.held.get(path).and_then(|h| {
                    h["header"]["제목"]
                        .as_str()
                        .or(h["header"]["title"].as_str())
                })
            })
            .unwrap_or_else(|| stem(path))
    }

    fn project<'a>(&self, report: &'a Report, rule: &str, path: &str) -> (&'a str, &'a str) {
        let source = match rule {
            "no_project" | "cleanup_proposal" => "",
            "external_edit" => self
                .held
                .get(path)
                .and_then(|h| h["header"]["대상"].as_str())
                .unwrap_or(""),
            "duplicate_hold" => self
                .held
                .get(path)
                .and_then(|h| h["reason"].as_str())
                .and_then(|r| lint::duplicate_targets(r).first().map(|(_, doc)| *doc))
                .unwrap_or(""),
            _ => path,
        };
        identity(report, project_of(report, source, None))
    }
}

fn identity<'a>(report: &'a Report, project: Option<&'a Project>) -> (&'a str, &'a str) {
    project.map_or(
        (&report.unclassified.code, &report.unclassified.name),
        |p| (&p.code, &p.name),
    )
}

fn stem(path: &str) -> &str {
    Path::new(path)
        .file_stem()
        .and_then(|v| v.to_str())
        .unwrap_or(path)
}

fn rule_name(rule: &str) -> Result<&'static str> {
    lint::RULES
        .iter()
        .find(|(r, _)| *r == rule)
        .map(|(_, label)| *label)
        .with_context(|| format!("보고판 상태의 규칙을 확인하십시오: {rule}"))
}

fn card_file(project: &str, number: &str, label: &str, title: &str) -> String {
    let mut name = format!("{number} {label} - ");
    let title_limit = 120 - name.chars().count() - 3;
    for ch in title.chars().take(title_limit) {
        let ch = if ch.is_control() || r#"\/:*?"<>|"#.contains(ch) {
            '_'
        } else {
            ch
        };
        if name.len() + ch.len_utf8() + 3 > 255 {
            break;
        }
        name.push(ch);
    }
    format!("{project}/태스크/{name}.md")
}

fn lock(file: &Path, dry: bool) -> Result<Option<fs::File>> {
    let path = file.with_added_extension("lock");
    if dry && !path.try_exists()? {
        return Ok(None);
    }
    if !dry {
        let dir = path.parent().context("보고판 상태 폴더가 없습니다")?;
        fs::create_dir_all(dir)
            .with_context(|| format!("상태 폴더 {} 생성 실패", dir.display()))?;
    }
    if path.try_exists()? {
        storage::plain(&path)?;
    }
    let lock = fs::OpenOptions::new()
        .create(!dry)
        .truncate(false)
        .read(true)
        .write(!dry)
        .open(&path)
        .with_context(|| format!("보고판 상태 잠금 {} 열기 실패", path.display()))?;
    if dry {
        lock.try_lock_shared()
    } else {
        lock.try_lock()
    }
    .map_err(|e| anyhow::anyhow!("보고판을 만드는 중, 잠시 뒤 다시 실행하십시오: {e}"))?;
    Ok(Some(lock))
}

fn status_lines(report: &Report, raw: Option<&str>) -> Result<StatusLines> {
    let Some(raw) = raw else {
        return Ok(StatusLines::new());
    };
    let lines: StatusLines = serde_json::from_str(raw).context(
        r#"지금 상태 JSON 형식 오류: 코드별 문자열 세 개의 배열. 예 {"LIB":["…","…","없음"]}"#,
    )?;
    for (code, lines) in &lines {
        ensure!(
            code == &report.unclassified.code || report.projects.iter().any(|p| &p.code == code),
            "알 수 없는 프로젝트 코드: {code}"
        );
        ensure!(
            lines.iter().all(|s| s.chars().count() <= 200
                && !s.contains(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'])
                && sensitive(s).is_none()),
            "지금 상태 줄 형식 오류: 줄바꿈·민감정보 없는 200자 이하 한 줄을 적으십시오"
        );
    }
    Ok(lines)
}

#[derive(PartialEq, Eq)]
struct Stamp(SystemTime, u64);

fn stamp(path: &Path) -> Result<Option<Stamp>> {
    match fs::metadata(path) {
        Ok(meta) => Ok(Some(Stamp(meta.modified()?, meta.len()))),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

struct Existing {
    file: String,
    move_from: Option<String>,
    stamp: Option<Stamp>,
    bytes: Option<Vec<u8>>,
}

impl Existing {
    fn read(c: &Config, root: &Path, rel: &str) -> Result<Self> {
        let path = root.join(rel);
        catalog::plain_path(&c.vault_root, &path)?;
        let stamp = stamp(&path)?;
        let bytes = stamp
            .as_ref()
            .map(|_| fs::read(&path))
            .transpose()
            .with_context(|| format!("보고판 파일 {rel} 읽기 실패"))?;
        Ok(Self {
            file: rel.into(),
            move_from: None,
            stamp,
            bytes,
        })
    }

    fn protected_text(&self) -> Result<Option<&str>, notes::Note> {
        self.bytes
            .as_deref()
            .map(std::str::from_utf8)
            .transpose()
            .map_err(|_| notes::Note {
                content: None,
                error: Some((
                    "노트 UTF-8 읽기 실패",
                    "파일의 원문을 복구한 뒤 UTF-8로 저장하십시오",
                )),
            })
    }
}

#[derive(Default)]
struct Output {
    writes: Vec<(Existing, String)>,
    unchanged: Vec<String>,
    warnings: Vec<String>,
    errors: Vec<Value>,
    skipped: BTreeSet<String>,
}

impl Output {
    fn plan(&mut self, before: Existing, note: notes::Note) {
        if let Some((error, fix)) = note.error {
            let file = match (&before.move_from, &note.content) {
                (Some(source), None) => source,
                _ => &before.file,
            };
            self.errors
                .push(json!({"file":file,"error":error,"fix":fix}));
        }
        if let Some(next) = note.content {
            if before.move_from.is_none() && before.bytes.as_deref() == Some(next.as_bytes()) {
                self.unchanged.push(before.file);
            } else {
                self.writes.push((before, next));
            }
        } else if before.move_from.is_some() {
            self.skipped.insert(before.file);
        }
    }

    fn publish(&mut self, c: &Config, root: &Path, dry: bool) -> Result<Vec<String>> {
        let mut written = Vec::new();
        for (before, content) in std::mem::take(&mut self.writes) {
            let path = root.join(&before.file);
            catalog::plain_path(&c.vault_root, &path)?;
            if !dry {
                let parent = path.parent().context("보고판 폴더 경로 누락")?;
                fs::create_dir_all(parent)
                    .with_context(|| format!("보고판 폴더 {} 생성 실패", parent.display()))?;
            }
            if let Some(rel) = &before.move_from {
                let source = root.join(rel);
                catalog::plain_path(&c.vault_root, &source)?;
                let available = stamp(&source)? == before.stamp && !path.try_exists()?;
                let moved = if dry || !available {
                    available
                } else {
                    match storage::rename_new(&source, &path) {
                        Ok(()) => true,
                        Err(e)
                            if matches!(
                                e.kind(),
                                io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound
                            ) =>
                        {
                            false
                        }
                        Err(e) => {
                            return Err(e).with_context(|| {
                                format!("태스크 이동 실패: {rel} → {}", before.file)
                            });
                        }
                    }
                };
                if !moved {
                    self.warnings.push(format!(
                        "이동 중 파일이 바뀌어 건너뜀: {rel} → {}",
                        before.file
                    ));
                    self.skipped.insert(before.file);
                    continue;
                }
            }
            let installed = if dry {
                before.move_from.is_some() || stamp(&path)? == before.stamp
            } else {
                before.replace(c, &path, &content).with_context(|| {
                    format!(
                        "보고판 파일 {} 쓰기 실패. 경로와 권한을 확인하십시오",
                        path.display()
                    )
                })?
            };
            if installed {
                written.push(before.file.clone());
            } else {
                self.warnings
                    .push(format!("읽은 뒤 파일이 바뀌어 건너뜀: {}", before.file));
                self.skipped.insert(before.file.clone());
            }
        }
        Ok(written)
    }
}

impl Existing {
    fn replace(&self, c: &Config, path: &Path, text: &str) -> Result<bool> {
        let stage = path.with_file_name(format!(".{}.tmp", model::nonce()?));
        let mut file = fs::File::create_new(&stage)?;
        let result = (|| -> Result<bool> {
            file.write_all(text.as_bytes())?;
            file.sync_all()?;
            drop(file);
            catalog::plain_path(&c.vault_root, path)?;
            if stamp(path)? != self.stamp {
                return Ok(false);
            }
            fs::rename(&stage, path)?;
            Ok(true)
        })();
        if !matches!(result, Ok(true)) {
            fs::remove_file(stage)?;
        }
        result
    }
}

fn read_time(s: &Value) -> Option<Time> {
    Time::parse_from_rfc3339(s.as_str()?).ok()
}

struct Action<'a> {
    today_memo: Option<&'a Value>,
    undecidable: bool,
    discard: Option<&'a str>,
}

fn action<'a>(records: &[&'a Value], now: Time) -> Action<'a> {
    let mut result = Action {
        today_memo: None,
        undecidable: false,
        discard: None,
    };
    for &record in records {
        match record["result"].as_str() {
            Some("버림") => result.discard = record["checked"].as_str(),
            Some("판정불가") => result.undecidable = true,
            Some("대체" | "철회" | "반영")
                if read_time(&record["checked"]).is_some_and(|time| {
                    time.with_timezone(now.offset()).date_naive() == now.date_naive()
                }) =>
            {
                result.today_memo = Some(record);
            }
            _ => {}
        }
    }
    result
}

fn records_by_key(state: &editor::State) -> BTreeMap<String, Vec<&Value>> {
    let mut out = BTreeMap::<_, Vec<_>>::new();
    for (path, record) in state.held.iter().map(|(p, r)| (p.as_str(), r)).chain(
        state
            .paragraphs
            .values()
            .filter_map(|r| Some((r["path"].as_str()?, r))),
    ) {
        if let Some(rule) = record["rule"].as_str() {
            out.entry(format!("{rule}|{path}"))
                .or_default()
                .push(record);
        }
    }
    out
}

impl Card {
    fn update(
        &mut self,
        observed: Option<&str>,
        action: Action<'_>,
        present: bool,
        now: Time,
        changes: &mut Changes,
    ) -> bool {
        let label = stem(&self.file).to_owned();
        let from = self.status;
        let user_archive = observed == Some("archived") && from != Status::Archived;
        let today = now.date_naive().to_string();
        if user_archive || from.open() && action.discard.is_some() {
            self.status = Status::Archived;
            self.archived_by = Some("사용자".into());
            self.judged_at = Some(
                action
                    .discard
                    .map(str::to_owned)
                    .unwrap_or_else(|| now.to_rfc3339()),
            );
            self.completed_date = None;
        } else if from.open() && !present {
            self.status = Status::Completed;
            self.completed_date = Some(today);
        } else if from.open() && action.undecidable {
            self.status = Status::Archived;
            self.archived_by = Some("편집자".into());
        } else if from == Status::Completed && present {
            self.status = Status::Unread;
            self.reopened.push(today);
            self.completed_date = None;
            self.practice = false;
        } else if from == Status::Unread
            && let Some(memo) = action.today_memo
        {
            self.status = Status::InProgress;
            self.practice = memo["memo"]
                .as_str()
                .is_some_and(|p| p.split(['/', '\\']).any(|part| part == "dry-run"));
        }
        if let Some(other) = observed
            && other != from.name()
            && !user_archive
        {
            changes
                .reverted
                .push(json!({"task":label, "from":other,"to":self.status.name()}));
        }
        if self.status != from {
            match self.status {
                Status::Archived => changes
                    .archived
                    .push(json!({"task":label,"by":self.archived_by})),
                Status::Completed => changes.completed.push(label),
                Status::InProgress => changes.progressed.push(label),
                Status::Unread => changes.reopened.push(label),
            }
        }
        user_archive
    }
}

fn log_activity(
    c: &Config,
    report: &Report,
    wiki: &WikiData,
    now: Time,
    activity: &mut BTreeMap<String, Activity>,
) -> Result<()> {
    let log = c.wiki.join("log.md");
    catalog::plain_path(&c.wiki, &log)?;
    if !log.try_exists()? {
        return Ok(());
    }
    let mut source_ids = BTreeMap::<_, Vec<_>>::new();
    for p in &wiki.paragraphs {
        for raw in &p.sources {
            source_ids
                .entry((raw.as_str(), p.path.as_str()))
                .or_default()
                .push(p.id.as_str());
        }
    }
    let text = fs::read_to_string(log)?;
    let mut seen = BTreeSet::new();
    let mut logged_day = None;
    let mut recorded_at = None;
    for line in text.lines() {
        if let Some(heading) = line.strip_prefix("## ") {
            logged_day = heading
                .get(..10)
                .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok());
            recorded_at = None;
            continue;
        }
        if let Some(stamp) = line.strip_prefix("기록 시각 ") {
            recorded_at = Some(stamp);
            continue;
        }
        let Some(tail) = line.strip_prefix("원자료 ") else {
            continue;
        };
        let Some(source) = catalog::LINKS.captures(tail) else {
            continue;
        };
        let Some(rest) = tail[source.get(0).unwrap().end()..].strip_prefix(" · ") else {
            continue;
        };
        let raw = percent_encoding::percent_decode_str(&source[1]).decode_utf8()?;
        if !raw.starts_with("raw/")
            || raw.contains('\\')
            || raw.split('/').any(|s| matches!(s, "" | "." | ".."))
            || c.denies_body(&raw)
            || sensitive(&raw).is_some()
        {
            continue;
        }
        let (verb, targets) = if let Some(targets) = rest.strip_prefix("반영 문서 ") {
            ("반영", targets)
        } else if let Some(targets) = rest.strip_prefix("철회 ") {
            ("철회", targets)
        } else {
            continue;
        };
        let raw_file = c.wiki.join(raw.as_ref());
        catalog::plain_path(&c.wiki, &raw_file)?;
        let Some(day) = logged_day else {
            continue;
        };
        let (at, date_format) = match recorded_at {
            Some(stamp) => {
                let Ok(time) = Time::parse_from_rfc3339(stamp) else {
                    continue;
                };
                let at = time.with_timezone(now.offset());
                if at.date_naive() != day {
                    continue;
                }
                (at, "%Y-%m-%d %H:%M")
            }
            None => (
                day.and_hms_opt(0, 0, 0)
                    .unwrap()
                    .and_local_timezone(*now.offset())
                    .unwrap(),
                "%Y-%m-%d",
            ),
        };
        let age = now.signed_duration_since(at);
        if age < chrono::Duration::zero() {
            continue;
        }
        let recent = (age.num_hours() as u64) < report.log_hours as u64;
        let judgment = if verb == "반영"
            && age < chrono::Duration::days(30)
            && raw_file.try_exists()?
            && storage::text_file(&raw_file)?
        {
            let text = fs::read_to_string(&raw_file)?;
            catalog::HEADER
                .captures(&text)
                .and_then(|h| serde_yaml::from_str::<Value>(&h[1]).ok())
                .is_some_and(|h| {
                    h["근거"]
                        .as_str()
                        .or(h["evidence"].as_str())
                        .is_some_and(|s| s.contains("사용자 판정:"))
                })
        } else {
            false
        };
        if !recent && !judgment {
            continue;
        }
        for link in catalog::LINKS.captures_iter(targets) {
            let path = percent_encoding::percent_decode_str(&link[1]).decode_utf8()?;
            let Some(title) = wiki.titles.get(path.as_ref()) else {
                continue;
            };
            let ids = if verb == "반영" {
                source_ids
                    .get(&(raw.as_ref(), path.as_ref()))
                    .cloned()
                    .unwrap_or_default()
            } else {
                targets[link.get(0).unwrap().end()..]
                    .split([',', ' '])
                    .find(|s| !s.is_empty())
                    .filter(|s| s.starts_with("p-"))
                    .into_iter()
                    .collect()
            };
            let code = wiki.project(report, "", &path).0;
            let a = activity.get_mut(code).unwrap();
            for id in ids {
                if !seen.insert((raw.to_string(), verb, path.to_string(), id.to_owned())) {
                    continue;
                }
                if recent {
                    a.counts.changed_today += 1;
                    a.meetings.push((
                        at,
                        format!("{} · {verb} · {title} · {id}", at.format(date_format)),
                    ));
                }
                if judgment {
                    a.decisions.push((
                        at,
                        format!("{} · 사용자 판정 · 반영 · {title} · {id}", at.date_naive()),
                    ));
                }
            }
        }
    }
    Ok(())
}

struct ProjectView<'a> {
    config: Option<&'a Project>,
    code: &'a str,
    name: &'a str,
    docs: Vec<(String, usize)>,
    scope_docs: Vec<String>,
    outside: Vec<[String; 4]>,
    rules: Vec<(String, usize)>,
    meetings: Vec<String>,
    decisions: Vec<String>,
    activity: Activity,
}

impl<'a> ProjectView<'a> {
    fn new(
        report: &'a Report,
        project: Option<&'a Project>,
        mut a: Activity,
        wiki: &WikiData,
    ) -> Self {
        let (code, name) = identity(report, project);
        let order = project.map_or(&[][..], |p| p.docs.as_slice());
        let mut docs: Vec<_> = a.docs.iter().collect();
        docs.sort_by_key(|(path, _)| {
            order
                .iter()
                .position(|s| s == *path || s.ends_with('/') && path.starts_with(s))
                .unwrap_or(usize::MAX)
        });
        let scope_docs = docs
            .iter()
            .filter(|(path, _)| {
                project.is_none() || project_of(report, path, None).is_some_and(|p| p.code == code)
            })
            .map(|(path, _)| wiki.title(path).to_owned())
            .collect();
        let docs = docs
            .into_iter()
            .map(|(path, n)| (wiki.title(path).to_owned(), *n))
            .collect();
        let outside = project
            .into_iter()
            .flat_map(|p| &p.outside)
            .map(|o| {
                [
                    o.what.clone(),
                    o.r#where.clone(),
                    o.state.clone(),
                    o.reopen.clone(),
                ]
            })
            .collect();
        let rules = [
            "broken_link",
            "large_document",
            "duplicate_title",
            "missing_footer",
            "external_pile",
            "no_project",
            "external_edit",
            "cleanup_proposal",
            "duplicate_hold",
        ]
        .into_iter()
        .filter_map(|r| Some((rule_name(r).ok()?.into(), *a.rules.get(r)?)))
        .collect();
        let newest = |lines: &mut Vec<(Time, String)>| {
            lines.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
            lines.drain(..).map(|(_, s)| s).collect()
        };
        let meetings = newest(&mut a.meetings);
        let decisions = newest(&mut a.decisions);
        Self {
            config: project,
            code,
            name,
            docs,
            scope_docs,
            outside,
            rules,
            meetings,
            decisions,
            activity: a,
        }
    }

    fn hub<'b>(&'b self, status: &'b StatusLines) -> notes::Hub<'b> {
        notes::Hub {
            name: self.name,
            code: self.code,
            start: self.config.map_or("", |p| &p.start),
            description: self
                .config
                .map_or("프로젝트 표에 없는 문서와 보류 메모", |p| {
                    &p.description
                }),
            not_doing: self.config.map_or(&[], |p| &p.not_doing),
            undecided: self.config.map_or(&[], |p| &p.undecided),
            outside: &self.outside,
            docs: &self.docs,
            scope_docs: &self.scope_docs,
            raw: self.activity.sources.len(),
            held: self.activity.held.len(),
            rules: &self.rules,
            meetings: &self.meetings,
            decisions: &self.decisions,
            owed: &self.activity.owed,
            status: status.get(self.code),
            totals: self.activity.counts,
        }
    }
}

fn task_owner(editor: &editor::State, rule: &str, target: &str) -> &'static str {
    if matches!(rule, "no_project" | "external_edit")
        || rule == "cleanup_proposal"
            && editor
                .held
                .get(target)
                .is_some_and(|r| r["result"] == "사용자몫")
    {
        "사용자"
    } else {
        "편집자"
    }
}

fn held_project<'a>(report: &'a Report, wiki: &WikiData, path: &str) -> &'a str {
    if let Some(h) = wiki.held.get(path) {
        let target = h["header"]["대상"]
            .as_str()
            .or(h["header"]["topic"].as_str())
            .or_else(|| {
                h["reason"]
                    .as_str()
                    .and_then(|r| lint::duplicate_targets(r).first().map(|(_, doc)| *doc))
            });
        if let Some(target) = target {
            return identity(report, project_of(report, target, None)).0;
        }
    }
    &report.unclassified.code
}

pub fn run(c: &Config, status_json: Option<&str>, dry_run: bool) -> Result<Value> {
    let report = c
        .report
        .as_ref()
        .context("보고판 설정 없음, [report]와 프로젝트 표가 필요합니다")?;
    let status = status_lines(report, status_json)?;
    let root = c.vault_root.join(&report.dir);
    catalog::plain_path(&c.vault_root, &root)?;
    let _lock = lock(&report.state_file, dry_run)?;
    let now = kst();
    let timestamp = now.to_rfc3339();
    let today = now.date_naive().to_string();
    let mut registry = Registry::read(&report.state_file)?;
    let last_run = registry
        .last_run
        .as_deref()
        .map(Time::parse_from_rfc3339)
        .transpose()
        .context("보고판 last_run 시각 형식을 확인하십시오")?;
    let same_day =
        last_run.is_some_and(|at| at.with_timezone(now.offset()).date_naive() == now.date_naive());
    let editor = editor::read(&c.editor.state_file)?;
    let records = records_by_key(&editor);
    let db = search::snapshot(c)?;
    let wiki = WikiData::read(c, &db)?;
    let findings = lint::findings_from(c, &db)?;
    let mut outputs = Output::default();
    let projects: Vec<_> = report.projects.iter().map(Some).chain([None]).collect();
    let mut activity: BTreeMap<String, Activity> = projects
        .iter()
        .map(|p| (identity(report, *p).0.into(), Activity::default()))
        .collect();
    let mut unclassified = BTreeSet::new();
    let mut unclassified_count = 0;
    for path in wiki.titles.keys() {
        if let Some(p) = project_of(report, path, None) {
            activity
                .get_mut(&p.code)
                .unwrap()
                .docs
                .insert(path.clone(), 0);
        }
    }
    for p in wiki.paragraphs.iter().filter(|p| p.status == "current") {
        let project = project_of(report, &p.path, p.project.as_deref());
        if project.is_none() {
            unclassified.insert(p.path.clone());
            unclassified_count += 1;
        }
        let a = activity.get_mut(identity(report, project).0).unwrap();
        *a.docs.entry(p.path.clone()).or_default() += 1;
        a.sources.extend(
            p.sources
                .iter()
                .filter(|s| !c.denies_body(s) && sensitive(s).is_none())
                .cloned(),
        );
    }
    for p in &report.projects {
        for doc in &p.docs {
            let path = c.wiki.join(doc);
            if !path.try_exists()? {
                outputs
                    .warnings
                    .push(format!("설정 docs의 문서 없음: {doc}"));
            }
        }
    }
    if root.is_dir() {
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                let name = entry.file_name();
                if !projects
                    .iter()
                    .any(|p| Some(identity(report, *p).1) == name.to_str())
                {
                    outputs.warnings.push(format!(
                        "설정에서 빠진 프로젝트 폴더: {}",
                        name.to_string_lossy()
                    ));
                }
            }
        }
    }
    log_activity(c, report, &wiki, now, &mut activity)?;
    let mut groups = BTreeMap::<String, Vec<&lint::Finding>>::new();
    for finding in &findings {
        let path = &finding.path;
        if !wiki.titles.contains_key(path) && !wiki.held.contains_key(path) {
            continue;
        }
        let code = wiki.project(report, finding.rule, path).0;
        activity.get_mut(code).unwrap().counts.open_findings += 1;
        if finding.rule != "unindexed" {
            groups
                .entry(format!("{}|{path}", finding.rule))
                .or_default()
                .push(finding);
        }
    }
    let keys: BTreeSet<_> = groups
        .keys()
        .chain(registry.tasks.keys())
        .cloned()
        .collect();
    let mut planned_cards = Vec::new();
    for key in keys {
        let (rule, target) = key
            .split_once('|')
            .context("보고판 상태의 규칙|경로 열쇠를 확인하십시오")?;
        let label = rule_name(rule)?;
        let found = groups.get(&key).map_or(&[][..], Vec::as_slice);
        let (code, project) = wiki.project(report, rule, target);
        let existing = registry.tasks.get(&key);
        let mut changes = Changes::default();
        let mut card = if let Some(card) = existing {
            card.clone()
        } else {
            let next = registry.next.entry(code.into()).or_insert(1);
            let number = format!("{code}-{:02}", *next);
            *next = next
                .checked_add(1)
                .context("태스크 번호 범위를 초과했습니다")?;
            let file = card_file(project, &number, label, wiki.title(target));
            changes.created.push(stem(&file).to_owned());
            Card {
                number,
                file,
                status: Status::Unread,
                practice: false,
                created: today.clone(),
                completed_date: None,
                reopened: Vec::new(),
                archived_by: None,
                judged_at: None,
            }
        };
        let mut parts = card.file.split('/');
        let folder = parts.next().unwrap_or_default().to_owned();
        let section = parts.next();
        let filename = parts.next().unwrap_or_default();
        ensure!(
            section == Some("태스크")
                && parts.next().is_none()
                && filename.ends_with(".md")
                && filename.starts_with(&format!("{} ", card.number))
                && !card.file.contains(['\\', ':'])
                && !["", ".", ".."].contains(&folder.as_str()),
            "보고판 상태의 태스크 파일 경로를 확인하십시오"
        );
        let project = if rule == "duplicate_hold" && !wiki.held.contains_key(target) {
            folder.as_str()
        } else {
            project
        };
        if !projects.iter().any(|p| identity(report, *p).1 == project) {
            continue;
        }
        let mut before = Existing::read(c, &root, &card.file)?;
        if project != folder {
            let destination = format!("{project}/태스크/{filename}");
            let moved = Existing::read(c, &root, &destination)?;
            if moved.stamp.is_some() {
                if before.stamp.is_some()
                    || !moved
                        .protected_text()
                        .ok()
                        .flatten()
                        .is_some_and(|text| notes::matches_task(text, &key))
                {
                    outputs.errors.push(
                        json!({"file":destination,"error":"태스크 이동 경로에 파일이 있습니다",
                        "fix":"원래 카드와 이동할 위치의 파일을 확인하십시오"}),
                    );
                    continue;
                }
                before = moved;
            } else {
                if before.stamp.is_some() {
                    before.move_from = Some(card.file.clone());
                }
                before.file.clone_from(&destination);
            }
            card.file = destination;
        }
        if before.stamp.is_none() && existing.is_some() {
            outputs
                .warnings
                .push(format!("지워진 태스크 노트를 다시 만듦: {}", card.file));
        }
        let text = before.protected_text();
        let observed = match &text {
            Ok(Some(existing)) => notes::status(existing),
            _ => None,
        };
        let mut editor_action = action(records.get(&key).map_or(&[], Vec::as_slice), now);
        if card.reopened.last() == Some(&today)
            && let Some(memo) = editor_action.today_memo
            && read_time(&memo["checked"]) <= last_run
        {
            editor_action.today_memo = None;
        }
        let user_archive = card.update(
            observed
                .as_ref()
                .filter(|(status, by)| {
                    !(status == "archived"
                        && by.as_deref() == Some("편집자")
                        && editor_action.undecidable)
                })
                .map(|(status, _)| status.as_str()),
            editor_action,
            !found.is_empty(),
            now,
            &mut changes,
        );
        let discard = (user_archive
            && matches!(
                rule,
                "duplicate_hold" | "cleanup_proposal" | "external_edit"
            ))
        .then(|| (rule.to_owned(), target.to_owned()));
        let evidence: Vec<_> = found.iter().map(|f| f.evidence.clone()).collect();
        let todos: Vec<_> = found
            .iter()
            .map(|f| {
                f.paragraph
                    .as_ref()
                    .map_or_else(|| f.evidence.clone(), |p| format!("{p} {}", f.evidence))
            })
            .collect();
        let data = notes::Task {
            project,
            status: card.status.name(),
            owner: task_owner(&editor, rule, target),
            rule,
            rule_name: label,
            target,
            key: &key,
            created: &card.created,
            practice: card.practice,
            completed: card.completed_date.as_deref(),
            archived_by: card.archived_by.as_deref(),
            evidence: &evidence,
            todos: &todos,
            reopened: &card.reopened,
        };
        let rendered = match text {
            Ok(existing) => notes::task(existing, &data, &today, same_day),
            Err(error) => error,
        };
        outputs.plan(before, rendered);
        planned_cards.push((key, card, changes, discard));
    }
    let mut written = outputs.publish(c, &root, dry_run)?;
    let mut changes = Changes::default();
    let mut discards = Vec::new();
    for (key, card, change, discard) in planned_cards {
        if !outputs.skipped.contains(&card.file) {
            registry.tasks.insert(key, card);
            changes.include(change);
            discards.extend(discard);
        }
    }
    let mut owed_targets = BTreeSet::new();
    for (key, card) in &registry.tasks {
        let (rule, target) = key.split_once('|').unwrap();
        let folder = card.file.split('/').next().unwrap();
        let Some(project) = projects.iter().find(|p| identity(report, **p).1 == folder) else {
            continue;
        };
        let a = activity.get_mut(identity(report, *project).0).unwrap();
        *a.states.entry(card.status.name().into()).or_default() += 1;
        if card.status.open() {
            *a.rules.entry(rule.into()).or_default() += 1;
            if task_owner(&editor, rule, target) == "사용자" && owed_targets.insert(target) {
                a.owed.push(notes::Owed {
                    target: target.into(),
                    label: stem(&card.file).into(),
                    rule: rule.into(),
                });
            }
        }
        if wiki.held.contains_key(target) {
            a.held.insert(target.to_owned());
        }
        if card.archived_by.as_deref() == Some("사용자")
            && let Some(at) = card
                .judged_at
                .as_deref()
                .and_then(|s| Time::parse_from_rfc3339(s).ok())
            && at <= now
            && now - at < chrono::Duration::days(30)
        {
            a.decisions.push((
                at,
                format!(
                    "{} · 사용자 판정 · 버림 · {}",
                    at.with_timezone(now.offset()).date_naive(),
                    stem(&card.file)
                ),
            ));
        }
    }
    let card_discards: BTreeSet<_> = discards.iter().map(|(_, path)| path).collect();
    for (path, record) in &editor.held {
        if record["result"] == "사용자몫"
            && !card_discards.contains(path)
            && wiki.held.contains_key(path)
            && owed_targets.insert(path.as_str())
        {
            let a = activity.get_mut(held_project(report, &wiki, path)).unwrap();
            a.owed.push(notes::Owed {
                target: path.clone(),
                label: wiki.title(path).into(),
                rule: record["rule"]
                    .as_str()
                    .context("사용자 몫 규칙 누락")?
                    .into(),
            });
        }
    }
    let views: Vec<_> = projects
        .iter()
        .map(|p| {
            let mut a = activity.remove(identity(report, *p).0).unwrap();
            a.counts.user_owed = a.owed.len();
            ProjectView::new(report, *p, a, &wiki)
        })
        .collect();
    let hubs: Vec<_> = views.iter().map(|v| v.hub(&status)).collect();
    let mut project_output = Vec::new();
    let mut totals = Counts::default();
    for (view, hub) in views.iter().zip(&hubs) {
        let file = format!("{0}/{0}.md", hub.name);
        let before = Existing::read(c, &root, &file)?;
        let note = match before.protected_text() {
            Ok(existing) => notes::hub(
                existing,
                hub,
                &timestamp,
                report.done_hide_days as u64,
                report.log_hours as u64,
            ),
            Err(error) => error,
        };
        let status_written = hub.status.is_some() && note.error.is_none();
        outputs.plan(before, note);
        let counts = hub.totals;
        totals.open_findings += counts.open_findings;
        totals.user_owed += counts.user_owed;
        totals.changed_today += counts.changed_today;
        let tasks: BTreeMap<_, _> = ["unread", "inProgress", "completed", "archived"]
            .into_iter()
            .map(|k| (k, view.activity.states.get(k).copied().unwrap_or(0)))
            .collect();
        project_output.push(json!({"code":hub.code,"name":hub.name,"openFindings":counts.open_findings,
            "userOwed":counts.user_owed,"owed":hub.owed,"changedToday":counts.changed_today,"tasks":tasks,"hub":file,"status_written":status_written}));
    }
    let docs: Vec<_> = unclassified.into_iter().collect();
    let alert = unclassified_count >= report.unclassified_alert;
    for (name, text) in [
        (
            "위키 보고판.md",
            notes::overview(
                &hubs,
                &timestamp,
                alert.then_some((&docs, unclassified_count)),
            ),
        ),
        (
            "위키 보고판.base",
            notes::board(
                &catalog::relative(&c.vault_root, &root)?,
                report.done_hide_days as u64,
            ),
        ),
    ] {
        outputs.plan(
            Existing::read(c, &root, name)?,
            notes::Note {
                content: Some(text),
                error: None,
            },
        );
    }
    written.extend(outputs.publish(c, &root, dry_run)?);
    for project in &mut project_output {
        if outputs.skipped.contains(project["hub"].as_str().unwrap()) {
            project["status_written"] = json!(false);
        }
    }
    if _lock.is_none()
        && report
            .state_file
            .with_added_extension("lock")
            .try_exists()?
    {
        bail!("보고판을 만드는 중, 잠시 뒤 다시 실행하십시오");
    }
    if !dry_run {
        editor::discard_cards(c, &discards, &timestamp)?;
        registry.last_run = Some(timestamp);
        registry.last_totals = totals;
        editor::replace(&report.state_file, &serde_json::to_vec_pretty(&registry)?).with_context(
            || format!("보고판 상태 파일 {} 쓰기 실패", report.state_file.display()),
        )?;
    }
    outputs.warnings.sort();
    Ok(
        json!({"date":today,"dry_run":dry_run,"practice":c.editor.dry_run,"totals":totals,"projects":project_output,
        "tasks":changes,"unclassified":{"paragraphs":unclassified_count,"docs":docs,"alert":alert},
        "files":{(if dry_run {"would_write"} else {"written"}):written,"unchanged":outputs.unchanged},
        "warnings":outputs.warnings,"errors":outputs.errors}),
    )
}

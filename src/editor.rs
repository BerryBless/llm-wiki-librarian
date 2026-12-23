use super::*;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct State {
    version: u8,
    pub(super) paragraphs: BTreeMap<String, Value>,
    pub(super) held: BTreeMap<String, Value>,
}

const HELD_DISCARD: &str = "held_discard";

static EMPTY_STATE: LazyLock<State> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../deploy/linux/editor-state.json"))
        .expect("편집자 상태 기본 형식")
});

pub(super) fn read(file: &Path) -> Result<State> {
    if !file
        .try_exists()
        .map_err(|e| anyhow::anyhow!("상태 파일 {} 확인 실패: {e}", file.display()))?
    {
        return Ok(EMPTY_STATE.clone());
    }
    let bytes = fs::read(file)
        .map_err(|e| anyhow::anyhow!("상태 파일 {} 읽기 실패: {e}", file.display()))?;
    let state: State = serde_json::from_slice(&bytes).map_err(|e| {
        anyhow::anyhow!(
            "상태 파일 {}의 JSON 형식을 확인하십시오: {e}",
            file.display()
        )
    })?;
    ensure!(
        state.version == EMPTY_STATE.version,
        "상태 파일 {}의 version을 확인하십시오",
        file.display()
    );
    Ok(state)
}

pub fn lock(c: &Config) -> Result<fs::File> {
    let dir = c
        .editor
        .state_file
        .parent()
        .context("편집자 상태 폴더가 없습니다")?;
    fs::create_dir_all(dir)
        .map_err(|e| anyhow::anyhow!("상태 폴더 {} 생성 실패: {e}", dir.display()))?;
    let path = c.editor.state_file.with_added_extension("lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .and_then(|file| {
            file.lock()?;
            Ok(file)
        })
        .map_err(|e| anyhow::anyhow!("상태 잠금 {} 열기 실패: {e}", path.display()))?;
    Ok(lock)
}

#[derive(Serialize, Deserialize)]
pub enum Record {
    Paragraph(String, Value),
    Held(String, Value),
}

impl Record {
    pub fn key(&self) -> String {
        match self {
            Self::Paragraph(id, _) => format!("paragraphs.{id}"),
            Self::Held(path, _) => format!("held.{path}"),
        }
    }
}

pub(super) fn write(file: &Path, state: &State) -> Result<()> {
    replace(file, &serde_json::to_vec(state)?)
        .map_err(|e| anyhow::anyhow!("상태 파일 {} 쓰기 실패: {e}", file.display()))
}

pub fn replace(path: &Path, bytes: &[u8]) -> Result<()> {
    let stage = path.with_file_name(format!(".editor-{}.part", model::nonce()?));
    let mut file = fs::File::create_new(&stage)?;
    let result = (|| -> io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&stage, path)
    })();
    if let Err(error) = result {
        fs::remove_file(stage)?;
        return Err(error.into());
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub struct Publication {
    pub counts: PathBuf,
    pub usage: settings::Counts,
    pub stage: PathBuf,
    pub target: PathBuf,
    #[serde(default)]
    pub records: Vec<Record>,
    #[serde(default)]
    pub state_file: Option<PathBuf>,
}

pub fn resume(c: &Config, journal: &Path) -> Result<()> {
    if journal.try_exists()? {
        let pending: Publication = serde_json::from_slice(&fs::read(journal)?).map_err(|e| {
            anyhow::anyhow!(
                "미완료 메모 일지 {}의 JSON 형식을 확인하십시오: {e}",
                journal.display()
            )
        })?;
        pending.finish(c, journal, true)?;
    }
    Ok(())
}

impl Publication {
    pub fn publish(self, c: &Config, journal: &Path) -> Result<()> {
        if let Err(e) = replace(journal, &serde_json::to_vec(&self)?) {
            fs::remove_file(&self.stage)?;
            bail!("메모 일지 {} 쓰기 실패: {e}", journal.display());
        }
        self.finish(c, journal, false)
    }

    fn finish(mut self, c: &Config, journal: &Path, recovering: bool) -> Result<()> {
        let root = journal.parent().unwrap();
        let day = self
            .counts
            .file_stem()
            .and_then(|s| s.to_str())
            .context("메모 일지의 집계 날짜가 없습니다")?;
        let file = self
            .target
            .file_name()
            .and_then(|s| s.to_str())
            .context("메모 일지의 파일 이름이 없습니다")?;
        let practice = root.join("dry-run").join(day);
        ensure!(
            chrono::NaiveDate::parse_from_str(day, "%Y-%m-%d").is_ok()
                && self.counts == root.join("counts").join(format!("{day}.json"))
                && (self.target.parent() == Some(c.wiki.join("inbox").as_path())
                    || self.target.parent() == Some(&practice))
                && file.ends_with(".md")
                && self.stage == self.target.with_file_name(format!(".{file}.part"))
                && self
                    .state_file
                    .as_ref()
                    .is_none_or(|path| path == &c.editor.state_file),
            "미완료 메모 일지 {}의 경로와 현재 위키·편집자 설정을 확인하십시오",
            journal.display()
        );
        if self.stage.try_exists()? {
            fs::rename(&self.stage, &self.target).map_err(|e| {
                anyhow::anyhow!("미완료 메모 {} 게시 실패: {e}", self.target.display())
            })?;
        }
        let saved_error = |detail: String| {
            remedy::advised(
            format!("메모는 저장됨 (file: {}), {detail}", self.target.display()),
            Fix::Editor,
            Some("메모 재제출 없이 표시된 파일의 형식과 쓰기 권한을 확인하십시오. 다음 편집자 메모에서 미완료 기록을 이어갑니다.".into()),
        )
        };
        replace(&self.counts, &serde_json::to_vec(&self.usage)?)
            .map_err(|e| saved_error(format!("집계 {} 쓰기 실패: {e}", self.counts.display())))?;
        if recovering {
            let journal_time = chrono::DateTime::<Utc>::from(fs::metadata(journal)?.modified()?)
                .with_timezone(&kst().timezone())
                .to_rfc3339();
            for record in &mut self.records {
                let value = match record {
                    Record::Held(key, value) => {
                        if !key.starts_with("inbox/보류/") {
                            *key = format!("inbox/보류/{key}");
                        }
                        value["result"] = json!("반영");
                        value
                    }
                    Record::Paragraph(_, value) => value,
                };
                if let Some(fields) = value.as_object_mut()
                    && fields.remove("dry_run").is_some()
                {
                    fields.insert("checked".into(), json!(journal_time));
                }
                value["memo"] = if self.target.starts_with(&practice) {
                    json!(self.target)
                } else {
                    json!(file)
                };
            }
        }
        apply(&c.editor.state_file, self.records, recovering)
            .map_err(|e| saved_error(format!("상태 기록 실패: {e}")))?;
        fs::remove_file(journal).map_err(|e| {
            saved_error(format!("처리한 일지 {} 정리 실패: {e}", journal.display()))
        })?;
        Ok(())
    }
}

fn apply(file: &Path, records: Vec<Record>, recovering: bool) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    let mut state = read(file)?;
    for record in records {
        let (table, key, value) = match record {
            Record::Paragraph(id, value) => (&mut state.paragraphs, id, value),
            Record::Held(path, value) => (&mut state.held, path, value),
        };
        if recovering
            && let Some(prior) = table.get(&key)
            && let (Some(old), Some(pending)) =
                (prior["checked"].as_str(), value["checked"].as_str())
            && chrono::DateTime::parse_from_rfc3339(old)?
                >= chrono::DateTime::parse_from_rfc3339(pending)?
        {
            continue;
        }
        table.insert(key, value);
        write(file, &state)?;
    }
    Ok(())
}

pub fn discard_cards(c: &Config, keys: &[(String, String)], checked: &str) -> Result<()> {
    if keys.is_empty() {
        return Ok(());
    }
    let _lock = lock(c)?;
    let mut state = read(&c.editor.state_file)?;
    for (rule, path) in keys {
        state.held.insert(path.clone(), json!({"rule":rule,"result":"버림","checked":checked,"memo":"","note":"사용자 판정: 보고판 카드 보관"}));
    }
    write(&c.editor.state_file, &state)
}

pub fn record(
    c: &Config,
    rule: &str,
    paragraph: Option<String>,
    held: Option<String>,
    result: &str,
    note: &str,
) -> Result<Value> {
    let user_only = matches!(rule, "external_edit" | HELD_DISCARD);
    ensure!(
        user_only || c.editor.rules.contains_key(rule),
        "지원하지 않는 편집자 규칙입니다. --rule 이름을 확인하십시오"
    );
    ensure!(
        !user_only || (held.is_some() && result == "버림"),
        "{rule}에는 --held 이름과 --result 버림을 지정하십시오"
    );
    ensure!(
        !note.trim().is_empty()
            && note.chars().count() <= 500
            && !note.contains(['\n', '\r', '\u{0085}', '\u{2028}', '\u{2029}'])
            && sensitive(note).is_none(),
        "--note에는 민감정보 없는 한 줄 근거를 500자 이하로 적으십시오"
    );
    let _lock = lock(c)?;
    let checked = kst().to_rfc3339();
    let mut value = json!({"rule":rule,"result":result,"note":note,"checked":checked,"memo":""});
    let entry = if let Some(id) = paragraph {
        ensure!(
            matches!(result, "일치" | "판정불가"),
            "문단 규칙의 --result에는 일치 또는 판정불가를 지정하십시오"
        );
        ensure!(
            !id.is_empty(),
            "문단번호가 비었습니다. wiki ask로 번호를 확인하십시오"
        );
        let matches = search::records(&*search::synchronize(c)?, &id)?;
        let [matched] = matches.as_slice() else {
            bail!("문단번호가 없거나 하나로 정해지지 않았습니다. wiki ask로 번호를 확인하십시오");
        };
        ensure!(
            !c.denies_body(&matched.path),
            "보호 문단은 편집자 대상에서 제외됩니다"
        );
        value["path"] = json!(matched.path);
        Record::Paragraph(id, value)
    } else {
        let allowed = match rule {
            "cleanup_proposal" => "사용자몫",
            "duplicate_hold" => "판정불가",
            "external_edit" | HELD_DISCARD => "버림",
            _ if held.is_some() => {
                bail!("--held는 cleanup_proposal 또는 duplicate_hold 규칙에서만 사용하십시오")
            }
            _ => bail!("{rule} 규칙에는 --paragraph 문단번호를 지정하십시오"),
        };
        let name = held.with_context(|| {
            format!("{rule} 규칙에는 --held 보류 파일 이름을 지정하십시오. wiki held 목록의 name을 사용하십시오")
        })?;
        ensure!(
            result == "틀림" || result == "버림" || result == allowed,
            "허용되지 않는 --result입니다. {rule}에는 틀림, 버림 또는 {allowed}를 지정하십시오"
        );
        ensure!(
            result != "버림" || note.starts_with("사용자 판정:"),
            "버림은 사용자 판정 근거가 필요합니다. --note를 사용자 판정:으로 시작하십시오"
        );
        if result != "버림" {
            refuse_discarded(c, &name)?;
        }
        held_for_rule(c, &name, rule)?;
        Record::Held(format!("inbox/보류/{name}"), value)
    };
    let key = entry.key();
    apply(&c.editor.state_file, vec![entry], false)?;
    Ok(json!({"state":key,"rule":rule,"result":result,"checked":checked}))
}

pub fn refuse_discarded(c: &Config, name: &str) -> Result<()> {
    ensure!(
        read(&c.editor.state_file)?
            .held
            .get(&format!("inbox/보류/{name}"))
            .is_none_or(|v| v["result"] != "버림"),
        "사용자가 버림으로 판정한 보류입니다. 이 보류는 건너뛰십시오"
    );
    Ok(())
}

pub fn held_for_rule(c: &Config, name: &str, rule: &str) -> Result<Value> {
    let item = catalog::held(c, Some(name))?;
    ensure!(
        item["reason"]
            .as_str()
            .and_then(|reason| lint::held_finding(c, reason))
            .map_or(HELD_DISCARD, |(matched, _)| matched)
            == rule,
        "이 보류 사유는 {rule} 대상이 아닙니다. wiki held에서 사유와 고칠 곳을 확인하십시오"
    );
    Ok(item)
}

pub fn memo_records(m: &Memo, targets: Vec<paragraph::Paragraph>, file: &Path) -> Vec<Record> {
    let mut entries = Vec::new();
    let mut value = json!({"rule":m.editor,"result":if m.retracts.is_empty(){"대체"}else{"철회"},"checked":kst().to_rfc3339(),"note":m.evidence,"memo":file});
    if let Some(name) = &m.held {
        let mut held = value.clone();
        held["result"] = json!("반영");
        entries.push(Record::Held(format!("inbox/보류/{name}"), held));
    }
    for p in targets {
        value["path"] = json!(p.path);
        entries.push(Record::Paragraph(p.id, value.clone()));
    }
    entries
}

pub fn reflected_state(
    c: &Config,
    checked: &str,
    holds: &[Value],
) -> Result<(State, BTreeSet<String>)> {
    let mut state = read(&c.editor.state_file)?;
    let mut waiting: BTreeSet<_> = state
        .held
        .iter()
        .filter(|(_, v)| v["result"] == "사용자몫")
        .map(|(key, _)| key.clone())
        .collect();
    for item in holds {
        let key = format!("inbox/보류/{}", item["name"].as_str().unwrap());
        if item["reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("외부 수정 · "))
            && !state.held.contains_key(&key)
        {
            waiting.insert(key);
        }
    }
    let mut reflected = BTreeSet::new();
    for key in reflections(c, waiting)?.into_keys() {
        let entry = state
            .held
            .entry(key.clone())
            .or_insert_with(|| json!({"rule":"external_edit"}));
        entry["result"] = json!("반영");
        entry["checked"] = json!(checked);
        reflected.insert(key);
    }
    Ok((state, reflected))
}

pub fn reflections(c: &Config, mut waiting: BTreeSet<String>) -> Result<BTreeMap<String, PathBuf>> {
    let mut found = BTreeMap::new();
    let raw = c.wiki.join("raw");
    if waiting.is_empty() || !raw.try_exists()? {
        return Ok(found);
    }
    for path in storage::files(&raw)? {
        let name = catalog::relative(&c.wiki, &path)?;
        if c.denies_body(&name)
            || name.split('/').any(|s| s == "첨부")
            || !storage::text_file(&path)?
        {
            continue;
        }
        let bytes = fs::read(&path)
            .map_err(|e| anyhow::anyhow!("원자료 {} 읽기 실패: {e}", path.display()))?;
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let Some(header) = catalog::HEADER.captures(text) else {
            continue;
        };
        let Ok(fields) = serde_yaml::from_str::<Value>(&header[1]) else {
            continue;
        };
        let Some(evidence) = fields
            .get("근거")
            .or_else(|| fields.get("evidence"))
            .and_then(Value::as_str)
        else {
            continue;
        };
        for (start, marker) in evidence.match_indices("원 외부 메모 ") {
            let tail = evidence[start + marker.len()..].trim_end();
            let key = waiting
                .iter()
                .filter(|key| {
                    tail.strip_prefix(key.as_str())
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with("; "))
                })
                .max_by_key(|key| key.len())
                .cloned();
            if let Some(key) = key {
                waiting.remove(&key);
                found.insert(key, path.clone());
            }
        }
        if waiting.is_empty() {
            break;
        }
    }
    Ok(found)
}

pub struct Day {
    pub date: String,
    pub summary: String,
}

impl Day {
    pub fn failures(&self) -> Vec<&str> {
        self.summary
            .lines()
            .skip_while(|line| *line != "## 실패")
            .skip(1)
            .take_while(|line| !line.starts_with("## "))
            .filter_map(|line| line.strip_prefix("- "))
            .filter(|line| *line != "없음")
            .collect()
    }
}

pub fn last_day(c: &Config) -> Result<Option<Day>> {
    let dir = c
        .editor
        .state_file
        .parent()
        .context("편집자 상태 폴더가 없습니다")?
        .join("summaries");
    if !dir.try_exists()? {
        return Ok(None);
    }
    let mut latest: Option<String> = None;
    for entry in fs::read_dir(&dir)? {
        let name = entry?.file_name();
        let Some(date) = name.to_str().and_then(|n| n.strip_suffix(".md")) else {
            continue;
        };
        if chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
            && latest.as_deref().is_none_or(|l| l < date)
        {
            latest = Some(date.to_owned());
        }
    }
    latest
        .map(|date| {
            let summary = fs::read_to_string(dir.join(format!("{date}.md")))?;
            Ok(Day { date, summary })
        })
        .transpose()
}

pub fn run_lock_file(c: &Config) -> Result<fs::File> {
    let path = c.editor.state_file.with_file_name("run.lock");
    fs::create_dir_all(path.parent().context("편집자 상태 폴더가 없습니다")?)?;
    fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|e| anyhow::anyhow!("회차 잠금 {} 열기 실패: {e}", path.display()))
}

pub fn idle_run(c: &Config) -> Result<fs::File> {
    let file = run_lock_file(c)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            bail!("편집자 회차가 도는 중입니다. 회차가 끝난 뒤 다시 실행하십시오")
        }
        Err(e) => Err(e.into()),
    }
}

fn open_judgment(c: &Config, kind: &str, key: &str, value: &Value) -> bool {
    matches!(value["result"].as_str(), Some("사용자몫" | "판정불가"))
        && (kind == "paragraph" || c.wiki.join(key).is_file())
}

pub fn open_items(c: &Config) -> Result<Vec<Value>> {
    let state = read(&c.editor.state_file)?;
    Ok([("paragraph", &state.paragraphs), ("held", &state.held)]
        .into_iter()
        .flat_map(|(kind, table)| {
            table
                .iter()
                .filter(move |(key, v)| open_judgment(c, kind, key, v))
                .map(move |(key, v)| {
                    json!({"kind":kind,"key":key,"rule":v["rule"],"result":v["result"],"checked":v["checked"],"note":v["note"],"path":v.get("path")})
                })
        })
        .collect())
}

pub fn status_line(c: &Config) -> Result<Option<String>> {
    let Some(day) = last_day(c)? else {
        return Ok(None);
    };
    let state = read(&c.editor.state_file)?;
    let processed = state
        .paragraphs
        .values()
        .chain(state.held.values())
        .filter(|v| v["checked"].as_str().is_some_and(|t| t.starts_with(&day.date)))
        .count();
    let owed = state
        .held
        .iter()
        .filter(|(key, v)| v["result"] == "사용자몫" && open_judgment(c, "held", key, v))
        .count();
    Ok(Some(format!(
        "편집자 마지막 실행 {} · 처리 {processed}건 · 사용자 몫 {owed}건 · 실패 {}건",
        day.date,
        day.failures().len()
    )))
}

use super::*;
use std::collections::{BTreeMap, BTreeSet};

fn inbox_pdf(c: &Config, path: &Path) -> bool {
    path.parent() == Some(c.wiki.join("inbox/자료").as_path())
        && path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf"))
}

pub fn pending(c: &Config) -> Result<Vec<PathBuf>> {
    let inbox = c.wiki.join("inbox");
    if !inbox.exists() {
        return Ok(vec![]);
    }
    let mut out = Vec::new();
    let mut dirs = vec![
        inbox.clone(),
        inbox.join("자료"),
        inbox.join("외부"),
        inbox.join(PRIVATE_DIR),
    ];
    let personal = inbox.join(PERSONAL_DIR);
    if personal.exists() {
        storage::plain(&personal)?;
        for entry in fs::read_dir(&personal)? {
            let owner = entry?.path();
            if owner.is_dir() {
                dirs.push(owner);
            }
        }
    }
    for dir in dirs {
        if !dir.exists() {
            continue;
        }
        storage::plain(&dir)?;
        for entry in fs::read_dir(&dir)? {
            let p = entry?.path();
            let name = p.file_name().unwrap().to_string_lossy().to_lowercase();
            if name.starts_with('.') || name.starts_with("~syncthing~") {
                continue;
            }
            if service::present(storage::plain(&p))?.is_none() {
                continue;
            }
            let eligible = if inbox_pdf(c, &p) {
                p.metadata()
                    .map(|m| m.is_file() && m.len() <= c.max_file_bytes)
                    .map_err(Into::into)
            } else {
                storage::text_file(&p)
            };
            if service::present(eligible)? == Some(true) {
                out.push(p);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn librarian_named(name: &str) -> bool {
    let mut parts = name.splitn(3, '-');
    matches!(
        (parts.next(), parts.next(), parts.next()),
        (Some(day), Some(time), Some(rest))
            if day.len() == 8
                && time.len() == 15
                && rest.len() > ".md".len()
                && day.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit())
    )
}

fn move_unique(c: &Config, p: &Path, dir: &Path) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let mut target = dir.join(p.file_name().unwrap());
    if target.exists() {
        let nested = dir.join(kst().timestamp_nanos_opt().unwrap().to_string());
        fs::create_dir(&nested)?;
        target = nested.join(p.file_name().unwrap());
    }
    attachments::transfer(p, &target, c.max_file_bytes)?;
    let moved = if inbox_pdf(c, p) {
        fs::rename(p, &target).context("PDF를 같은 볼륨 안으로 이동할 수 없습니다")
    } else {
        storage::install(p, &target)
    };
    if let Err(err) = moved {
        attachments::transfer(&target, p, c.max_file_bytes)?;
        return Err(err);
    }
    Ok(target)
}

fn quarantine_pending(c: &Config, paths: &[PathBuf]) -> Result<Vec<(String, String)>> {
    let mut items = Vec::new();
    for path in paths {
        catalog::plain_path(&c.wiki, path)?;
        let data = if inbox_pdf(c, path) {
            Vec::new()
        } else {
            ensure!(
                storage::text_file(path)?,
                "대기 메모의 크기 또는 형식이 바뀌었습니다"
            );
            fs::read(path)?
        };
        let name = path.file_name().unwrap().to_string_lossy();
        let assets = attachments::group(path);
        let mut asset_kind = None;
        if assets.exists() {
            storage::plain(&assets)?;
            for item in fs::read_dir(assets)? {
                let entry = item?;
                asset_kind = asset_kind.or_else(|| sensitive(&entry.file_name().to_string_lossy()));
            }
        }
        if let Some(kind) = sensitive(&name)
            .or(asset_kind)
            .or_else(|| sensitive(&String::from_utf8_lossy(&data)))
        {
            let dest = move_unique(c, path, &c.state.join("quarantine"))?;
            items.push((
                if sensitive(&name).is_some() {
                    format!("격리-{}", items.len() + 1)
                } else {
                    dest.file_name().unwrap().to_string_lossy().into_owned()
                },
                kind.to_owned(),
            ));
        }
    }
    Ok(items)
}

static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)(?:[a-z][a-z\d+.-]*://|www\.|mailto:)[^\s<>\[\]()"]+"#).unwrap()
});

fn hold(c: &Config, p: &Path, reason: &str, r: &mut Round) -> Result<()> {
    let secret = c.private_path(Path::new(&catalog::relative(&c.wiki, p)?))
        || fs::read_to_string(p).is_ok_and(|text| catalog::marked(&text, "private"));
    hold_in(c, p, reason, r, secret)
}

fn hold_unchecked(c: &Config, p: &Path, reason: &str, r: &mut Round) -> Result<()> {
    let public = fs::read_to_string(p).is_ok_and(|text| catalog::marked(&text, "public"));
    hold_in(c, p, reason, r, !public)
}

fn hold_private(c: &Config, p: &Path, reason: &str, r: &mut Round) -> Result<()> {
    hold_in(c, p, reason, r, true)
}

fn hold_in(c: &Config, p: &Path, reason: &str, r: &mut Round, secret: bool) -> Result<()> {
    let mut dir = c.wiki.join("inbox/보류");
    if secret {
        dir.push(PRIVATE_DIR);
    } else {
        storage::upload_assets(c, p)?;
    }
    let dest = move_unique(c, p, &dir)?;
    fs::write(dest.with_added_extension("reason"), reason)?;
    r.held
        .push(json!({"file":catalog::relative(&c.wiki,&dest)?,"reason":reason}));
    Ok(())
}

fn append_entry(text: &str, at: usize, entry: &str) -> String {
    let (before, after) = text.split_at(at);
    let nl = paragraph::newline(text);
    let mut result = before.to_owned();
    if !before.is_empty() {
        if !before.ends_with('\n') {
            result.push_str(nl);
        }
        if !before.ends_with(&format!("{nl}{nl}")) {
            result.push_str(nl);
        }
    }
    result.push_str(&entry.replace("\r\n", "\n").replace('\n', nl));
    result.push_str(nl);
    if !after.is_empty() {
        result.push_str(nl);
        result.push_str(after);
    }
    result
}

fn insert_section(text: &str, section: &Section, entry: &str) -> Result<String> {
    let name = match section {
        Section::Existing(s) | Section::New(s) => s,
    };
    ensure!(
        !name.trim().is_empty()
            && name.trim() == name
            && name.chars().count() <= 100
            && !name.contains(['\r', '\n', '[', ']', '<', '>', '#'])
            && !name.chars().any(char::is_control)
            && !ADDRESS.is_match(name)
            && sensitive(name).is_none(),
        "소제목 형식 오류"
    );
    let starts = catalog::sections(text);
    let matches = starts
        .iter()
        .enumerate()
        .filter(|(_, (_, h))| *h == name)
        .collect::<Vec<_>>();
    if let Some((index, (start, _))) = matches.first() {
        ensure!(matches.len() == 1, "같은 소제목이 두 곳에 있습니다");
        let end = starts.get(index + 1).map_or(text.len(), |(at, _)| *at);
        if text[*start..end].lines().any(|line| line == entry) {
            return Ok(text.into());
        }
        ensure!(
            matches!(section, Section::Existing(_)),
            "새 소제목이 이미 있습니다"
        );
        return Ok(append_entry(text, end, entry));
    }
    ensure!(
        matches!(section, Section::New(_)),
        "반영할 기존 소제목이 없습니다"
    );
    Ok(append_entry(
        text,
        text.len(),
        &format!("## {name}\n\n{entry}"),
    ))
}

fn insert_named_section(text: &str, heading: &str, entry: &str) -> Result<String> {
    let section = if text
        .lines()
        .any(|l| l.trim_end() == format!("## {heading}"))
    {
        Section::Existing(heading.into())
    } else {
        Section::New(heading.into())
    };
    insert_section(text, &section, entry)
}

#[derive(Serialize, Deserialize)]
struct PendingEdit {
    inbox: String,
    raw: String,
    target: String,
    paragraph: String,
    section: Option<Section>,
    new_topic: bool,
    title: String,
    #[serde(default)]
    anchor: Option<String>,
    #[serde(default)]
    replaces: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    retracts: BTreeMap<String, Vec<String>>,
}

impl PendingEdit {
    fn targets(&self) -> Vec<&str> {
        std::iter::once(&self.target)
            .chain(self.replaces.keys())
            .chain(self.retracts.keys())
            .map(String::as_str)
            .collect()
    }

    fn changed_documents(&self, c: &Config) -> Result<Vec<(PathBuf, String)>> {
        let target = c.wiki.join(&self.target);
        let index = c.wiki.join("index.md");
        let log = c.wiki.join("log.md");
        let read = |p: &Path| -> Result<String> {
            catalog::plain_path(&c.wiki, p)?;
            ensure!(storage::text_file(p)?, "반영할 문서가 글 파일이 아닙니다");
            Ok(fs::read_to_string(p)?)
        };
        let title = target
            .file_stem()
            .context("주제 제목 누락")?
            .to_string_lossy();
        let before_topic = if self.new_topic && !target.try_exists()? {
            format!("# {title}\n")
        } else {
            read(&target)?
        };
        let link = |path: &str, text: &str| -> Result<String> {
            let stem = Path::new(path)
                .file_stem()
                .context("주제 제목 누락")?
                .to_string_lossy();
            let label = catalog::document_title(text)
                .filter(|s| valid_name(s) && sensitive(s).is_none() && !c.denies_body(path))
                .unwrap_or(&stem);
            Ok(format!("[{label}]({})", catalog::encoded(path)))
        };
        let mut changed = Vec::new();
        let mut topic_text = before_topic.clone();
        for (path, ids) in &self.replaces {
            let id = self.id.as_deref().context("대체할 새 문단 번호 누락")?;
            if path == &self.target {
                topic_text = paragraph::supersede(&topic_text, path, ids, id)?;
            } else {
                let file = c.wiki.join(path);
                let before = read(&file)?;
                let next = paragraph::supersede(&before, path, ids, id)?;
                if next != before {
                    changed.push((file, next));
                }
            }
        }
        let mut retracted = Vec::new();
        for (path, ids) in &self.retracts {
            let text = if path == &self.target {
                topic_text = paragraph::retract(&topic_text, path, ids, &self.raw)?;
                before_topic.clone()
            } else {
                let file = c.wiki.join(path);
                let before = read(&file)?;
                let next = paragraph::retract(&before, path, ids, &self.raw)?;
                if next != before {
                    changed.push((file, next));
                }
                before
            };
            for id in ids {
                retracted.push(format!("{} {id}", link(path, &text)?));
            }
        }
        let nl = paragraph::newline(&topic_text);
        let next_topic = if !self.retracts.is_empty()
            || self.id.is_some()
                && topic_text.contains(&self.paragraph.replace("\r\n", "\n").replace('\n', nl))
        {
            topic_text
        } else if let Some(anchor) = &self.anchor {
            let at = paragraph::end_offset(&topic_text, &self.target, anchor)?;
            let end = catalog::sections(&topic_text)
                .into_iter()
                .map(|(start, _)| start)
                .find(|start| *start > at)
                .unwrap_or(topic_text.len());
            append_entry(&topic_text, end, &self.paragraph)
        } else if let Some(section) = &self.section {
            insert_section(&topic_text, section, &self.paragraph)?
        } else {
            insert_named_section(&topic_text, "기록", &self.paragraph)?
        };
        let topic = link(&self.target, &before_topic)?;
        let original_link = format!("[{}]({})", self.title, catalog::encoded(&self.raw));
        let before_index = read(&index)?;
        let entries = if !retracted.is_empty() {
            retracted
                .iter()
                .map(|item| format!("- 철회 {item} · 원자료 {original_link}"))
                .collect()
        } else if self.new_topic {
            vec![format!("- 새 주제 {topic} · 원자료 {original_link}")]
        } else {
            vec![format!("- 원자료 {original_link}")]
        };
        let mut next_index = before_index.clone();
        for entry in &entries {
            next_index = insert_named_section(&next_index, "사서 등록", entry)?;
        }
        let before_log = read(&log)?;
        let sep = before_log
            .lines()
            .rev()
            .find_map(|line| {
                let heading = line.strip_prefix("## ")?;
                chrono::NaiveDate::parse_from_str(heading.get(..10)?, "%Y-%m-%d").ok()?;
                [" | ", " — "]
                    .into_iter()
                    .find(|sep| heading[10..].starts_with(sep))
            })
            .unwrap_or(" — ");
        let action = if retracted.is_empty() {
            format!("반영 문서 {topic}")
        } else {
            format!("철회 {}", retracted.join(", "))
        };
        let entry = format!("원자료 {original_link} · {action}");
        let next_log = if before_log.lines().any(|line| line == entry) {
            before_log.clone()
        } else {
            let at = kst();
            let record = format!(
                "## {}{sep}{}\n\n기록 시각 {}\n\n{entry}",
                at.date_naive(),
                self.title,
                at.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
            );
            append_entry(&before_log, before_log.len(), &record)
        };
        let secret =
            c.private_path(Path::new(&self.raw)) || c.private_path(Path::new(&self.target));
        let mut documents = vec![(target, before_topic, next_topic)];
        if !secret {
            documents.push((index, before_index, next_index));
            documents.push((log, before_log, next_log));
        }
        for (path, before, next) in documents {
            if before != next {
                changed.push((path, next));
            }
        }
        Ok(changed)
    }
}

pub fn finish_edit(c: &Config) -> Result<Option<String>> {
    let journal = c.state.join("pending-edit");
    if !journal.exists() {
        return Ok(None);
    }
    let edit: PendingEdit = serde_json::from_slice(&fs::read(journal.join("edit.json"))?)?;
    let changed = edit.changed_documents(c)?;
    let original = fs::read(journal.join("original"))?;
    let source = c.wiki.join(&edit.inbox);
    let raw = c.wiki.join(&edit.raw);
    let target = c.wiki.join(&edit.target);
    for path in [&source, &raw, &target] {
        catalog::plain_path(&c.wiki, path)?;
        ensure!(
            !path.exists() || storage::text_file(path)?,
            "반영할 문서가 글 파일이 아닙니다"
        );
    }
    storage::before_edit(c, edit.targets(), Some(&edit.raw))?;
    fs::create_dir_all(raw.parent().unwrap())?;
    if raw.exists() {
        ensure!(fs::read(&raw)? == original, "같은 이름의 원자료가 있습니다");
    } else {
        let tmp = raw.with_added_extension("part");
        fs::write(&tmp, &original)?;
        fs::rename(tmp, &raw)?;
    }
    for (path, next) in changed {
        fs::create_dir_all(path.parent().context("문서 폴더 누락")?)?;
        let tmp = c.state.join("edit-file.part");
        fs::write(&tmp, next)?;
        storage::install(&tmp, &path)?;
    }
    attachments::transfer(&source, &raw, c.max_file_bytes)?;
    storage::upload_assets(c, &raw)?;
    if source.exists() && fs::read(&source)? == original {
        fs::remove_file(source)?;
    }
    let done = c.state.join(format!(
        "completed-{}",
        kst().timestamp_nanos_opt().unwrap()
    ));
    fs::rename(journal, &done)?;
    fs::remove_dir_all(done)?;
    Ok(Some(edit.raw))
}

fn process(c: &Config, p: &Path, sig: &service::Signature, r: &mut Round) -> Result<()> {
    let name = p
        .file_name()
        .unwrap()
        .to_str()
        .context("파일명 인코딩 오류")?;
    if inbox_pdf(c, p) {
        return hold_unchecked(c, p, "지원하지 않는 파일 형식", r);
    }
    let memo = catalog::InboxMemo::read(c, p)?;
    let text = memo.text();
    if p.parent() == Some(c.wiki.join("inbox/자료").as_path()) {
        if text.trim().is_empty() || ADDRESS.replace_all(text.trim(), "").trim().is_empty() {
            return hold_unchecked(c, p, "본문 자료 없음", r);
        }
    } else {
        let Some(m) = memo.header() else {
            return hold_unchecked(c, p, "근거 없음", r);
        };
        let group = attachments::group(p);
        let mut expected = m.attachments.clone();
        expected.sort();
        if !expected.is_empty() && !group.exists() {
            let held = c.wiki.join("inbox/보류").join(name);
            if !held.exists() && attachments::group(&held).exists() {
                attachments::transfer(&held, p, c.max_file_bytes)?;
            }
        }
        let mut actual = if group.exists() {
            storage::plain(group.parent().unwrap())?;
            storage::plain(&group)?;
            attachments::validate(
                &fs::read_dir(&group)?
                    .map(|e| e.map(|e| e.path()))
                    .collect::<std::io::Result<Vec<_>>>()?,
                c.max_file_bytes,
            )?
        } else {
            vec![]
        };
        actual.sort();
        ensure!(
            expected == actual,
            "메모와 첨부 목록이 다릅니다. 동기화가 끝난 뒤 다시 실행하십시오"
        );
        if m.evidence.trim().is_empty() {
            return hold_unchecked(c, p, "근거 없음", r);
        }
        ensure!(
            matches!(m.origin.as_str(), "internal" | "external"),
            "출처 구분 오류"
        );
    }
    let declared = memo.header().map_or(&[][..], |m| m.replaces.as_slice());
    if memo.origin() == "external" && !declared.is_empty() {
        return hold_unchecked(c, p, "외부 메모는 문단 대체를 선언할 수 없습니다", r);
    }
    let retracts = memo.header().map_or(&[][..], |m| m.retracts.as_slice());
    if memo.origin() == "external" && !retracts.is_empty() {
        return hold_unchecked(c, p, "외부 메모는 철회를 선언할 수 없습니다", r);
    }
    let body = memo.body();
    if paragraph::reserved_markup(body) {
        return hold_unchecked(c, p, "명령 포함", r);
    }
    if paragraph::concealed_markup(body) {
        return hold_unchecked(
            c,
            p,
            "명령 포함 · 숨은 표식이 있습니다. HTML 주석, 숨김 속성, 이모지와 보이지 않는 문자를 지우고 다시 올리십시오",
            r,
        );
    }
    if body.trim().is_empty() {
        return hold_unchecked(c, p, "본문 자료 없음", r);
    }
    let secret = memo.private();
    if let Some(stored) = memo.header().and_then(|m| m.stored.as_ref()) {
        if secret {
            return hold_private(
                c,
                p,
                "비공개 메모에 보관소 위치가 있음 · 고칠 곳: --public으로 다시 올리거나 보관 칸을 뺌",
                r,
            );
        }
        if let Some(field) = store::malformed(c, stored) {
            return hold(
                c,
                p,
                &format!(
                    "보관 위치 형식 오류 · {field} · 고칠 곳: wiki memo로 다시 올림(손으로 쓴 머리말은 받지 않음)"
                ),
                r,
            );
        }
    }
    if memo.personal().is_some()
        && (memo.origin() == "external"
            || memo
                .header()
                .is_some_and(|m| m.project.is_some() || m.topic.is_some())
            || !declared.is_empty()
            || !retracts.is_empty())
    {
        return hold_private(
            c,
            p,
            "개인 메모는 외부 출처, 프로젝트, 대상 문서, 대체, 철회와 함께 쓸 수 없습니다 · 고칠 곳: 본문만 새 개인 메모로 다시 올림",
            r,
        );
    }
    let found = search::replacements(c, declared)?;
    if let Some(mismatch) = found.iter().find(|f| f.private == Some(!secret)) {
        let reason = if secret {
            format!(
                "공개 대상은 비공개 메모로 대체할 수 없습니다 · {} · --private를 빼십시오",
                mismatch.value
            )
        } else {
            format!(
                "비공개 대상은 공개 메모로 대체할 수 없습니다 · {} · --private를 붙이십시오",
                mismatch.value
            )
        };
        return hold_private(c, p, &reason, r);
    }
    if found
        .iter()
        .any(|f| matches!(f.target, search::Target::Waiting))
    {
        return Err(remedy::advised(
            "정정 대상 메모가 아직 대기함에 있습니다",
            Fix::Run,
            Some("할 일 없음. 대상이 처리되면 다음 회차에 이 정정을 반영합니다.".into()),
        ));
    }
    if let Some(gone) = found
        .iter()
        .find(|f| !matches!(f.target, search::Target::Current(_)))
    {
        return hold(
            c,
            p,
            &format!("정정 대상 {} · {}", gone.state(), gone.value),
            r,
        );
    }
    let chosen = memo.header().and_then(|m| m.topic.as_deref());
    let private_folder = if secret && memo.personal().is_none() {
        if memo.origin() == "external" {
            return hold_private(c, p, "외부 출처 메모는 비공개로 올릴 수 없습니다.", r);
        }
        if memo.header().is_some_and(|m| m.project.is_some()) {
            return hold_private(
                c,
                p,
                "비공개 문서는 보고판에 들어가지 않습니다. --project를 빼십시오.",
                r,
            );
        }
        let folder = match c.memo_private_folder() {
            Ok(folder) => folder,
            Err(e) => return hold_private(c, p, &format!("{e} {}", Fix::PrivateFolder.text()), r),
        };
        if let Some(topic) = chosen {
            if !topic_path(topic) || !c.private_topic(topic) {
                return hold_private(
                    c,
                    p,
                    &format!(
                        "비공개 메모의 대상 문서가 비공개 폴더 밖 · {topic} · 고칠 곳: --topic을 {}/ 안 문서로 고치거나 --public으로 다시 올림",
                        folder.display()
                    ),
                    r,
                );
            }
            let dest = c.wiki.join(topic);
            catalog::plain_path(&c.wiki, &dest)?;
            match dest.metadata() {
                Ok(meta) if meta.is_file() => {}
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e.into()),
                _ => {
                    return hold_private(
                        c,
                        p,
                        &format!(
                            "대상 문서 없음 · {topic} · 고칠 곳: 비공개 폴더의 기존 문서를 지정하거나 --topic 없이 다시 올림(새 문서가 만들어짐)"
                        ),
                        r,
                    );
                }
            }
        }
        Some(folder)
    } else {
        None
    };
    let stated = secret || memo.public();
    let needs_visibility = !stated
        && memo
            .header()
            .is_some_and(|m| m.attachments.iter().any(|name| image_name(name)));
    let mut project = None;
    if let Some(report) = &c.report
        && let Some(name) = memo
            .header()
            .and_then(|m| m.project.as_deref())
            .map(str::trim)
    {
        let Some(known) = report::named(report, name) else {
            let reason = format!(
                "알 수 없는 프로젝트 · {name} · 서버 프로젝트 표에 없음 · 쓸 수 있는 이름: {} · 고칠 곳: 이름을 고쳐 다시 올리거나, 서버 [report] 표에 더한 뒤 wiki requeue",
                report.project_names()
            );
            return hold_in(c, p, &reason, r, secret || needs_visibility);
        };
        project = Some(known.code.clone());
    }
    let title = memo.title();
    // `wiki memo` refuses such titles, but `inbox/외부/` memos skip that check.
    // An error would leave the memo in the inbox and fail it every round.
    if !valid_name(title) {
        let reason = format!(
            "주제 파일명으로 쓸 수 없는 메모 제목 · {} · 고칠 곳: 제목을 고쳐 다시 올림",
            title_problem(title)
        );
        return hold_in(c, p, &reason, r, secret || needs_visibility);
    }
    if !retracts.is_empty() {
        if !declared.is_empty() || chosen.is_some() || secret {
            return hold(
                c,
                p,
                "철회는 대체·대상 문서·비공개와 함께 지정할 수 없습니다",
                r,
            );
        }
        return retract(c, p, sig, &memo, retracts, r);
    }
    if needs_visibility {
        return hold_private(
            c,
            p,
            &format!(
                "{} {}",
                attachments::VISIBILITY_REQUIRED,
                attachments::PRIVACY_RULE
            ),
            r,
        );
    }
    let mut targets = search::replaced(found);
    if !declared.is_empty()
        && let Some(reason) = foreign_targets(c, &memo, &targets)?
    {
        return hold(c, p, &reason, r);
    }
    if c.report.is_some() && project.is_none() {
        project = targets.first().and_then(|p| p.project.clone());
    }
    let docs = if declared.is_empty() && !secret {
        let query: String = body.chars().take(c.judge_chars).collect();
        catalog::docs(c, &format!("{title}\n{query}"))?
    } else {
        catalog::Documents::default()
    };
    let queries = [search::terms(title), search::terms(body)];
    let near = |para: &paragraph::Paragraph, queries: &[BTreeSet<String>]| {
        let filename = Path::new(&para.path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let words = search::terms(&format!("{filename} {} {}", para.heading, para.body));
        queries.iter().any(|q| {
            !q.is_empty()
                && q.intersection(&words).count() as f64 >= c.placement_min_overlap * q.len() as f64
        })
    };
    let overlaps = |para: &paragraph::Paragraph| near(para, &queries);
    let named = if secret && chosen.is_some() {
        vec![]
    } else {
        search::named_topics(c, title)?
    };
    let placed = |para: &paragraph::Paragraph| {
        near(para, &queries[1..])
            || (near(para, &queries[..1]) && named.iter().any(|(_, path)| *path == para.path))
    };
    if !stated
        && (named.iter().any(|(_, path)| c.denies_body(path))
            || chosen.is_some_and(|topic| c.denies_body(topic))
            || docs.protected().any(&overlaps))
    {
        return hold_private(
            c,
            p,
            &format!(
                "보호 문서와 가까운 메모입니다. {}",
                attachments::PRIVACY_RULE
            ),
            r,
        );
    }
    if !secret && let Some(topic) = chosen {
        if !declared.is_empty() {
            return hold(c, p, "문단 대체와 대상 문서를 함께 지정할 수 없습니다", r);
        }
        let new_topic = memo.origin() == "internal"
            && memo.header().is_some_and(|m| {
                m.host == "wiki-editor" && m.evidence.starts_with("large_document: ")
            });
        if let Some(refusal) = search::topic_refusal(c, topic, new_topic)? {
            return hold(c, p, &format!("{refusal} · 고친 뒤 다시 올리십시오"), r);
        }
    }
    let duplicate = |matched: &paragraph::Paragraph| {
        format!("{} ({})", matched.id, catalog::display_path(&matched.path))
    };
    let matched = docs
        .paragraphs()
        .filter(|para| nearly_same(body, &para.body))
        .map(duplicate)
        .collect::<Vec<_>>();
    if !matched.is_empty() {
        return hold(c, p, &format!("중복 · {}", matched.join(", ")), r);
    }
    let decision = if secret {
        Decision::New
    } else {
        let request = if declared.is_empty() {
            catalog::Request::Memo(&memo)
        } else {
            catalog::Request::Check(&memo)
        };
        match catalog::model(c, request, &docs) {
            Err(e) if e.is::<catalog::JudgeBudget>() => return hold(c, p, &e.to_string(), r),
            result => result?,
        }
    };
    service::check(c, true)?;
    ensure!(
        service::signature(p)? == *sig && fs::read(p)? == text.as_bytes(),
        "판정 중 메모가 바뀌었습니다. 다음 회차에서 검사합니다"
    );
    let summary = match decision {
        Decision::Command => return hold(c, p, "명령 포함", r),
        Decision::Duplicate { related } => {
            let matched = docs
                .paragraphs()
                .filter(|para| related.contains(&para.id))
                .map(duplicate)
                .collect::<Vec<_>>()
                .join(", ");
            return hold(c, p, &format!("중복 · {matched}"), r);
        }
        Decision::Conflict { related, summary } => {
            if memo.origin() == "external" {
                return hold(c, p, "정리 제안", r);
            }
            ensure!(
                !summary.trim().is_empty()
                    && summary.chars().count() <= 400
                    && !summary.contains(['\n', '\r', '[', ']', '<', '>'])
                    && !paragraph::reserved_markup(&summary)
                    && !paragraph::concealed_markup(&summary)
                    && sensitive(&summary).is_none()
                    && ADDRESS
                        .find_iter(&summary)
                        .all(|u| body.contains(u.as_str())),
                problem(
                    "충돌 요약은 근거에 있는 주소만 포함한 짧은 평문 한 문장이어야 합니다",
                    Fix::Response
                )
            );
            targets = search::targets(c, &related, None)?;
            for old in &targets {
                let reason = format!(
                    "충돌 근거 확인 필요 · {} ({})의 원자료 링크를 확인한 뒤 --replaces로 등록하십시오",
                    old.path, old.id
                );
                if old.sources.is_empty() {
                    return hold(c, p, &reason, r);
                }
                for source in &old.sources {
                    let file = c.wiki.join(source);
                    if source.split('/').any(|s| s == "첨부") || !file.try_exists()? {
                        return hold(c, p, &reason, r);
                    }
                    catalog::plain_path(&c.wiki, &file)?;
                    if !storage::text_file(&file)? {
                        return hold(c, p, &reason, r);
                    }
                }
            }
            let ids = targets
                .iter()
                .map(|old| old.id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Some(format!("{} (대상: {ids})", summary.trim()))
        }
        Decision::New => None,
    };
    let mut candidates = docs.paragraphs().filter(|para| placed(para));
    let nearest = targets.first().or_else(|| candidates.next());
    let anchor = if let Some(topic) = chosen {
        targets.first().filter(|p| p.path == topic).or_else(|| {
            docs.paragraphs()
                .find(|p| p.path == topic && overlaps(p) && !reference_block(&p.body))
        })
    } else {
        nearest.and_then(|p| {
            if !targets.is_empty() || !reference_block(&p.body) {
                Some(p)
            } else {
                candidates.find(|other| other.path == p.path && !reference_block(&other.body))
            }
        })
    };
    let target = if let Some(topic) = chosen {
        topic.to_owned()
    } else if let Some(para) = nearest {
        para.path.clone()
    } else if let Some(owner) = memo.personal() {
        format!("wiki/{PERSONAL_DIR}/{owner}/{title}.md")
    } else if let Some(folder) = private_folder {
        search::best_named(&named, |path| c.private_topic(path))
            .unwrap_or_else(|| format!("{}/{title}.md", folder.display()))
    } else if let Some(path) = search::best_named(&named, |path| !c.denies_body(path)) {
        path
    } else if memo.origin() == "external" {
        c.external_topic.clone()
    } else {
        let words = search::terms(&format!("{title} {body}"));
        let folder = c
            .guides
            .iter()
            .filter_map(|(folder, guide)| {
                let terms = search::terms(&format!("{folder} {guide}"));
                let score = words.intersection(&terms).count();
                (score > 0).then_some((score, folder))
            })
            .max_by_key(|(score, _)| *score)
            .map_or("wiki", |(_, folder)| folder.as_str());
        format!("{folder}/{title}.md")
    };
    ensure!(
        target
            .strip_prefix("wiki/")
            .is_some_and(|s| s.split('/').all(valid_name)),
        "반영할 주제 문서의 경로를 확인하십시오"
    );
    let dest = c.wiki.join(&target);
    catalog::plain_path(&c.wiki, &dest)?;
    let raw = memo.raw();
    let rawfile = c.wiki.join(raw);
    catalog::plain_path(&c.wiki, &rawfile)?;
    if rawfile.exists() {
        ensure!(
            storage::text_file(&rawfile)? && fs::read(&rawfile)? == text.as_bytes(),
            "같은 이름의 원자료가 있습니다"
        );
    }
    let id = format!("p-{}", &model::nonce()?[..24]);
    let date = raw.split('/').nth(1).context("원자료 날짜 누락")?;
    let paragraph = paragraph::render(
        paragraph::NewMark {
            id: &id,
            project: project.as_deref(),
            summary: summary.as_deref(),
        },
        date,
        memo.origin(),
        memo.header()
            .filter(|m| m.host == "wiki-editor")
            .and_then(|m| m.evidence.split_once(": "))
            .map(|(rule, _)| rule)
            .filter(|rule| c.editor.rules.contains_key(*rule)),
        body,
        raw,
        &target,
    )?;
    let mut replaces = BTreeMap::<String, Vec<String>>::new();
    if !declared.is_empty() {
        for old in &targets {
            replaces
                .entry(old.path.clone())
                .or_default()
                .push(old.id.clone());
        }
    }
    let edit = PendingEdit {
        inbox: catalog::relative(&c.wiki, p)?,
        raw: raw.into(),
        section: None,
        new_topic: !(secret && chosen.is_some()) && !dest.try_exists()?,
        title: title.into(),
        target,
        paragraph,
        id: Some(id),
        anchor: anchor.map(|p| p.id.clone()),
        replaces,
        retracts: BTreeMap::new(),
    };
    apply(c, &edit, text, r)
}

/// What `valid_name` refuses in a memo title, for the hold reason.
fn title_problem(title: &str) -> String {
    if title.len() > 180 {
        return format!("180바이트 초과({}바이트)", title.len());
    }
    let mut found = Vec::new();
    for ch in title.chars() {
        let shown = if ch.is_control() {
            "제어 문자".to_owned()
        } else if r#"%[]()#\/:"<>|?*"#.contains(ch) {
            format!("`{ch}`")
        } else {
            continue;
        };
        if !found.contains(&shown) {
            found.push(shown);
        }
    }
    if found.is_empty() {
        "빈 제목, 앞 마침표, 끝 빈칸·마침표 또는 예약 이름".into()
    } else {
        format!("쓸 수 없는 글자 {}", found.join(" "))
    }
}

fn author_host(c: &Config, para: &paragraph::Paragraph) -> Result<Option<String>> {
    let Some(source) = para.sources.last() else {
        return Ok(None);
    };
    let file = c.wiki.join(source);
    if !file.try_exists()? {
        return Ok(None);
    }
    rocky::header_host(&file)
}

fn foreign_targets(
    c: &Config,
    memo: &catalog::InboxMemo,
    targets: &[paragraph::Paragraph],
) -> Result<Option<String>> {
    let requester = memo.header().map(|m| m.host.as_str()).unwrap_or_default();
    if requester == "wiki-editor" || rocky::is_admin(&c.state, requester)? {
        return Ok(None);
    }
    let owner = rocky::owner_of(&c.state, requester)?;
    for old in targets {
        let author = author_host(c, old)?
            .map(|host| rocky::owner_of(&c.state, &host))
            .transpose()?;
        if author.as_deref() != Some(owner.as_str()) {
            return Ok(Some(format!(
                "다른 사람이 올린 문단은 철회·대체할 수 없습니다 · {} ({}) · 본인이 올린 문단만 고칠 수 있습니다. 관리자에게 요청하십시오",
                old.id,
                catalog::display_path(&old.path)
            )));
        }
    }
    Ok(None)
}

fn retract(
    c: &Config,
    p: &Path,
    sig: &service::Signature,
    memo: &catalog::InboxMemo,
    ids: &[String],
    r: &mut Round,
) -> Result<()> {
    let raw = memo.raw();
    let targets = search::targets(c, ids, Some(raw))?;
    if targets
        .iter()
        .any(|old| c.denies_body(&old.path) || c.private_path(Path::new(&old.path)))
    {
        return hold(c, p, "보호 문서의 문단은 철회할 수 없습니다", r);
    }
    if let Some(reason) = foreign_targets(c, memo, &targets)? {
        return hold(c, p, &reason, r);
    }
    let text = memo.text();
    service::check(c, true)?;
    ensure!(
        service::signature(p)? == *sig && fs::read(p)? == text.as_bytes(),
        "판정 중 메모가 바뀌었습니다. 다음 회차에서 검사합니다"
    );
    let rawfile = c.wiki.join(raw);
    catalog::plain_path(&c.wiki, &rawfile)?;
    if rawfile.exists() {
        ensure!(
            storage::text_file(&rawfile)? && fs::read(&rawfile)? == text.as_bytes(),
            "같은 이름의 원자료가 있습니다"
        );
    }
    let mut retracts = BTreeMap::<String, Vec<String>>::new();
    for old in &targets {
        retracts
            .entry(old.path.clone())
            .or_default()
            .push(old.id.clone());
    }
    let edit = PendingEdit {
        inbox: catalog::relative(&c.wiki, p)?,
        raw: raw.into(),
        target: retracts.keys().next().context("철회할 문단 누락")?.clone(),
        paragraph: String::new(),
        section: None,
        new_topic: false,
        title: memo.title().into(),
        anchor: None,
        replaces: BTreeMap::new(),
        id: None,
        retracts,
    };
    apply(c, &edit, text, r)
}

fn apply(c: &Config, edit: &PendingEdit, text: &str, r: &mut Round) -> Result<()> {
    if c.state.join("protect/manifest.json").try_exists()? {
        let (captured, _) = storage::current_paths(c)?;
        protect::verify(
            c,
            edit.targets()
                .into_iter()
                .chain(["index.md", "log.md", &edit.raw])
                .filter(|p| !captured.contains(*p)),
        )?;
    }
    edit.changed_documents(c)?;
    let stage = c.state.join(format!("prepare-{}", model::nonce()?));
    fs::create_dir(&stage)?;
    fs::write(stage.join("original"), text)?;
    fs::write(stage.join("edit.json"), serde_json::to_vec(edit)?)?;
    fs::rename(stage, c.state.join("pending-edit"))?;
    r.applied
        .push(finish_edit(c)?.context("반영할 메모가 없습니다")?);
    Ok(())
}

pub fn reference_block(body: &str) -> bool {
    let lines = body.lines().map(str::trim).filter(|line| !line.is_empty());
    let table = lines.clone().all(|line| line.contains('|'))
        && lines
            .clone()
            .any(|line| line.contains("---") && line.chars().all(|ch| "|-: \t".contains(ch)));
    table
        || lines.into_iter().all(|line| {
            let item = line
                .strip_prefix("- ")
                .or_else(|| line.strip_prefix("* "))
                .or_else(|| line.strip_prefix("+ "));
            let content = item.unwrap_or(line);
            catalog::LINKS.find(content).is_some_and(|link| {
                link.start() == 0 && (item.is_some() || link.end() == content.len())
            })
        })
}

fn nearly_same(left: &str, right: &str) -> bool {
    let words = |s: &str| {
        s.trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '.' | '。'))
            .split_whitespace()
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
    };
    let left = words(left);
    let right = words(right);
    if left == right {
        return true;
    }
    let content = |w: &&String| !matches!(w.as_str(), "또한" | "아울러" | "그리고");
    left.len().min(right.len()) * 10 >= left.len().max(right.len()) * 9
        && left.iter().filter(content).eq(right.iter().filter(content))
}

enum Audit {
    Reuse,
    Inspect,
    Supplement,
}

fn audit(c: &Config, mode: &Audit) -> Result<String> {
    let mut findings = lint::findings(c)?;
    let mut lines = Vec::new();
    let mut paths = Vec::new();
    for f in findings.iter().filter(|f| {
        matches!(mode, Audit::Supplement)
            && f.rule == "unindexed"
            && f.path.starts_with("wiki/")
            && !c.private_path(Path::new(&f.path))
    }) {
        let path = Path::new(&f.path);
        let text = fs::read_to_string(c.wiki.join(path))?;
        let label = catalog::document_title(&text)
            .filter(|s| valid_name(s) && sensitive(s).is_none() && !c.denies_body(&f.path))
            .unwrap_or_else(|| path.file_stem().unwrap().to_str().unwrap());
        lines.push(format!(
            "- 색인 보충 [{label}]({})",
            catalog::encoded(&f.path)
        ));
        paths.push(format!("- {}", f.path));
    }
    if !lines.is_empty() {
        storage::before_edit(c, vec!["index.md", "log.md"], None)?;
        for (name, heading, added) in [
            (
                "log.md",
                format!("{} · 색인 보충", kst().date_naive()),
                paths,
            ),
            ("index.md", "색인 보충".into(), lines),
        ] {
            let target = c.wiki.join(name);
            catalog::plain_path(&c.wiki, &target)?;
            let mut text = fs::read_to_string(&target)?;
            for line in added {
                text = insert_named_section(&text, &heading, &line)?;
            }
            let stage = c.state.join(format!("audit-{}.part", model::nonce()?));
            fs::write(&stage, text)?;
            storage::install(&stage, &target)?;
        }
        storage::seal(c)?;
        findings = lint::findings(c)?;
    }
    let mut report = format!("점검일: {}\n", kst().date_naive());
    for (rule, label) in lint::RULES {
        if rule == lint::NO_PROJECT.0 && c.report.is_none() {
            continue;
        }
        let items = findings
            .iter()
            .filter(|f| f.rule == rule && !c.private_path(Path::new(&f.path)))
            .map(|f| format!("{} — {}", f.path, f.evidence))
            .collect();
        report.push_str(&format!("\n### {label}\n{}\n", list(items)));
    }
    Ok(report)
}

fn active_failures(
    c: &Config,
    failures: &mut BTreeMap<String, Value>,
    latest: &[Value],
) -> Result<usize> {
    let pending = pending(c)?
        .iter()
        .map(|p| catalog::relative(&c.wiki, p))
        .collect::<Result<BTreeSet<_>>>()?;
    for failure in latest {
        failures.insert(
            failure["file"].as_str().unwrap().to_owned(),
            failure.clone(),
        );
    }
    failures.retain(|path, _| pending.contains(path));
    Ok(pending.len())
}

pub fn held_status(c: &Config) -> Result<Vec<String>> {
    let mut held = Vec::new();
    let dir = c.wiki.join("inbox/보류");
    catalog::plain_path(&c.wiki, &dir)?;
    if dir.try_exists()? {
        for entry in fs::read_dir(&dir)? {
            let p = entry?.path();
            if p.extension().is_some_and(|e| e == "reason") && p.with_extension("").is_file() {
                storage::plain(&p)?;
                held.push(format!(
                    "{} — {}",
                    p.file_stem().unwrap().to_string_lossy(),
                    fs::read_to_string(&p)?
                ));
            }
        }
        held.sort();
    }
    let private = dir.join(PRIVATE_DIR);
    catalog::plain_path(&c.wiki, &private)?;
    let mut private_edits = 0;
    if private.try_exists()? {
        for entry in fs::read_dir(private)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "reason")
                && path.with_extension("").is_file()
            {
                storage::plain(&path)?;
                if fs::read_to_string(path)?.starts_with("외부 수정 · ") {
                    private_edits += 1;
                }
            }
        }
    }
    if private_edits > 0 {
        held.push(format!("비공개 외부 수정 보류 {private_edits}건"));
    }
    Ok(held)
}

fn status(
    c: &Config,
    failures: &BTreeMap<String, Value>,
    remaining: usize,
    limit: bool,
    quarantine: &[(String, String)],
    mode: Audit,
) -> Result<()> {
    let path = c.wiki.join("사서 현황.md");
    if path.try_exists()? {
        storage::plain(&path)?;
    }
    let check = if !matches!(mode, Audit::Reuse) || !path.exists() {
        audit(c, &mode)?
    } else {
        let previous = fs::read_to_string(&path)?;
        let check = previous
            .split_once("\n## 점검\n\n")
            .map_or("", |(_, check)| check);
        let classified = check
            .lines()
            .any(|line| line.strip_prefix("### ") == Some(lint::NO_PROJECT.1));
        if classified == c.report.is_some() {
            check.to_owned()
        } else {
            audit(c, &Audit::Inspect)?
        }
    };
    let held = held_status(c)?;
    let proposals = held
        .iter()
        .filter(|s| s.ends_with("정리 제안"))
        .cloned()
        .collect::<Vec<_>>();
    let excluded = search::excluded(&*search::synchronize(c)?, c, None)?
        .into_iter()
        .map(|(path, kind)| format!("{path} — 민감정보 패턴({kind})"))
        .collect();
    let text = format!(
        "# 사서 현황\n\n{}\n\n{}\n\n대기 {}건 · 회차 상한 {}{}\n\n## 보류\n{}\n\n## 실패\n{}\n\n## 격리\n{}\n\n## 정리 제안\n{}\n\n## 최근 7일\n{}\n\n## 민감정보로 검색에서 제외된 문서\n{}\n\n## 점검\n\n{check}",
        service::heartbeat()?,
        if c.remote.is_empty() {
            "원격 백업 꺼짐"
        } else {
            "원격 백업 사용"
        },
        remaining,
        if limit { "도달" } else { "미도달" },
        editor_line(c),
        list(held),
        list(
            failures
                .values()
                .map(|v| format!(
                    "{} — {}",
                    v["file"].as_str().unwrap_or(""),
                    v["reason"].as_str().unwrap_or("")
                ))
                .collect()
        ),
        list(
            quarantine
                .iter()
                .map(|(p, k)| format!("{p} — {k}"))
                .collect()
        ),
        list(proposals),
        metrics::recent(c)?,
        list(excluded)
    );
    service::write_status(c, &text)
}

pub fn editor_line(c: &Config) -> String {
    match editor::status_line(c) {
        Ok(Some(line)) => format!("\n\n{line}"),
        Ok(None) => String::new(),
        Err(e) => format!("\n\n편집자 상태 확인 실패: {e}"),
    }
}

pub fn list(values: Vec<String>) -> String {
    if values.is_empty() {
        return "없음".into();
    }
    values
        .into_iter()
        .map(|v| format!("- {v}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn refresh_status(c: &Config) -> Result<()> {
    status(
        c,
        &BTreeMap::new(),
        pending(c)?.len(),
        false,
        &[],
        Audit::Inspect,
    )
}

pub fn run(c: &Config, dry: bool) -> Result<Value> {
    service::check(c, false)?;
    if dry {
        let mut preview = json!({"dry_run":true,"pending":pending(c)?.len(),"limit":50});
        if let Some(days) = c.held_days {
            let (expired, failed) = expired_holds(c, days)?;
            preview["purge"] = json!(expired.iter().map(|h| &h.file).collect::<Vec<_>>());
            if !failed.is_empty() {
                preview["purge_failed"] = json!(failed);
            }
        }
        return Ok(preview);
    }
    let Some(_lock) = storage::lock(c)? else {
        return Ok(json!({"skipped":"다른 실행이 진행 중입니다"}));
    };
    service::owner(c, false)?;
    let initial = service::stable_once(c)?;
    round(c, initial, true, &mut BTreeMap::new())
}

struct Expired {
    file: String,
    memo: PathBuf,
    reason_path: PathBuf,
    reason: String,
}

fn purge_failure(file: &str, e: &anyhow::Error) -> Value {
    json!({"file": file, "reason": format!("{e:#}"), "fix": "메모가 남아 있으면 원인을 고친 뒤 다음 회차에 다시 지웁니다. 메모가 지워지고 사유나 첨부만 남았으면 그 파일을 직접 지우십시오"})
}

fn expired_holds(c: &Config, days: u64) -> Result<(Vec<Expired>, Vec<Value>)> {
    let mut expired = Vec::new();
    let mut failed = Vec::new();
    for folder in ["inbox/보류".to_owned(), format!("inbox/보류/{PRIVATE_DIR}")] {
        let dir = c.wiki.join(&folder);
        catalog::plain_path(&c.wiki, &dir)?;
        if !dir.try_exists()? {
            continue;
        }
        for entry in fs::read_dir(&dir)? {
            let reason_path = entry?.path();
            let memo = reason_path.with_extension("");
            let Some(name) = memo.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if reason_path.extension().is_none_or(|e| e != "reason")
                || !catalog::held_name(name)
                || !librarian_named(name)
                || !memo.is_file()
            {
                continue;
            }
            let file = format!("{folder}/{name}");
            match expired_reason(&memo, &reason_path, days) {
                Ok(Some(reason)) => expired.push(Expired {
                    file,
                    memo,
                    reason_path,
                    reason,
                }),
                Ok(None) => {}
                Err(e) => failed.push(purge_failure(&file, &e)),
            }
        }
    }
    expired.sort_by(|a, b| a.file.cmp(&b.file));
    Ok((expired, failed))
}

fn expired_reason(memo: &Path, reason_path: &Path, days: u64) -> Result<Option<String>> {
    storage::plain(memo)?;
    storage::plain(reason_path)?;
    if kst() - catalog::held_at(memo)? < chrono::TimeDelta::days(days as i64) {
        return Ok(None);
    }
    let reason = fs::read_to_string(reason_path)?;
    Ok((!reason.starts_with("외부 수정 · ")).then_some(reason))
}

fn purge_log(c: &Config, line: Value) -> Result<()> {
    fs::create_dir_all(&c.state)?;
    let mut log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(c.state.join("purged.jsonl"))?;
    writeln!(log, "{line}")?;
    Ok(())
}

fn purge_held(c: &Config) -> Result<(Vec<String>, Vec<Value>)> {
    let Some(days) = c.held_days else {
        return Ok((Vec::new(), Vec::new()));
    };
    let (expired, mut failed) = expired_holds(c, days)?;
    let mut purged = Vec::new();
    for hold in expired {
        match purge_one(c, &hold) {
            Ok(()) => purged.push(hold.file),
            Err(e) => failed.push(purge_failure(&hold.file, &e)),
        }
    }
    let now = chrono::Local::now().to_rfc3339();
    let logged = failed.iter().try_for_each(|f| {
        purge_log(
            c,
            json!({"time": now, "file": f["file"], "failed": f["reason"]}),
        )
    });
    if let Err(e) = logged {
        failed.push(purge_failure("state/purged.jsonl", &e));
    }
    Ok((purged, failed))
}

fn purge_one(c: &Config, hold: &Expired) -> Result<()> {
    let group = attachments::group(&hold.memo);
    let has_group = group.try_exists()?;
    if has_group {
        storage::plain(group.parent().unwrap())?;
        storage::plain(&group)?;
    }
    purge_log(
        c,
        json!({"time": chrono::Local::now().to_rfc3339(), "file": hold.file, "reason": hold.reason.trim_end()}),
    )?;
    fs::remove_file(&hold.memo)?;
    fs::remove_file(&hold.reason_path)?;
    if has_group {
        fs::remove_dir_all(&group)?;
    }
    Ok(())
}

fn queue_file(c: &Config) -> Result<fs::File> {
    fs::create_dir_all(&c.state)?;
    Ok(fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(c.state.join("queue.lock"))?)
}

pub fn queue_lock(c: &Config) -> Result<fs::File> {
    let lock = queue_file(c)?;
    lock.lock()?;
    Ok(lock)
}

#[derive(Serialize, Deserialize)]
struct Requeue {
    name: String,
    folder: String,
    time: String,
    #[serde(default)]
    receipt: Option<RequeueReceipt>,
}

#[derive(Serialize, Deserialize)]
struct RequeueReceipt {
    previous_reason: Option<String>,
    attachments: Option<usize>,
    previous_entries: usize,
}

fn requeue_folder(held: &Value) -> &'static str {
    let header = &held["header"];
    if header.is_null() {
        "inbox/자료"
    } else if header
        .get("출처 구분")
        .or_else(|| header.get("origin"))
        .and_then(Value::as_str)
        == Some("external")
    {
        "inbox/외부"
    } else {
        "inbox"
    }
}

fn requeue_line(name: &str, reason: Option<&str>, folder: &str) -> String {
    format!(
        "- {name} · 이전 사유: {} · 되돌린 곳: {folder}/",
        reason
            .unwrap_or("없음")
            .lines()
            .collect::<Vec<_>>()
            .join(" ")
    )
}

fn count_attachments(c: &Config, group: &Path) -> Result<Option<usize>> {
    catalog::plain_path(&c.wiki, group)?;
    if !group.try_exists()? {
        return Ok(None);
    }
    Ok(Some(storage::files(group)?.len()))
}

fn move_requeued(c: &Config, source: &Path, target: &Path, has_assets: bool) -> Result<()> {
    let source_assets = attachments::group(source);
    let target_assets = attachments::group(target);
    let folder = target.parent().unwrap();
    let asset_dir = target_assets.parent().unwrap();
    let mut created = Vec::new();
    let mut moved_assets = false;
    let movement = (|| -> Result<()> {
        if !folder.try_exists()? {
            fs::create_dir(folder).context("대기함 폴더 생성 실패")?;
            created.push(folder);
        }
        if has_assets {
            if !asset_dir.try_exists()? {
                fs::create_dir(asset_dir).context("첨부 폴더 생성 실패")?;
                created.push(asset_dir);
            }
            if source_assets.try_exists()? {
                storage::rename_new(&source_assets, &target_assets)
                    .context("첨부 묶음 이동 실패")?;
            } else {
                ensure!(
                    target_assets.is_dir(),
                    "옮기던 첨부 묶음이 없습니다. 보류와 대기함의 첨부 폴더를 확인하십시오"
                );
            }
            moved_assets = true;
        }
        storage::rename_new(source, target).context("보류 메모 이동 실패")?;
        Ok(())
    })();
    if let Err(error) = movement {
        if moved_assets {
            storage::rename_new(&target_assets, &source_assets)
                .with_context(|| format!("{error:#}. 첨부 원상복구 실패"))?;
        }
        for dir in created.into_iter().rev() {
            match fs::remove_dir(dir) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::DirectoryNotEmpty => (),
                Err(e) => return Err(e).with_context(|| format!("{error:#}. 새 폴더 정리 실패")),
            }
        }
        if !has_assets || source_assets.is_dir() {
            fs::remove_file(c.state.join("pending-requeue.json"))
                .context("중단한 보류 되돌림 일지 정리 실패")?;
        }
        return Err(error);
    }
    Ok(())
}

pub fn finish_requeue(c: &Config) -> Result<Option<Value>> {
    let journal = c.state.join("pending-requeue.json");
    if !journal.try_exists()? {
        return Ok(None);
    }
    let mut item: Requeue = serde_json::from_slice(&fs::read(&journal)?)?;
    ensure!(
        matches!(item.folder.as_str(), "inbox" | "inbox/외부" | "inbox/자료")
            && catalog::held_name(&item.name),
        "보류 되돌림 일지의 경로가 잘못되었습니다. 보류와 대기함 위치를 확인하십시오"
    );
    let day = chrono::DateTime::parse_from_rfc3339(&item.time)?
        .with_timezone(kst().offset())
        .date_naive();
    let source = c.wiki.join("inbox/보류").join(&item.name);
    let reason_path = source.with_added_extension("reason");
    let mut target = c.wiki.join(&item.folder).join(&item.name);
    let log = c.wiki.join("log.md");
    for path in [
        &source,
        &reason_path,
        &target,
        &attachments::group(&target),
        &attachments::group(&source),
        &log,
    ] {
        catalog::plain_path(&c.wiki, path)?;
    }
    if item.receipt.is_none() {
        let reason = if reason_path.try_exists()? {
            Some(fs::read_to_string(&reason_path)?.trim().to_owned())
        } else {
            None
        };
        if source.is_file() {
            if target.try_exists()? {
                ensure!(
                    fs::read(&source)? == fs::read(&target)?,
                    "이전 보류 되돌림 일지의 두 메모가 다릅니다. 두 파일을 확인하십시오"
                );
                fs::remove_file(&source).context("이전 보류 되돌림의 원본 링크 정리 실패")?;
            } else {
                let old_assets = attachments::group(&target);
                if old_assets.try_exists()? {
                    let original_assets = attachments::group(&source);
                    fs::create_dir_all(original_assets.parent().unwrap())?;
                    storage::rename_new(&old_assets, &original_assets)?;
                }
                item.folder = requeue_folder(&catalog::held(c, Some(&item.name))?).to_owned();
                target = c.wiki.join(&item.folder).join(&item.name);
                catalog::plain_path(&c.wiki, &target)?;
                catalog::plain_path(&c.wiki, &attachments::group(&target))?;
            }
        }
        let assets = attachments::group(if source.is_file() { &source } else { &target });
        item.receipt = Some(RequeueReceipt {
            previous_reason: reason,
            attachments: count_attachments(c, &assets)?,
            previous_entries: 0,
        });
        storage::write_json(&journal, &item)?;
    }
    let receipt = item.receipt.as_ref().unwrap();
    if source.try_exists()? {
        move_requeued(c, &source, &target, receipt.attachments.is_some())?;
    }
    ensure!(
        target.is_file(),
        "되돌린 메모가 없습니다. 보류와 대기함의 파일을 확인하십시오"
    );
    if reason_path.try_exists()? {
        fs::remove_file(&reason_path).context("이전 보류 사유 삭제 실패")?;
    }
    let line = requeue_line(&item.name, receipt.previous_reason.as_deref(), &item.folder);
    let text = fs::read_to_string(&log).context("log.md 읽기 실패")?;
    if text.lines().filter(|s| *s == line).count() <= receipt.previous_entries {
        let heading = format!("{day} · 보류 되돌림");
        let sections = catalog::sections(&text);
        let next = if let Some(index) = sections.iter().position(|(_, name)| *name == heading) {
            append_entry(
                &text,
                sections.get(index + 1).map_or(text.len(), |(at, _)| *at),
                &line,
            )
        } else {
            append_entry(&text, text.len(), &format!("## {heading}\n\n{line}"))
        };
        storage::before_edit(c, vec!["log.md"], None).context("log.md 복사본 확보 실패")?;
        let stage = c.state.join("requeue-log.part");
        fs::write(&stage, next).context("log.md 임시 파일 쓰기 실패")?;
        storage::install(&stage, &log).context("log.md 설치 실패")?;
    }
    storage::seal(c).context("log.md 복사본 확정 실패")?;
    fs::remove_file(journal).context("보류 되돌림 일지 정리 실패")?;
    Ok(Some(
        json!({"name":item.name,"previous_reason":receipt.previous_reason,"requeued_to":format!("{}/",item.folder),"attachments":receipt.attachments.unwrap_or(0)}),
    ))
}

pub fn requeue(c: &Config, name: &str) -> Result<Value> {
    ensure!(
        catalog::held_name(name),
        "보류 파일 이름 형식 오류입니다. wiki held 목록의 name을 사용하십시오"
    );
    let source = c.wiki.join("inbox/보류").join(name);
    catalog::plain_path(&c.wiki, &source)?;
    if !source.is_file() {
        let journal = c.state.join("pending-requeue.json");
        let recovering = match fs::read(journal) {
            Ok(bytes) => serde_json::from_slice::<Requeue>(&bytes)?.name == name,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e.into()),
        };
        if !recovering {
            catalog::held(c, Some(name))?;
        }
    }
    let lock = queue_file(c)?;
    match lock.try_lock() {
        Ok(()) => (),
        Err(std::fs::TryLockError::WouldBlock) => {
            bail!("사서가 반영 중입니다. 잠시 뒤 다시 실행하십시오")
        }
        Err(e) => return Err(e.into()),
    }
    service::check(c, false)?;
    ensure!(
        !c.state.join("pending-edit").try_exists()?,
        "사서가 반영 중입니다. 잠시 뒤 다시 실행하십시오"
    );
    if let Some(completed) = finish_requeue(c)?
        && completed["name"] == name
    {
        return Ok(completed);
    }
    let held = catalog::held(c, Some(name))?;
    ensure!(
        !held["reason"]
            .as_str()
            .is_some_and(|r| r.starts_with("외부 수정 · ")),
        "외부 수정 보류는 대기함으로 되돌릴 수 없습니다. 위키 판정으로 반영하십시오"
    );
    let folder = requeue_folder(&held);
    let target = c.wiki.join(folder).join(name);
    let log = c.wiki.join("log.md");
    for path in [&target, &attachments::group(&target), &log] {
        catalog::plain_path(&c.wiki, path)?;
    }
    ensure!(
        !target.try_exists()? && !attachments::group(&target).try_exists()?,
        "대기함에 같은 이름의 메모나 첨부가 있습니다. 그 메모 처리 뒤 다시 실행하십시오"
    );
    ensure!(
        !c.state.join("current/delta.json").try_exists()?
            && !c.state.join("restore-plan.json").try_exists()?,
        "사서가 중단된 회차를 복구 중입니다. 사서 실행 후 다시 시도하십시오"
    );
    let previous_reason = held["reason"].as_str().map(str::to_owned);
    let line = requeue_line(name, previous_reason.as_deref(), folder);
    let log_text = fs::read_to_string(&log).context("log.md 읽기 실패")?;
    let item = Requeue {
        name: name.into(),
        folder: folder.into(),
        time: kst().to_rfc3339(),
        receipt: Some(RequeueReceipt {
            previous_reason,
            attachments: count_attachments(c, &attachments::group(&source))?,
            previous_entries: log_text.lines().filter(|s| *s == line).count(),
        }),
    };
    storage::write_json(&c.state.join("pending-requeue.json"), &item)?;
    finish_requeue(c)?.context("보류 되돌림 일지가 없습니다")
}

pub fn round(
    c: &Config,
    initial: service::Inputs,
    full: bool,
    failures: &mut BTreeMap<String, Value>,
) -> Result<Value> {
    let _queue_lock = queue_lock(c)?;
    let audit = if full {
        Audit::Supplement
    } else {
        Audit::Reuse
    };
    service::check(c, true)?;
    protect::if_enabled(c)?;
    c.usage.borrow_mut().clear();
    c.sent.borrow_mut().clear();
    let mut r = Round {
        model: c.model.clone(),
        ..Default::default()
    };
    storage::resume_restore(c)?;
    if let Some(raw) = finish_edit(c)? {
        r.applied.push(raw);
    }
    finish_requeue(c)?;
    (r.purged, r.purge_failed) = purge_held(c)?;
    if !r.purged.is_empty() || !r.purge_failed.is_empty() {
        metrics::purge(c, r.purged.len(), r.purge_failed.len())?;
    }
    let mut batch = Vec::new();
    if let Some(applied) = storage::interrupted_round(c)? {
        r.applied = applied;
    } else {
        for (path, sig) in initial.iter().take(50) {
            if service::present(service::signature(path))?.as_ref() == Some(sig) {
                batch.push(path.clone());
            }
        }
    }
    if batch.is_empty() && r.applied.is_empty() && !c.state.join("current/delta.json").exists() {
        service::check(c, true)?;
        r.remaining = active_failures(c, failures, &r.failed)?;
        status(c, failures, r.remaining, false, &[], audit)?;
        r.run = storage::snapshots(c)?.last().copied().unwrap_or(0);
        return Ok(serde_json::to_value(r)?);
    }
    let quarantine = quarantine_pending(c, &batch)?;
    r.quarantined = quarantine.iter().map(|(s, _)| s.clone()).collect();
    let mut without_model = quarantine.len();
    for path in batch.iter().filter(|p| p.exists()) {
        if service::stop_requested() {
            break;
        }
        service::check(c, true)?;
        if service::present(service::signature(path))?.as_ref() != Some(&initial[path]) {
            continue;
        }
        let calls = c.sent.borrow().len();
        let completed = r.held.len() + r.applied.len();
        if let Err(e) = process(c, path, &initial[path], &mut r) {
            if c.state.join("pending-edit").exists() {
                return Err(e.context("반영 중단. 쓰기 오류를 해결한 뒤 다시 실행하십시오"));
            }
            let issue = remedy::details(&e, Fix::Run);
            if let Some(reply) = c.trial_reply.as_ref() {
                reply.borrow_mut().invalid_format = remedy::invalid_response(&e);
            }
            r.failed.push(json!({"file":catalog::relative(&c.wiki,path)?,"reason":issue["what"],"fix":issue["fix"]}));
        } else if r.held.len() + r.applied.len() > completed && c.sent.borrow().len() == calls {
            without_model += 1;
        }
    }
    service::check(c, true)?;
    let mut history = Vec::new();
    for (label, items) in [
        ("applied", r.applied.clone()),
        (
            "held",
            r.held
                .iter()
                .map(|v| v["file"].as_str().unwrap().to_owned())
                .collect(),
        ),
        ("quarantined", r.quarantined.clone()),
    ] {
        for file in items {
            history.push(json!({"file":file,"decision":label}));
        }
    }
    for failure in &r.failed {
        eprintln!(
            "반영 실패: {} · {}",
            failure["file"].as_str().unwrap_or_default(),
            failure["reason"].as_str().unwrap_or_default()
        );
        history
            .push(json!({"file":failure["file"],"decision":"failed","reason":failure["reason"]}));
    }
    let committed = storage::seal(c)?;
    metrics::round(c, r.applied.len(), r.held.len(), without_model)?;
    r.remaining = active_failures(c, failures, &r.failed)?;
    status(
        c,
        failures,
        r.remaining,
        initial.len() >= 50,
        &quarantine,
        audit,
    )?;
    r.run = committed.unwrap_or(storage::snapshots(c)?.last().copied().unwrap_or(0));
    if committed.is_none() {
        c.save_usage("run")?;
        fs::create_dir_all(&c.state)?;
        fs::write(
            c.state.join("last-check.json"),
            serde_json::to_vec(
                &json!({"model":r.model,"items":history,"usage":*c.usage.borrow(),"sent":*c.sent.borrow()}),
            )?,
        )?;
        return Ok(serde_json::to_value(r)?);
    }
    fs::create_dir_all(c.state.join("runs"))?;
    fs::write(
        c.state.join(format!("runs/{}.json", r.run)),
        serde_json::to_vec(
            &json!({"run":r.run,"model":r.model,"items":history,"usage":*c.usage.borrow(),"sent":*c.sent.borrow()}),
        )?,
    )?;
    Ok(serde_json::to_value(r)?)
}

#[cfg(test)]
mod title_tests {
    use super::*;

    #[test]
    fn title_problem_names_what_valid_name_refuses() {
        assert_eq!(
            title_problem("결과: 판정 (요약) / 2:1"),
            "쓸 수 없는 글자 `:` `(` `)` `/`"
        );
        assert_eq!(title_problem(&"가".repeat(61)), "180바이트 초과(183바이트)");
        for title in [".숨김", "끝 마침표.", "CON"] {
            assert!(!valid_name(title), "{title}");
            assert_eq!(
                title_problem(title),
                "빈 제목, 앞 마침표, 끝 빈칸·마침표 또는 예약 이름"
            );
        }
    }
}

use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const NO_PROJECT: (&str, &str) = ("no_project", "프로젝트 없음");
pub const RULES: [(&str, &str); 10] = [
    ("external_edit", "외부 수정 보류"),
    NO_PROJECT,
    ("duplicate_hold", "중복 보류"),
    ("broken_link", "끊긴 링크"),
    ("unindexed", "색인 누락"),
    ("large_document", "큰 문서"),
    ("duplicate_title", "같은 제목"),
    ("missing_footer", "꼬리줄 없음"),
    ("external_pile", "외부 메모 문서"),
    ("cleanup_proposal", "정리 제안"),
];

#[derive(Serialize, Ord, PartialOrd, PartialEq, Eq)]
pub struct Finding {
    pub rule: &'static str,
    pub path: String,
    pub paragraph: Option<String>,
    pub evidence: String,
}

pub fn duplicate_targets(reason: &str) -> Vec<(&str, &str)> {
    static TARGET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(p-[a-zA-Z0-9-]+) \((wiki/[^\r\n]+?|\[민감정보가 있는 경로 생략\])\)",
            r"(?:$|, p-[a-zA-Z0-9-]+ \((?:wiki/|\[민감정보가 있는 경로 생략\]))",
        ))
        .unwrap()
    });
    let Some(mut list) = reason.trim_end().strip_prefix("중복 · ") else {
        return vec![];
    };
    let mut targets = Vec::new();
    while let Some(entry) = TARGET.captures(list) {
        let path = entry.get(2).unwrap();
        targets.push((entry.get(1).unwrap().as_str(), path.as_str()));
        let tail = &list[path.end() + 1..];
        if tail.is_empty() {
            return targets;
        }
        list = &tail[2..];
    }
    vec![]
}

pub fn output(
    c: &Config,
    summary: bool,
    rule: Option<&str>,
    limit: Option<usize>,
) -> Result<Value> {
    if let Some(rule) = rule {
        ensure!(
            RULES.iter().any(|(name, _)| *name == rule),
            "지원하지 않는 lint 규칙입니다: {rule}. wiki lint --summary로 규칙 이름을 확인하십시오"
        );
    }
    let found = findings(c)?;
    Ok(shape(c, found, summary, rule, limit))
}

fn shape(
    c: &Config,
    found: Vec<Finding>,
    summary: bool,
    rule: Option<&str>,
    limit: Option<usize>,
) -> Value {
    let mut head = json!({"version":1,"checked":kst().to_rfc3339(),"wiki_dir":c.wiki});
    if summary {
        let mut counts = BTreeMap::<&str, usize>::new();
        for f in &found {
            *counts.entry(f.rule).or_default() += 1;
        }
        head["total"] = json!(found.len());
        head["counts"] = json!(counts);
        return head;
    }
    let mut selected: Vec<Finding> = found
        .into_iter()
        .filter(|f| rule.is_none_or(|r| f.rule == r))
        .collect();
    if rule.is_some() || limit.is_some() {
        head["total"] = json!(selected.len());
    }
    if let Some(n) = limit {
        selected.truncate(n);
    }
    head["findings"] = json!(selected);
    head
}

pub fn findings(c: &Config) -> Result<Vec<Finding>> {
    findings_from(c, &*search::synchronize(c)?)
}

pub fn held_finding(c: &Config, reason: &str) -> Option<(&'static str, String)> {
    let reason = reason.trim_end();
    if let Some(detail) = reason.strip_prefix("외부 수정 · ") {
        return Some(("external_edit", format!("외부 수정 보류 · {detail}")));
    }
    if reason.ends_with("정리 제안") {
        return Some(("cleanup_proposal", "정리 제안 보류".into()));
    }
    let targets = duplicate_targets(reason);
    if targets.is_empty()
        || sensitive(reason).is_some()
        || targets.iter().any(|(_, p)| c.denies_body(p))
    {
        return None;
    }
    Some((
        "duplicate_hold",
        reason.replacen("중복 · ", "중복 보류 · ", 1),
    ))
}

pub fn findings_from(c: &Config, db: &rusqlite::Connection) -> Result<Vec<Finding>> {
    let links = search::document_links(c, db)?;
    let mut result = Vec::new();
    let mut add = |rule, path: &str, id: Option<&str>, evidence: String| {
        result.push(Finding {
            rule,
            path: catalog::display_path(path),
            paragraph: id.map(str::to_owned),
            evidence,
        })
    };
    let mut holders = db.prepare("SELECT record FROM files JOIN paragraphs ON files.id=paragraphs.file WHERE files.path=? AND paragraphs.id != ''")?;
    let mut graph = BTreeMap::<String, Vec<String>>::new();
    let mut resolved = HashMap::<(Option<&Path>, &str), Option<PathBuf>>::new();
    for (name, targets) in &links {
        for link in targets
            .iter()
            .filter(|s| !s.contains(':') && !s.starts_with('#'))
        {
            let key = (
                Path::new(name.as_str()).parent(),
                link.split_once('#').map_or(link.as_str(), |(path, _)| path),
            );
            let target = resolved
                .entry(key)
                .or_insert_with(|| catalog::resolved(c, &c.wiki.join(name), link))
                .clone();
            if let Some(target) = target {
                if let Ok(path) = catalog::relative(&c.wiki, &target)
                    && links.contains_key(&path)
                {
                    graph.entry(name.clone()).or_default().push(path);
                }
            } else if name.starts_with("wiki/") && !c.denies_body(name) {
                let needle = format!("]({link})");
                let source = paragraph::sources(name, &format!("[]({link})")).pop();
                let mut ids = Vec::new();
                let mut in_old = false;
                let mut rows = holders.query([name])?;
                while let Some(row) = rows.next()? {
                    let p: paragraph::Paragraph = serde_json::from_str(&row.get::<_, String>(0)?)?;
                    if !p.body.contains(&needle)
                        && source.as_ref().is_none_or(|s| !p.sources.contains(s))
                    {
                        continue;
                    }
                    if p.status == "current" {
                        ids.push(Some(p.id));
                    } else {
                        in_old = true;
                    }
                }
                if ids.is_empty() {
                    if in_old {
                        continue;
                    }
                    ids.push(None);
                }
                for id in &ids {
                    add(
                        "broken_link",
                        name,
                        id.as_deref(),
                        format!("링크 대상 경로 없음: {link}"),
                    );
                }
            }
        }
    }
    let mut reachable = BTreeSet::new();
    let mut queue = vec!["index.md".to_owned()];
    while let Some(path) = queue.pop() {
        if reachable.insert(path.clone()) {
            queue.extend(graph.remove(&path).unwrap_or_default());
        }
    }
    for path in links
        .keys()
        .filter(|p| {
            p.starts_with("wiki/")
                && !reachable.contains(*p)
                && !c.private_path(Path::new(p.as_str()))
        })
    {
        add("unindexed", path, None, "index.md에서 닿지 않음".into());
    }
    let mut titles = BTreeMap::<String, BTreeSet<String>>::new();
    let mut lengths = BTreeMap::<String, u64>::new();
    let mut stmt=db.prepare("SELECT title, record FROM files JOIN paragraphs ON files.id=paragraphs.file WHERE paragraphs.id != ''")?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let p: paragraph::Paragraph = serde_json::from_str(&row.get::<_, String>(1)?)?;
        if p.status != "current" {
            continue;
        }
        *lengths.entry(p.path.clone()).or_default() += p.counted_chars();
        if c.denies_body(&p.path) {
            continue;
        }
        if let Some(report) = &c.report
            && report::project_of(report, &p.path, p.project.as_deref()).is_none()
        {
            add(
                NO_PROJECT.0,
                &p.path,
                Some(&p.id),
                "프로젝트 표에 없는 문서".into(),
            );
        }
        titles
            .entry(
                row.get::<_, String>(0)?
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase(),
            )
            .or_default()
            .insert(p.path.clone());
        if p.path == c.external_topic {
            add(
                "external_pile",
                &p.path,
                Some(&p.id),
                format!(
                    "외부 메모 문서에 있음, 날짜 {}",
                    p.date.as_deref().unwrap_or("없음")
                ),
            );
        }
        if !p.unmarked
            && !librarian::reference_block(&p.body)
            && (p.date.is_none() || p.sources.is_empty())
        {
            let evidence = match (p.date.is_none(), p.sources.is_empty()) {
                (true, true) => "둘 다 없음",
                (true, false) => "날짜 없음",
                _ => "원자료 없음",
            };
            add("missing_footer", &p.path, Some(&p.id), evidence.into());
        }
    }
    for (path, n) in lengths {
        if n > c.max_topic_chars {
            add(
                "large_document",
                &path,
                None,
                format!("현재 문단 {n}자, 한도 {}자", c.max_topic_chars),
            );
        }
    }
    for paths in titles.values().filter(|p| p.len() > 1) {
        for p in paths {
            add(
                "duplicate_title",
                p,
                None,
                format!(
                    "같은 제목: {}",
                    paths
                        .iter()
                        .filter(|other| *other != p)
                        .map(|s| catalog::display_path(s))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            );
        }
    }
    let held = c.wiki.join("inbox/보류");
    catalog::plain_path(&c.wiki, &held)?;
    if held.is_dir() {
        for entry in fs::read_dir(&held)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file() || path.extension().is_none_or(|e| e != "md") {
                continue;
            }
            let reason = path.with_added_extension("reason");
            if reason.try_exists()? {
                storage::plain(&reason)?;
                let reason_text = fs::read_to_string(&reason)?;
                let rel = catalog::relative(&c.wiki, &path)?;
                if c.denies_body(&rel) || c.denies_body(&catalog::relative(&c.wiki, &reason)?) {
                    continue;
                }
                if let Some((rule, reason)) = held_finding(c, &reason_text) {
                    add(
                        rule,
                        &rel,
                        None,
                        format!(
                            "{reason}, 보류 시각 {}",
                            catalog::held_at(&path)?.to_rfc3339()
                        ),
                    );
                }
            }
        }
    }
    // A hold the user already judged (반영 or 버림) stays in inbox/보류 but is
    // no longer an open finding.
    let judged_rule = |rule: &str| matches!(rule, "external_edit" | "duplicate_hold");
    if result.iter().any(|f| judged_rule(&f.rule)) {
        let state = editor::read(&c.editor.state_file)?;
        result.retain(|f| {
            !judged_rule(&f.rule)
                || !state
                    .held
                    .get(&f.path)
                    .is_some_and(|v| matches!(v["result"].as_str(), Some("반영" | "버림")))
        });
    }
    result.sort();
    Ok(result)
}

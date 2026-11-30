use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value};
use std::collections::HashMap;
use std::fmt::Write;
use std::ops::Range;

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Counts {
    pub open_findings: usize,
    pub user_owed: usize,
    pub changed_today: usize,
}

#[derive(Serialize)]
pub(crate) struct Owed {
    pub target: String,
    pub label: String,
    pub rule: String,
}

pub(crate) struct Hub<'a> {
    pub name: &'a str,
    pub code: &'a str,
    pub start: &'a str,
    pub description: &'a str,
    pub not_doing: &'a [String],
    pub undecided: &'a [String],
    pub outside: &'a [[String; 4]],
    pub docs: &'a [(String, usize)],
    pub scope_docs: &'a [String],
    pub raw: usize,
    pub held: usize,
    pub rules: &'a [(String, usize)],
    pub meetings: &'a [String],
    pub decisions: &'a [String],
    pub owed: &'a [Owed],
    pub status: Option<&'a [String; 3]>,
    pub totals: Counts,
}

pub(crate) struct Task<'a> {
    pub project: &'a str,
    pub status: &'a str,
    pub owner: &'a str,
    pub rule: &'a str,
    pub rule_name: &'a str,
    pub target: &'a str,
    pub key: &'a str,
    pub created: &'a str,
    pub practice: bool,
    pub completed: Option<&'a str>,
    pub archived_by: Option<&'a str>,
    pub evidence: &'a [String],
    pub todos: &'a [String],
    pub reopened: &'a [String],
}

pub(crate) struct Note {
    pub content: Option<String>,
    pub error: Option<(&'static str, &'static str)>,
}

type Fields = Vec<(&'static str, String)>;

fn quote(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

fn eol(s: &str) -> &str {
    if s.lines()
        .next()
        .is_some_and(|line| s[line.len()..].starts_with("\r\n"))
    {
        "\r\n"
    } else {
        "\n"
    }
}

fn lines(s: &str) -> impl Iterator<Item = (Range<usize>, &str)> {
    s.split_inclusive('\n').scan(0, |start, line| {
        let range = *start..*start + line.len();
        *start = range.end;
        Some((range, line.trim_end_matches(['\n', '\r'])))
    })
}

struct Frontmatter<'a> {
    opening: &'a str,
    raw: &'a str,
    closing: &'a str,
    body: &'a str,
    values: Mapping,
}

impl<'a> Frontmatter<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let mut rows = lines(text);
        let (first, delimiter) = rows.next()?;
        if delimiter.trim_start_matches('\u{feff}') != "---" {
            return None;
        }
        let (last, _) = rows.find(|(_, row)| *row == "---")?;
        let raw = &text[first.end..last.start];
        Some(Self {
            opening: &text[first],
            raw,
            closing: &text[last.clone()],
            body: &text[last.end..],
            values: serde_yaml::from_str(raw).ok()?,
        })
    }

    fn updated(&self, fields: &Fields) -> String {
        let nl = eol(self.opening);
        let indent = self
            .raw
            .lines()
            .find(|s| !s.trim().is_empty() && !s.trim_start().starts_with('#'))
            .map_or(0, |s| s.len() - s.trim_start().len());
        let indentation = " ".repeat(indent);
        let starts: Vec<_> = lines(self.raw)
            .filter_map(|(range, line)| {
                let line = line.strip_prefix(&indentation)?;
                if line.is_empty()
                    || line.starts_with([' ', '\t', '#'])
                    || line == "-"
                    || line.starts_with("- ")
                {
                    return None;
                }
                let key = line
                    .match_indices(':')
                    .filter(|(i, _)| line[i + 1..].chars().next().is_none_or(char::is_whitespace))
                    .find_map(|(i, _)| serde_yaml::from_str::<String>(&line[..i]).ok());
                Some((key, range.start))
            })
            .collect();
        let mut edits = Vec::new();
        let mut additions = String::new();
        let mut values = self.values.clone();
        let mut use_mapping = self.raw.trim_start().starts_with('{');
        let mut changed = false;
        for (key, encoded) in fields {
            let new: Value = serde_yaml::from_str(encoded).unwrap();
            if self.values.get(*key) == Some(&new)
                || (*key == "date created" && self.values.contains_key(*key))
            {
                continue;
            }
            changed = true;
            values.insert(Value::String((*key).into()), new);
            let mut row = format!(
                "{indentation}{key}:{}{}",
                if encoded.is_empty() { "" } else { " " },
                encoded
            );
            match starts
                .iter()
                .position(|(field, _)| field.as_deref() == Some(*key))
            {
                Some(index) => {
                    let start = starts[index].1;
                    let limit = starts.get(index + 1).map_or(self.raw.len(), |next| next.1);
                    let chunk = &self.raw[start..limit];
                    let end = lines(chunk)
                        .filter(|(_, line)| {
                            !line.trim().is_empty() && !line.trim_start().starts_with('#')
                        })
                        .last()
                        .map_or(0, |(range, _)| range.end);
                    if let Some(comment) = inline_comment(chunk.lines().next().unwrap_or("")) {
                        row.push(' ');
                        row.push_str(comment);
                    }
                    row.push_str(nl);
                    edits.push((start..start + end, row));
                }
                None if self.values.contains_key(*key) => use_mapping = true,
                None => {
                    additions.push_str(&row);
                    additions.push_str(nl);
                }
            }
        }
        let mut raw = self.raw.to_owned();
        if changed && use_mapping {
            raw = serde_yaml::to_string(&values).unwrap().replace('\n', nl);
        } else {
            edits.sort_by_key(|(range, _)| std::cmp::Reverse(range.start));
            for (range, value) in edits {
                raw.replace_range(range, &value);
            }
            raw.push_str(&additions);
        }
        format!("{}{raw}{}", self.opening, self.closing)
    }
}

fn inline_comment(line: &str) -> Option<&str> {
    for (i, _) in line.match_indices(" #") {
        if let Ok(Value::Mapping(_)) = serde_yaml::from_str(&line[..i]) {
            return Some(&line[i + 1..]);
        }
    }
    None
}

pub(crate) fn status(existing: &str) -> Option<(String, Option<String>)> {
    let header = Frontmatter::parse(existing)?.values;
    let status = header.get("status")?.as_str()?.to_owned();
    let by = header
        .get("archivedBy")
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some((status, by))
}

pub(crate) fn matches_task(existing: &str, key: &str) -> bool {
    Frontmatter::parse(existing)
        .is_some_and(|header| header.values.get("findingKey").and_then(Value::as_str) == Some(key))
}

fn new_header(fields: &Fields) -> String {
    let mut text = String::from("---\n");
    for (key, value) in fields {
        writeln!(
            text,
            "{key}:{}{value}",
            if value.is_empty() || value.starts_with('\n') {
                ""
            } else {
                " "
            }
        )
        .unwrap();
    }
    text.push_str("---\n");
    text
}

fn protected_error(task: bool) -> Note {
    Note {
        content: None,
        error: Some((
            if task {
                "태스크 노트 머리말 읽기 실패"
            } else {
                "허브 머리말 읽기 실패"
            },
            "파일 첫머리의 --- 사이에 올바른 YAML 속성을 복구하십시오",
        )),
    }
}

pub(crate) fn board(dir: &str, hide_days: u64) -> String {
    include_str!("report_board.base")
        .replace("__HIDE_DAYS__", &hide_days.to_string())
        .replace("__DIR__", &quote(dir))
}

fn mermaid_label(s: &str) -> String {
    s.replace('#', "#35;")
        .replace('"', "#quot;")
        .replace('<', "#lt;")
        .replace('>', "#gt;")
        .replace(['\r', '\n'], " ")
}

fn project_map(h: &Hub) -> String {
    let mut text = String::from(
        "%% map:start %%\n**무엇이 어디에 있나**\n```mermaid\nflowchart LR\n\tsubgraph IN[\"볼트 안\"]\n",
    );
    let mut links = String::new();
    fn node(text: &mut String, links: &mut String, id: &str, label: &str) {
        writeln!(text, "\t\t{id}[\"{}\"]", mermaid_label(label)).unwrap();
        if id != "H" {
            writeln!(links, "\tH --> {id}").unwrap();
        }
    }
    node(&mut text, &mut links, "H", h.name);
    for (i, (title, count)) in h.docs.iter().take(20).enumerate() {
        node(
            &mut text,
            &mut links,
            &format!("D{}", i + 1),
            &format!("문서: {title} · 문단 {count}"),
        );
    }
    if h.docs.len() > 20 {
        node(
            &mut text,
            &mut links,
            "D21",
            &format!("문서 그 밖 {}개", h.docs.len() - 20),
        );
    }
    node(&mut text, &mut links, "R", &format!("원자료 {}건", h.raw));
    if h.held > 0 {
        node(
            &mut text,
            &mut links,
            "B",
            &format!("보류 메모 {}건", h.held),
        );
    }
    for (i, (rule, count)) in h.rules.iter().filter(|(_, n)| *n > 0).enumerate() {
        node(
            &mut text,
            &mut links,
            &format!("T{}", i + 1),
            &format!("태스크: {rule} {count}건"),
        );
    }
    text.push_str("\tend\n");
    if !h.outside.is_empty() {
        text.push_str("\tsubgraph OUT[\"볼트 밖\"]\n");
        for (i, [what, place, _, _]) in h.outside.iter().enumerate() {
            node(
                &mut text,
                &mut links,
                &format!("O{}", i + 1),
                &format!("{what}: {place}"),
            );
        }
        text.push_str("\tend\n");
    }
    text.push_str(&links);
    text.push_str("\t%% @key: H\n```\n*위키 문서와 원자료, 보류 메모, 열린 lint 태스크는 리눅스 서버 위키에 있고 볼트 밖의 것은 이 노트가 가리킨다.*\n%% map:end %%\n");
    text
}

fn cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\r', '\n'], " ")
}

fn hub_body(h: &Hub, hide_days: u64, log_hours: u64) -> String {
    let mut body = format!(
        "> [!info] 한 줄\n> {}\n\n## 0. 프로젝트 지도\n> 이 프로젝트가 가리키는 것을 한 장에 그립니다. 태스크, 마감, 볼트 밖 자료가 바뀌면 다시 그립니다. 그리는 규칙은 `AGENTS.md`의 「프로젝트 지도」에 있고, 상태는 아래 보드가 보여 줍니다.\n\n{}",
        h.description,
        project_map(h)
    );
    body.push_str("\n## 1. 지금 상태\n");
    for (i, label) in ["어디까지 왔나", "다음에 할 일", "막힌 것"]
        .iter()
        .enumerate()
    {
        writeln!(
            body,
            "- {label}: {}",
            h.status.map_or("(편집자 미작성)", |s| s[i].as_str())
        )
        .unwrap();
    }
    write!(
        body,
        "\n## 2. 기획\n- 왜 하나: {}\n- 어디까지 하나: 속한 문서 {}개\n",
        h.description,
        h.scope_docs.len()
    )
    .unwrap();
    for title in h.scope_docs {
        writeln!(body, "  - [[{title}]]").unwrap();
    }
    for (label, list) in [
        ("하지 않는 것", h.not_doing),
        ("아직 안 정한 것", h.undecided),
    ] {
        writeln!(
            body,
            "- {label}: {}",
            if list.is_empty() {
                "-".to_owned()
            } else {
                list.join("; ")
            }
        )
        .unwrap();
    }
    let base = include_str!("report_hub.base")
        .trim_end()
        .replace("\r\n", "\n")
        .replace("__HIDE_DAYS__", &hide_days.to_string());
    write!(
        body,
        "\n## 3. 태스크\n```base\n{base}\n```\n\n## 4. 회의록\n"
    )
    .unwrap();
    if h.meetings.is_empty() {
        writeln!(body, "- 최근 {log_hours}시간 바뀐 문단 없음").unwrap();
    }
    for line in h.meetings {
        writeln!(body, "- {line}").unwrap();
    }
    body.push_str("\n## 5. 볼트 밖에 있는 것\n| 무엇 | 어디에 | 지금 상태 | 다시 여는 법 |\n|---|---|---|---|\n");
    for [what, place, state, reopen] in h.outside {
        writeln!(
            body,
            "| {} | {} | {} | {} |",
            cell(what),
            cell(place),
            cell(state),
            cell(reopen)
        )
        .unwrap();
    }
    body.push_str("\n## 6. 결정과 메모\n");
    for item in h.decisions {
        writeln!(body, "- {item}").unwrap();
    }
    for item in h.owed {
        writeln!(body, "- 사용자 몫: {} ({})", item.label, item.target).unwrap();
    }
    if h.owed.is_empty() && h.decisions.is_empty() {
        body.push_str("- 없음\n");
    }
    body
}

const REPORT_START: &str = "%% report:start %%";
const REPORT_END: &str = "%% report:end %%";

pub(crate) fn hub(
    existing: Option<&str>,
    h: &Hub,
    now: &str,
    hide_days: u64,
    log_hours: u64,
) -> Note {
    let mut fields = vec![
        ("type", "project".into()),
        ("base", quote("[[프로젝트.base]]")),
        ("aliases", "[]".into()),
        ("description", quote(h.description)),
        ("status", "inProgress".into()),
        ("code", quote(h.code)),
        ("project", quote(h.name)),
        ("owner", "편집자".into()),
        ("startDate", h.start.into()),
        ("dueDate", String::new()),
        ("workFolder", quote("")),
        ("상태", "진행 중".into()),
        ("시작일", h.start.into()),
        ("영역 · 자원", "[]".into()),
        ("openFindings", h.totals.open_findings.to_string()),
        ("userOwed", h.totals.user_owed.to_string()),
        ("changedToday", h.totals.changed_today.to_string()),
        ("updated", now.into()),
        ("date created", now[..10].into()),
        ("tags", "\n  - project\n  - 위키보고판".into()),
    ];
    let body = hub_body(h, hide_days, log_hours);
    let Some(existing) = existing else {
        return Note {
            content: Some(format!(
                "{}{REPORT_START}\n{body}{REPORT_END}\n\n### 사용자 메모\n-\n",
                new_header(&fields)
            )),
            error: None,
        };
    };
    let Some(header) = Frontmatter::parse(existing) else {
        return protected_error(false);
    };
    fields.retain(|(k, _)| !matches!(*k, "aliases" | "tags" | "영역 · 자원"));
    let mut content = header.updated(&fields);
    let starts: Vec<_> = lines(header.body)
        .filter(|(_, l)| *l == REPORT_START)
        .map(|(r, _)| r.end)
        .collect();
    let ends: Vec<_> = lines(header.body)
        .filter(|(_, l)| *l == REPORT_END)
        .map(|(r, _)| r.start)
        .collect();
    let error = match (&starts[..], &ends[..]) {
        ([start], [end]) if start <= end => {
            content.push_str(&header.body[..*start]);
            content.push_str(&body.replace('\n', eol(header.opening)));
            content.push_str(&header.body[*end..]);
            None
        }
        _ => {
            content.push_str(header.body);
            Some((
                if starts.is_empty() && ends.is_empty() {
                    "허브 코드 구간 없음"
                } else {
                    "허브 코드 구간 표식 깨짐"
                },
                "%% report:start %%와 %% report:end %%를 한 줄씩 되살림, 또는 사용자 글을 옮긴 뒤 허브를 지워 새로 만듦",
            ))
        }
    };
    Note {
        content: Some(content),
        error,
    }
}

fn todo_section(previous: &str, items: &[String], same_day: bool, nl: &str) -> String {
    let mut out = format!("## 할 일{nl}");
    let mut open = HashMap::new();
    for todo in items {
        let line = todo.replace(['\r', '\n'], " ");
        write!(out, "- [ ] {line}{nl}").unwrap();
        *open.entry(line).or_insert(0usize) += 1;
    }
    for line in previous.lines() {
        let item = line
            .strip_prefix("- [ ] ")
            .or_else(|| same_day.then(|| line.strip_prefix("- [x] ")).flatten());
        if let Some(item) = item {
            if let Some(n) = open.get_mut(item).filter(|n| **n > 0) {
                *n -= 1;
            } else {
                write!(out, "- [x] {item}{nl}").unwrap();
            }
        }
    }
    out.push_str(nl);
    out
}

fn record_reopening(body: &mut String, date: &str, nl: &str) {
    let entry = format!("- {date} 다시 나타남");
    let memo = lines(body)
        .find(|(_, l)| *l == "## 메모")
        .map(|(r, _)| r.end);
    if memo.is_none() {
        if !body.ends_with('\n') {
            body.push_str(nl);
        }
        write!(body, "{nl}## 메모{nl}{entry}{nl}").unwrap();
        return;
    }
    let start = memo.unwrap();
    let end = lines(&body[start..])
        .find(|(_, l)| l.starts_with("## "))
        .map_or(body.len(), |(r, _)| start + r.start);
    if !body[start..end].lines().any(|l| l == entry) {
        let gap = if body[..end].ends_with('\n') { "" } else { nl };
        body.insert_str(end, &format!("{gap}{entry}{nl}"));
    }
}

pub(crate) fn task(existing: Option<&str>, t: &Task, day: &str, same_day: bool) -> Note {
    let header = match existing {
        Some(text) => match Frontmatter::parse(text) {
            Some(header) => Some(header),
            None => return protected_error(true),
        },
        None => None,
    };
    let description = match t.evidence.split_first() {
        Some((first, rest)) => {
            let mut text = format!("{}: {}", t.rule_name, first.replace(['\r', '\n'], " "));
            if !rest.is_empty() {
                write!(text, " 외 {}건", rest.len()).unwrap();
            }
            text
        }
        None => header
            .as_ref()
            .and_then(|h| h.values.get("description")?.as_str())
            .unwrap_or(t.rule_name)
            .to_owned(),
    };
    let mut fields = vec![
        ("type", "task".into()),
        ("aliases", "[]".into()),
        ("description", quote(&description)),
        ("project", quote(&format!("[[{}]]", t.project))),
        ("status", t.status.into()),
        ("owner", t.owner.into()),
        ("dueDate", String::new()),
        ("doneWhen", quote("다음 lint에서 이 건이 사라짐")),
        ("wbs", quote("")),
        ("phase", quote("")),
        ("startDate", String::new()),
        ("dependsOn", "[]".into()),
        ("milestone", "false".into()),
        ("date created", t.created.into()),
        ("tags", "\n  - task\n  - 위키보고판".into()),
        ("rule", t.rule.into()),
        ("target", quote(t.target)),
        ("findingKey", quote(t.key)),
        ("findings", t.evidence.len().to_string()),
        ("practice", t.practice.to_string()),
        ("completedDate", t.completed.unwrap_or("").into()),
        ("archivedBy", t.archived_by.unwrap_or("").into()),
    ];
    let Some(header) = header else {
        let mut content = new_header(&fields);
        content.push_str("> [!info] 끝났다고 말할 기준\n> 속성 `doneWhen`에 확인할 수 있는 한 문장으로 적습니다. \"자료 준비\"가 아니라 \"PDF 10쪽을 메일로 보냄\".\n\n");
        content.push_str(&todo_section("", t.todos, false, "\n"));
        content.push_str("## 메모\n-\n");
        for date in t.reopened {
            record_reopening(&mut content, date, "\n");
        }
        return Note {
            content: Some(content),
            error: None,
        };
    };
    fields.retain(|(k, _)| {
        !matches!(
            *k,
            "type" | "aliases" | "tags" | "dependsOn" | "milestone" | "date created"
        )
    });
    let mut content = header.updated(&fields);
    let mut headings = lines(header.body).filter(|(_, l)| *l == "## 할 일");
    let first = headings.next();
    let Some((section, _)) = first.filter(|_| headings.next().is_none()) else {
        content.push_str(header.body);
        return Note {
            content: Some(content),
            error: Some(("태스크 노트 할 일 절 깨짐", "## 할 일 제목 한 줄 되살림")),
        };
    };
    let end = lines(&header.body[section.end..])
        .find(|(_, l)| l.starts_with("## "))
        .map_or(header.body.len(), |(r, _)| section.end + r.start);
    let nl = eol(header.opening);
    let mut body = header.body[..section.start].to_owned();
    body.push_str(&todo_section(
        &header.body[section.end..end],
        t.todos,
        same_day || t.completed == Some(day),
        nl,
    ));
    body.push_str(&header.body[end..]);
    for date in t.reopened {
        record_reopening(&mut body, date, nl);
    }
    content.push_str(&body);
    Note {
        content: Some(content),
        error: None,
    }
}

pub(crate) fn overview(hubs: &[Hub], now: &str, alert: Option<(&[String], usize)>) -> String {
    let totals = hubs.iter().fold(Counts::default(), |mut acc, h| {
        acc.open_findings += h.totals.open_findings;
        acc.user_owed += h.totals.user_owed;
        acc.changed_today += h.totals.changed_today;
        acc
    });
    let mut text = new_header(&vec![
        ("type", "report".into()),
        ("updated", now.into()),
        ("openFindings", totals.open_findings.to_string()),
        ("userOwed", totals.user_owed.to_string()),
        ("changedToday", totals.changed_today.to_string()),
        ("tags", "\n  - 위키보고판".into()),
    ]);
    write!(text, "# 위키 보고판 {}\n\n| 열린 lint | 사용자 몫 | 오늘 바뀐 문단 |\n|---|---|---|\n| {} | {} | {} |\n\n| 프로젝트 | 코드 | 열린 lint | 사용자 몫 | 오늘 바뀐 문단 | 지금 상태 |\n|---|---|---|---|---|---|\n",
        &now[..10], totals.open_findings, totals.user_owed, totals.changed_today).unwrap();
    for h in hubs {
        writeln!(
            text,
            "| [[{}]] | {} | {} | {} | {} | {} |",
            cell(h.name),
            h.code,
            h.totals.open_findings,
            h.totals.user_owed,
            h.totals.changed_today,
            cell(h.status.map_or("(편집자 미작성)", |s| &s[0]))
        )
        .unwrap();
    }
    if let Some((docs, paragraphs)) = alert {
        writeln!(
            text,
            "\n> 프로젝트 표 후보: {} (미분류 문단 {paragraphs}개)",
            docs.join(", ")
        )
        .unwrap();
    }
    text.push_str("\n![[위키 보고판.base#🗂 프로젝트별]]\n\n![[위키 보고판.base#📋 상태 보드]]\n\n![[위키 보고판.base#🙋 사용자 몫]]\n");
    text
}

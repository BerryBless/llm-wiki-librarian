use super::*;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct Paragraph {
    pub id: String,
    pub path: String,
    pub heading: String,
    pub date: Option<String>,
    pub body: String,
    pub sources: Vec<String>,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub status: String,
    pub replaced_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retracted_by: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unmarked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Mark {
    id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    project: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    summary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replaced_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retracted_by: Option<String>,
}

const PREFIX: &str = "<!-- wiki-p ";

pub fn reserved_markup(body: &str) -> bool {
    static RESERVED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)<!--\s*wiki-p\b|\^p-[a-z0-9-]+").unwrap());
    RESERVED.is_match(body)
}

pub fn concealed_markup(body: &str) -> bool {
    static INVISIBLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{Default_Ignorable_Code_Point}]").unwrap());
    static TAG: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"<[A-Za-z][\w:-]*\s+(?:[^"'<>]|"[^"]*"|'[^']*')*/?>"#).unwrap()
    });
    static ATTRIBUTE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"\s+([^\s"'=<>/]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'=<>\x60]+)))?"#)
            .unwrap()
    });
    static HIDDEN_STYLE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)(?:^|;)\s*(?:
            display\s*:\s*none
            | (?:content-visibility|visibility)\s*:\s*(?:hidden|collapse)
            | color\s*:\s*transparent
            | (?:opacity|font-size|width|height)\s*:\s*(?:0+(?:\.0+)?|\.0+)(?:%|px|em|rem|pt)?
            | (?:left|top|text-indent)\s*:\s*-\d{3,}(?:px|em|rem|%)
            | clip-path\s*:\s*inset\(\s*50%\s*\)
        )(?:\s*!\s*important)?\s*(?:;|$)",
        )
        .unwrap()
    });
    if body.contains("<!--") || INVISIBLE.is_match(body) {
        return true;
    }
    TAG.find_iter(body).any(|tag| {
        ATTRIBUTE.captures_iter(tag.as_str()).any(|attr| {
            let name = &attr[1];
            let value = (2..=4)
                .find_map(|i| attr.get(i))
                .map_or("", |v| v.as_str())
                .trim();
            name.eq_ignore_ascii_case("hidden")
                || name.eq_ignore_ascii_case("aria-hidden") && value.eq_ignore_ascii_case("true")
                || name.eq_ignore_ascii_case("type") && value.eq_ignore_ascii_case("hidden")
                || name.eq_ignore_ascii_case("style")
                    && (HIDDEN_STYLE.is_match(value)
                        || value.contains(['\\', '&'])
                        || value.contains("/*"))
        })
    })
}
fn marker(mark: &Mark) -> String {
    format!(
        "{PREFIX}{} -->",
        serde_json::to_string(mark).expect("문자열 속성")
    )
}

fn valid_id(s: &str) -> bool {
    s.strip_prefix("p-").is_some_and(|tail| {
        !tail.is_empty() && tail.bytes().all(|b| b == b'-' || b.is_ascii_alphanumeric())
    })
}

fn headings_as_bold(body: &str) -> String {
    let mut text = body.to_owned();
    for (start, title) in catalog::sections(body).into_iter().rev() {
        let line = body[start..].lines().next().unwrap_or_default().trim_end();
        text.replace_range(start..start + line.len(), &format!("**{title}**"));
    }
    text
}

pub struct NewMark<'a> {
    pub id: &'a str,
    pub project: Option<&'a str>,
    pub summary: Option<&'a str>,
}

pub fn render(
    mark: NewMark<'_>,
    date: &str,
    origin: &str,
    editor: Option<&str>,
    body: &str,
    source: &str,
    path: &str,
) -> Result<String> {
    let NewMark {
        id,
        project,
        summary,
    } = mark;
    let body = headings_as_bold(body);
    let anchor = format!("^{id}");
    ensure!(valid_id(id), "문단 번호 형식 오류");
    let mark = marker(&Mark {
        id: id.into(),
        project: project.map(str::to_owned),
        summary: summary.is_some(),
        ..Default::default()
    });
    let up = "../".repeat(path.matches('/').count());
    let label = match (origin, editor) {
        ("external", _) => " · 외부 AI, 미검증".to_owned(),
        (_, Some(rule)) => {
            let name = crate::lint::RULES
                .iter()
                .find(|(r, _)| *r == rule)
                .map_or(rule, |(_, label)| label);
            format!(" · 편집자 · {name}")
        }
        _ => String::new(),
    };
    let note = summary
        .map(|s| format!("\n충돌 요약 · {s}"))
        .unwrap_or_default();
    Ok(format!(
        "{mark}\n{body}{note}\n{date}{label} · [원자료]({up}{}) {anchor}",
        catalog::encoded(source)
    ))
}

struct Located {
    p: Paragraph,
    range: Range<usize>,
    mark_end: Option<usize>,
    summary: bool,
}

static DATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b\d{4}-\d{2}-\d{2}\b").unwrap());
pub fn sources(path: &str, text: &str) -> Vec<String> {
    let mut links = Vec::new();
    for m in catalog::LINKS.captures_iter(text) {
        let Ok(dest) = percent_encoding::percent_decode_str(m[1].split('#').next().unwrap_or(""))
            .decode_utf8()
        else {
            continue;
        };
        if dest.contains([':', '\\']) || dest.starts_with('/') {
            continue;
        }
        let mut parts: Vec<_> = path.split('/').collect();
        parts.pop();
        let mut valid = true;
        for s in dest.split('/') {
            match s {
                "" | "." => (),
                ".." => {
                    if parts.pop().is_none() {
                        valid = false;
                        break;
                    }
                }
                s => parts.push(s),
            }
        }
        let link = parts.join("/");
        if valid && link.starts_with("raw/") && !links.contains(&link) {
            links.push(link)
        }
    }
    links
}

impl Paragraph {
    pub fn counted_chars(&self) -> u64 {
        if self.unmarked && self.body.lines().all(|line| self.source_item(line)) {
            0
        } else {
            self.body.chars().count() as u64
        }
    }

    fn source_item(&self, line: &str) -> bool {
        line.trim_end().strip_prefix("- ").is_some_and(|item| {
            catalog::LINKS
                .find(item)
                .is_some_and(|link| link.range() == (0..item.len()))
                && !sources(&self.path, item).is_empty()
        })
    }
}

fn located(path: &str, text: &str) -> Vec<Located> {
    let mut result = Vec::new();
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in text.split_inclusive('\n') {
        lines.push((offset, line.trim_end_matches(['\r', '\n'])));
        offset += line.len();
    }
    let mut i = 0;
    if lines.first().is_some_and(|(_, s)| *s == "---")
        && let Some(end) = lines[1..].iter().position(|(_, s)| *s == "---")
    {
        i = end + 2
    }
    let mut heading = "";
    let mut counts = BTreeMap::new();
    while i < lines.len() {
        let (start, line) = lines[i];
        if line.trim().is_empty() {
            i += 1;
            continue;
        }
        let depth = line.bytes().take_while(|b| *b == b'#').count();
        if (1..=6).contains(&depth)
            && let Some(h) = line[depth..].strip_prefix(' ')
        {
            heading = if depth == 1 { "" } else { h.trim() };
            i += 1;
            continue;
        }
        let mut mark = None;
        let mut mark_end = None;
        let mut end = i + 1;
        let mut footer = None;
        if let Some(m) = line
            .strip_prefix(PREFIX)
            .and_then(|s| s.strip_suffix(" -->"))
            .and_then(|s| serde_json::from_str::<Mark>(s).ok())
            .filter(|m| valid_id(&m.id))
        {
            let anchor = format!("^{}", m.id);
            let inline_anchor = format!(" {anchor}");
            if let Some(n) = lines[i + 1..]
                .iter()
                .take_while(|(_, l)| !l.starts_with(PREFIX))
                .position(|(_, l)| l.trim_end() == anchor || l.trim_end().ends_with(&inline_anchor))
            {
                end = i + 2 + n;
                footer = Some(end - 1);
            }
            mark = Some(m);
            mark_end = Some(start + line.len());
        }
        if footer.is_none() {
            let mut fence = line.trim_start().starts_with("~~~")
                || line.trim_start().starts_with("\x60\x60\x60");
            while end < lines.len() {
                let l = lines[end].1;
                if !fence
                    && (l.trim().is_empty()
                        || l.starts_with(PREFIX)
                        || l.starts_with('#') && l.trim_start_matches('#').starts_with(' '))
                {
                    break;
                }
                if l.trim_start().starts_with("~~~") || l.trim_start().starts_with("\x60\x60\x60") {
                    fence = !fence
                }
                end += 1;
            }
        }
        let last = lines[end - 1];
        let range = start..last.0 + last.1.len();
        let full = if mark.is_some() {
            text[(start + line.len())..range.end].trim_start_matches(['\r', '\n'])
        } else {
            &text[range.clone()]
        };
        let detail = footer.map(|n| lines[n].1).unwrap_or(full);
        let body = if let Some(n) = footer {
            let begin = lines[i + 1].0;
            text[begin..lines[n].0].trim_end_matches(['\r', '\n'])
        } else {
            full
        };
        let summary = mark.as_ref().is_some_and(|m| m.summary);
        let (body, conflict) = match body.rsplit_once("\n충돌 요약 · ") {
            Some((original, conflict)) if summary => (original, Some(conflict.to_owned())),
            _ => (body, None),
        };
        let src = sources(
            path,
            if footer.is_some() && detail.contains("[원자료](") {
                detail
            } else {
                body
            },
        );
        let date = DATE
            .find(detail)
            .or_else(|| DATE.find(body))
            .or_else(|| src.first().and_then(|s| DATE.find(s)))
            .map(|m| m.as_str().into());
        let external = detail.contains("외부 AI") && detail.contains("미검증")
            || body.starts_with("외부 AI 대화에서 옴, 미검증.");
        let (id, replaced_by, retracted_by, project) = match mark {
            Some(m) => (m.id, m.replaced_by, m.retracted_by, m.project),
            None => {
                let key = format!("{path}\0{heading}\0{body}");
                let count = counts.entry(key.clone()).or_insert(0usize);
                let digest = Sha256::digest(format!("{key}\0{count}").as_bytes());
                *count += 1;
                (format!("p-{:x}", digest)[..26].to_owned(), None, None, None)
            }
        };
        result.push(Located {
            range,
            mark_end,
            summary,
            p: Paragraph {
                id,
                project,
                path: path.into(),
                heading: heading.into(),
                date,
                body: body.into(),
                sources: src,
                origin: if external { "external" } else { "internal" }.into(),
                status: if retracted_by.is_some() {
                    "retracted"
                } else if replaced_by.is_some() {
                    "superseded"
                } else {
                    "current"
                }
                .into(),
                replaced_by,
                retracted_by,
                unmarked: mark_end.is_none(),
                conflict,
            },
        });
        i = end;
    }
    result
}

pub fn parse(path: &str, text: &str) -> Vec<Paragraph> {
    located(path, text).into_iter().map(|l| l.p).collect()
}
pub fn newline(text: &str) -> &'static str {
    if text
        .split_once('\n')
        .is_some_and(|(first, _)| first.ends_with('\r'))
    {
        "\r\n"
    } else {
        "\n"
    }
}
pub fn without(path: &str, text: &str, hidden: &BTreeSet<String>) -> String {
    let mut kept = text.to_owned();
    for l in located(path, text)
        .into_iter()
        .rev()
        .filter(|l| hidden.contains(&l.p.id))
    {
        let rest = &text[l.range.end..];
        let gap = rest.len() - rest.trim_start_matches(['\r', '\n']).len();
        kept.replace_range(l.range.start..l.range.end + gap, "");
    }
    kept
}
pub fn end_offset(text: &str, path: &str, id: &str) -> Result<usize> {
    located(path, text)
        .into_iter()
        .find(|l| l.p.id == id)
        .map(|l| l.range.end)
        .context("대상 문단의 위치를 찾을 수 없습니다")
}
pub fn supersede(text: &str, path: &str, ids: &[String], replacement: &str) -> Result<String> {
    ensure!(valid_id(replacement), "새 문단 번호 오류");
    remark(text, path, ids, |l| {
        if l.p.replaced_by.as_deref() == Some(replacement) {
            return Ok(None);
        }
        ensure!(
            l.p.retracted_by.is_none(),
            "철회된 문단은 대체할 수 없습니다. 새 메모로 올리십시오"
        );
        ensure!(
            l.p.replaced_by.is_none(),
            "이미 대체된 문단입니다: {}",
            l.p.id
        );
        Ok(Some(Mark {
            id: l.p.id.clone(),
            summary: l.summary,
            replaced_by: Some(replacement.into()),
            project: l.p.project.clone(),
            retracted_by: None,
        }))
    })
}

pub fn retract(text: &str, path: &str, ids: &[String], raw: &str) -> Result<String> {
    static RAW: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\Araw/\d{4}-\d{2}-\d{2}/[^/<>]+\.md\z").unwrap());
    ensure!(RAW.is_match(raw), "철회 원자료 경로 오류");
    remark(text, path, ids, |l| {
        if l.p.retracted_by.as_deref() == Some(raw) {
            return Ok(None);
        }
        ensure!(
            l.p.replaced_by.is_none(),
            "이미 대체된 문단입니다: {}",
            l.p.id
        );
        if let Some(by) = &l.p.retracted_by {
            bail!("이미 철회된 문단입니다: {} (retracted_by: {by})", l.p.id);
        }
        Ok(Some(Mark {
            id: l.p.id.clone(),
            summary: l.summary,
            replaced_by: None,
            retracted_by: Some(raw.into()),
            project: l.p.project.clone(),
        }))
    })
}

fn remark(
    text: &str,
    path: &str,
    ids: &[String],
    mark: impl Fn(&Located) -> Result<Option<Mark>>,
) -> Result<String> {
    let mut next = text.to_owned();
    let locations = located(path, text);
    for id in ids {
        ensure!(
            locations.iter().filter(|l| l.p.id == *id).count() == 1,
            "대상 문단이 없거나 번호가 겹칩니다: {id}"
        );
    }
    for l in locations
        .into_iter()
        .rev()
        .filter(|l| ids.contains(&l.p.id))
    {
        let Some(m) = mark(&l)? else {
            continue;
        };
        let mark = marker(&m);
        if let Some(e) = l.mark_end {
            next.replace_range(l.range.start..e, &mark)
        } else {
            let nl = newline(text);
            next.insert_str(l.range.end, &format!("{nl}^{}", l.p.id));
            next.insert_str(l.range.start, &format!("{mark}{nl}"));
        }
    }
    Ok(next)
}

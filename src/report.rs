use super::*;
use settings::{check_keys, number, string, table};
use std::collections::BTreeSet;
use toml_edit::TableLike;

#[derive(Clone)]
pub struct Report {
    pub dir: PathBuf,
    pub state_file: PathBuf,
    pub unclassified_alert: usize,
    pub done_hide_days: usize,
    pub log_hours: usize,
    pub unclassified: Unclassified,
    pub projects: Vec<Project>,
}

#[derive(Clone)]
pub struct Unclassified {
    pub name: String,
    pub code: String,
}

#[derive(Clone)]
pub struct Project {
    pub name: String,
    pub code: String,
    pub description: String,
    pub start: String,
    pub docs: Vec<String>,
    pub not_doing: Vec<String>,
    pub undecided: Vec<String>,
    pub outside: Vec<Outside>,
}

#[derive(Clone)]
pub struct Outside {
    pub what: String,
    pub r#where: String,
    pub state: String,
    pub reopen: String,
}

fn covers(entry: &str, path: &str) -> bool {
    entry == path || entry.ends_with('/') && path.starts_with(entry)
}

pub fn project_of<'a>(report: &'a Report, path: &str, mark: Option<&str>) -> Option<&'a Project> {
    report
        .projects
        .iter()
        .find(|p| Some(p.code.as_str()) == mark)
        .or_else(|| {
            report
                .projects
                .iter()
                .flat_map(|p| {
                    p.docs
                        .iter()
                        .filter(|entry| covers(entry, path))
                        .map(move |entry| (entry.len(), p))
                })
                .max_by_key(|(len, _)| *len)
                .map(|(_, p)| p)
        })
}

pub fn named<'a>(report: &'a Report, name: &str) -> Option<&'a Project> {
    report.projects.iter().find(|project| project.name == name)
}

impl Report {
    pub fn project_names(&self) -> String {
        self.projects
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

pub fn memo_project_name(value: &str) -> Result<&str> {
    let name = value.trim();
    ensure!(!name.is_empty(), "프로젝트 이름이 비어 있음");
    ensure!(
        name.chars().count() <= 100,
        "프로젝트 이름이 너무 김(100자 이하)"
    );
    ensure!(
        !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')),
        "프로젝트 이름은 한 줄"
    );
    ensure!(filename_component(name), "프로젝트 이름에 쓸 수 없는 글자");
    Ok(name)
}

fn tables<'a>(parent: &'a dyn TableLike, key: &str) -> Result<Vec<&'a dyn TableLike>> {
    let Some(item) = parent.get(key) else {
        return Ok(vec![]);
    };
    if let Some(array) = item.as_array_of_tables() {
        return Ok(array.iter().map(|t| t as &dyn TableLike).collect());
    }
    item.as_array()
        .with_context(|| format!("{key}에는 표 배열을 적으십시오"))?
        .iter()
        .map(|v| {
            v.as_inline_table()
                .map(|t| t as &dyn TableLike)
                .with_context(|| format!("{key}에는 표를 적으십시오"))
        })
        .collect()
}

fn required(t: &dyn TableLike, key: &str) -> Result<String> {
    string(Some(t), key)?.with_context(|| format!("report.projects의 {key}가 필요합니다"))
}

fn strings(t: &dyn TableLike, key: &str) -> Result<Option<Vec<String>>> {
    t.get(key)
        .map(|v| {
            v.as_array()
                .with_context(|| format!("{key}에는 문자열 배열을 적으십시오"))?
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .with_context(|| format!("{key}에는 문자열을 적으십시오"))
                })
                .collect()
        })
        .transpose()
}

fn project(t: &dyn TableLike) -> Result<Project> {
    check_keys(
        t,
        "report.projects",
        &[
            "name",
            "code",
            "description",
            "start",
            "docs",
            "not_doing",
            "undecided",
            "outside",
        ],
    )?;
    let description = required(t, "description")?;
    ensure!(
        !description.trim().is_empty() && !description.contains(['\n', '\r']),
        "프로젝트 description에 한 줄 설명을 적으십시오"
    );
    let start = required(t, "start")?;
    ensure!(
        chrono::NaiveDate::parse_from_str(&start, "%Y-%m-%d")
            .is_ok_and(|date| date.to_string() == start && start.len() == 10),
        "프로젝트 시작 날짜는 YYYY-MM-DD로 적으십시오: {start}"
    );
    let outside = tables(t, "outside")?
        .into_iter()
        .map(|item| {
            check_keys(
                item,
                "report.projects.outside",
                &["what", "where", "state", "reopen"],
            )?;
            Ok(Outside {
                what: required(item, "what")?,
                r#where: required(item, "where")?,
                state: required(item, "state")?,
                reopen: required(item, "reopen")?,
            })
        })
        .collect::<Result<_>>()?;
    Ok(Project {
        name: required(t, "name")?,
        code: required(t, "code")?,
        description,
        start,
        outside,
        docs: strings(t, "docs")?.context("report.projects.docs 배열이 필요합니다")?,
        not_doing: strings(t, "not_doing")?.unwrap_or_default(),
        undecided: strings(t, "undecided")?.unwrap_or_default(),
    })
}

pub fn read(doc: &DocumentMut, c: &Config) -> Result<Option<Report>> {
    let Some(t) = table(
        doc.as_table(),
        "report",
        &[
            "dir",
            "state_file",
            "unclassified_alert",
            "done_hide_days",
            "log_hours",
            "unclassified",
            "projects",
        ],
    )?
    else {
        return Ok(None);
    };
    let dir = string(Some(t), "dir")?.unwrap_or_else(|| "1 PARA/프로젝트/위키 보고판".into());
    ensure!(
        dir.split(['/', '\\']).all(filename_component),
        "report.dir에는 .. 없는 vault_root 기준 상대 경로를 적으십시오"
    );
    let dir = PathBuf::from(dir.replace('\\', "/"));
    let board = c.vault_root.join(&dir);
    catalog::plain_path(&c.vault_root, &board)?;
    let board = migration::location(&board)?;
    ensure!(
        !board.starts_with(&c.wiki) && !c.wiki.starts_with(&board),
        "보고판 폴더는 위키 밖이며 위키를 포함하지 않는 위치여야 합니다. report.dir를 고치십시오"
    );
    let state_file = string(Some(t), "state_file")?
        .map(PathBuf::from)
        .unwrap_or_else(|| c.editor.state_file.with_file_name("report.json"));
    let state_file = if let Ok(rest) = state_file.strip_prefix("~") {
        PathBuf::from(
            env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .context("홈 폴더 누락")?,
        )
        .join(rest)
    } else {
        state_file
    };
    let state_file = migration::location(&state_file)?;
    #[cfg(windows)]
    let same_path = |left: &Path, right: &Path| {
        let folded = |path: &Path| path.to_string_lossy().replace('/', "\\").to_lowercase();
        folded(left) == folded(right)
    };
    #[cfg(not(windows))]
    let same_path = |left: &Path, right: &Path| left == right;
    ensure!(
        !state_file.starts_with(&c.wiki) && !same_path(&state_file, &c.editor.state_file),
        "report.state_file은 위키 밖에 편집자 상태와 다른 파일로 지정하십시오"
    );
    ensure!(
        !state_file.ancestors().any(|path| same_path(path, &board)),
        "report.state_file은 보고판 폴더 밖의 파일로 지정하십시오"
    );
    let u = table(t, "unclassified", &["name", "code"])?;
    let unclassified = Unclassified {
        name: string(u, "name")?.unwrap_or_else(|| "미분류".into()),
        code: string(u, "code")?.unwrap_or_else(|| "ETC".into()),
    };
    let projects = tables(t, "projects")?
        .into_iter()
        .map(project)
        .collect::<Result<Vec<_>>>()?;
    let mut names = BTreeSet::new();
    let mut codes = BTreeSet::new();
    for (name, code) in std::iter::once((&unclassified.name, &unclassified.code))
        .chain(projects.iter().map(|p| (&p.name, &p.code)))
    {
        ensure!(
            filename_component(name),
            "프로젝트 이름 형식 오류: {name}. 파일명으로 쓸 수 있는 이름을 적으십시오"
        );
        ensure!(
            (2..=6).contains(&code.len()) && code.bytes().all(|b| b.is_ascii_uppercase()),
            "프로젝트 코드 형식 오류: {code}. 영문 대문자 2~6자를 적으십시오"
        );
        ensure!(
            names.insert(name.to_lowercase()) && codes.insert(code),
            "프로젝트 이름·코드는 하나씩 지정하십시오: {name} ({code})"
        );
    }
    let mut entries: Vec<(String, &str)> = Vec::new();
    for p in &projects {
        for entry in &p.docs {
            ensure!(
                entry.starts_with("wiki/")
                    && (entry.ends_with('/') || entry.ends_with(".md"))
                    && entry
                        .strip_suffix('/')
                        .unwrap_or(entry)
                        .split('/')
                        .all(filename_component),
                "문서 경로 형식 오류: {entry}. wiki/ 아래 문서.md 또는 폴더/를 지정하십시오"
            );
            ensure!(
                !c.denies_body(entry) && !c.denies_body(entry.trim_end_matches('/')),
                "보호 문서는 프로젝트 표에 넣지 마십시오: {entry}"
            );
            let folded = entry.to_lowercase();
            ensure!(
                !entries.iter().any(|(prior, code)| *code != p.code
                    && (covers(prior, &folded) || covers(&folded, prior))),
                "문서는 프로젝트 하나에만 지정하십시오: {entry}"
            );
            entries.push((folded, &p.code));
        }
    }
    Ok(Some(Report {
        dir,
        state_file,
        unclassified,
        projects,
        unclassified_alert: number(Some(t), "unclassified_alert", 1)?.unwrap_or(10),
        done_hide_days: number(Some(t), "done_hide_days", 0)?.unwrap_or(14),
        log_hours: number(Some(t), "log_hours", 1)?.unwrap_or(24),
    }))
}

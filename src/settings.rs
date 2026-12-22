use super::*;
use std::collections::BTreeMap;
use toml_edit::TableLike;

#[derive(Default, Serialize, Deserialize)]
pub struct Counts {
    pub rules: BTreeMap<String, usize>,
    pub retracted_paragraphs: usize,
}

pub(super) fn table<'a>(
    parent: &'a dyn TableLike,
    key: &str,
    keys: &[&str],
) -> Result<Option<&'a dyn TableLike>> {
    let Some(item) = parent.get(key) else {
        return Ok(None);
    };
    let t = item
        .as_table_like()
        .with_context(|| format!("{key}에는 표가 필요합니다"))?;
    check_keys(t, key, keys)?;
    Ok(Some(t))
}

pub(super) fn check_keys(t: &dyn TableLike, key: &str, keys: &[&str]) -> Result<()> {
    for (field, _) in t.iter() {
        ensure!(
            keys.contains(&field),
            "{key}.{field}은 지원하지 않습니다. docs/config.md의 칸 이름을 확인하십시오"
        );
    }
    Ok(())
}

pub(super) fn string(t: Option<&dyn TableLike>, key: &str) -> Result<Option<String>> {
    t.and_then(|t| t.get(key))
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .with_context(|| format!("{key}에는 문자열이 필요합니다"))
        })
        .transpose()
}

pub(super) fn number(t: Option<&dyn TableLike>, key: &str, min: usize) -> Result<Option<usize>> {
    t.and_then(|t| t.get(key))
        .map(|v| {
            v.as_integer()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n >= min)
                .with_context(|| format!("{key}에는 {min} 이상의 정수를 적으십시오"))
        })
        .transpose()
}

fn boolean(t: Option<&dyn TableLike>, key: &str, default: bool) -> Result<bool> {
    Ok(t.and_then(|t| t.get(key))
        .map(|v| {
            v.as_bool()
                .with_context(|| format!("{key}에는 true 또는 false를 적으십시오"))
        })
        .transpose()?
        .unwrap_or(default))
}

#[derive(Clone)]
pub struct Editor {
    pub notice_dir: PathBuf,
    pub rules: BTreeMap<String, (bool, Option<usize>)>,
    pub state_file: PathBuf,
    pub dry_run: bool,
    pub max_retracts: usize,
}

pub fn editor(doc: &DocumentMut, wiki: &Path) -> Result<Editor> {
    let e = table(
        doc.as_table(),
        "editor",
        &[
            "dry_run",
            "state_file",
            "notice_dir",
            "max_retracts_per_day",
            "rules",
        ],
    )?;
    let defaults = [
        ("broken_link", Some(10)),
        ("large_document", Some(2)),
        ("duplicate_title", Some(5)),
        ("duplicate_hold", Some(5)),
        ("missing_footer", Some(10)),
        ("external_pile", Some(10)),
        ("cleanup_proposal", None),
        ("stale_state", Some(20)),
        ("contradiction", Some(5)),
    ];
    let mut rules = BTreeMap::new();
    let r = e
        .and_then(|t| t.get("rules"))
        .map(|v| {
            v.as_table_like()
                .context("editor.rules에는 규칙별 표를 적으십시오")
        })
        .transpose()?;
    if let Some(r) = r {
        for (name, _) in r.iter() {
            ensure!(
                name != "no_project",
                "editor.rules.no_project를 지우십시오. 미분류 문단은 프로젝트 표에서 고칩니다"
            );
            ensure!(
                name != "unindexed",
                "editor.rules.unindexed를 지우십시오. 색인 누락은 사서가 처리합니다"
            );
            ensure!(
                defaults.iter().any(|(k, _)| *k == name),
                "editor.rules.{name}은 지원하지 않는 규칙입니다. docs/config.md에서 이름을 확인하십시오"
            );
        }
    }
    for (name, limit) in defaults {
        let t = r
            .map(|r| table(r, name, &["enabled", "per_day"]))
            .transpose()?
            .flatten();
        rules.insert(
            name.into(),
            (
                boolean(t, "enabled", name != "large_document")?,
                number(t, "per_day", 1)?.or(limit),
            ),
        );
    }
    let notice = string(e, "notice_dir")?.unwrap_or_else(|| "1 PARA/노트".into());
    ensure!(
        !notice.is_empty() && notice.split(['/', '\\']).all(valid_name),
        "editor.notice_dir에는 .. 없는 볼트 기준 상대 경로를 적으십시오"
    );
    let home =
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).context("홈 폴더 누락")?;
    let state_file = string(e, "state_file")?
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(&home).join(".local/state/wiki-editor/state.json"));
    let state_file = if let Ok(rest) = state_file.strip_prefix("~") {
        PathBuf::from(home).join(rest)
    } else {
        state_file
    };
    let state_file = migration::location(&state_file)?;
    ensure!(
        !state_file.starts_with(wiki),
        "editor.state_file은 위키 밖에 두십시오. 편집자 상태는 동기화 대상이 아닙니다"
    );
    Ok(Editor {
        notice_dir: notice.into(),
        rules,
        state_file,
        dry_run: boolean(e, "dry_run", true)?,
        max_retracts: number(e, "max_retracts_per_day", 0)?.unwrap_or(10),
    })
}

pub fn validate(doc: &DocumentMut) -> Result<Option<(String, String)>> {
    for (key, _) in doc.iter() {
        ensure!(
            matches!(
                key,
                "wiki_dir"
                    | "state_dir"
                    | "vault_root"
                    | "model"
                    | "librarians"
                    | "limits"
                    | "backup"
                    | "trial"
                    | "ask"
                    | "update"
                    | "editor"
                    | "report"
                    | "store"
            ),
            "지원하지 않는 설정 {key}입니다. docs/config.md의 칸 이름을 확인하십시오"
        );
    }
    let update = table(
        doc.as_table(),
        "update",
        &["bin_dir", "repo", "syncthing_folder"],
    )?;
    if let Some(folder) = string(update, "syncthing_folder")? {
        ensure!(
            !folder.trim().is_empty(),
            "update.syncthing_folder에 받기만 공유의 ID를 지정하십시오"
        );
    }
    table(doc.as_table(), "backup", &["remote"])?;
    table(doc.as_table(), "trial", &["min_pass_rate"])?;
    table(doc.as_table(), "store", &store::KEYS)?;
    if let Some(dir) = string(update, "bin_dir")? {
        ensure!(
            !dir.trim().is_empty(),
            "update.bin_dir에 설치 폴더를 지정하십시오"
        );
    }
    if let Some(repo) = string(update, "repo")? {
        ensure!(
            repo.split('/').count() == 2
                && repo.split('/').all(|p| !p.is_empty()
                    && p != "."
                    && p != ".."
                    && p.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))),
            "update.repo에는 소유자/저장소 형식의 이름을 적으십시오"
        );
    }
    let a = table(doc.as_table(), "ask", &["remote", "remote_wiki"])?;
    match (string(a, "remote")?, string(a, "remote_wiki")?) {
        (None, None) => Ok(None),
        (Some(host), Some(path)) => {
            ensure!(
                !host.is_empty()
                    && !host.starts_with('-')
                    && !host
                        .chars()
                        .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '\'' | '"')),
                "ask.remote에 올바른 SSH 대상 이름을 적으십시오. 빈 값, 선행 -, 공백과 따옴표는 허용하지 않습니다"
            );
            ensure!(
                path.starts_with('/'),
                "ask.remote_wiki에 /로 시작하는 원격 실행 파일 절대 경로를 적으십시오"
            );
            Ok(Some((host, path)))
        }
        _ => bail!(
            "원격 묻기에는 ask.remote와 ask.remote_wiki가 함께 필요합니다. 두 칸을 지정하거나 지우십시오"
        ),
    }
}

pub fn forward(host: &str, path: &str, cmd: &Cmd) -> Result<()> {
    let limit_text;
    let mut args = vec![path];
    match cmd {
        Cmd::Ask {
            to,
            history,
            answer,
            limit,
            question,
        } => {
            args.push("ask");
            if let Some(to) = to {
                args.extend(["--to", to]);
            }
            if *history {
                args.push("--history");
            }
            if *answer {
                args.push("--answer");
            }
            limit_text = limit.to_string();
            args.extend(["--limit", &limit_text, "--", question]);
        }
        Cmd::References { limit } => {
            limit_text = limit.to_string();
            args.extend(["references", "--limit", &limit_text]);
        }
        Cmd::Held { name } => {
            args.push("held");
            if let Some(name) = name {
                args.extend(["--", name]);
            }
        }
        Cmd::Requeue { name } => args.extend(["requeue", "--", name]),
        Cmd::EditorRecord {
            rule,
            paragraph,
            held,
            result,
            note,
        } => {
            args.extend([
                "editor-record",
                "--rule",
                rule,
                "--result",
                result,
                "--note",
                note,
            ]);
            if let Some(id) = paragraph {
                args.extend(["--paragraph", id]);
            }
            if let Some(name) = held {
                args.extend(["--held", name]);
            }
        }
        Cmd::EditorReport {
            status_json,
            status_file,
            dry_run,
        } => {
            ensure!(
                status_file.is_none(),
                "원격에서는 --status-file을 읽을 수 없습니다. --status-json을 사용하십시오"
            );
            args.push("editor-report");
            if let Some(status) = status_json {
                args.extend(["--status-json", status]);
            }
            if *dry_run {
                args.push("--dry-run");
            }
        }
        _ => return Ok(()),
    }
    let command = args
        .iter()
        .map(|s| format!("'{}'", s.replace('\'', "'\"'\"'")))
        .collect::<Vec<_>>()
        .join(" ");
    let output = std::process::Command::new("ssh")
        .args(["-o", "BatchMode=yes", host, &command])
        .output()
        .context("ssh 실행 실패: ssh 설치와 ask.remote를 확인하십시오")?;
    io::stdout().write_all(&output.stdout)?;
    let code = output.status.code().unwrap_or(1);
    if code == 255 {
        eprintln!(
            "묻기 서버 {host} 연결 실패 (255): {}. ask.remote, SSH 설정·키와 네트워크를 확인하십시오",
            String::from_utf8_lossy(&output.stderr)
                .lines()
                .next()
                .unwrap_or("SSH 연결 오류")
        );
    } else {
        io::stderr().write_all(&output.stderr)?;
    }
    std::process::exit(code)
}

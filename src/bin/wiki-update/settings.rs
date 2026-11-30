use crate::platform::{Host, Platform};
use anyhow::{Context, Result, bail, ensure};
use regex::Regex;
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use toml_edit::{DocumentMut, TableLike};

const UPDATE_KEYS: [&str; 3] = ["repo", "bin_dir", "syncthing_folder"];
const DEFAULT_REPO: &str = "BerryBless/llm-wiki-librarian";

pub struct Limits {
    pub private_folder: String,
    pub never_send: Vec<String>,
}

pub struct Settings {
    pub state_dir: PathBuf,
    pub bin_dir: PathBuf,
    pub repo: String,
    pub syncthing_folder: Option<String>,
    pub wiki: PathBuf,
    pub backup: PathBuf,
    document: Option<DocumentMut>,
}

fn home() -> Result<PathBuf> {
    env::home_dir()
        .context("사용자 홈 폴더를 찾지 못했습니다. HOME 또는 USERPROFILE을 확인하십시오")
}

fn expand_user(text: &str) -> Result<PathBuf> {
    let rest = text.strip_prefix('~');
    match rest {
        Some("") => home(),
        Some(r) if r.starts_with('/') || r.starts_with('\\') => Ok(home()?.join(&r[1..])),
        _ => Ok(PathBuf::from(text)),
    }
}

fn read_document(path: &Path) -> Result<Option<DocumentMut>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(e).with_context(|| {
                format!(
                    "설정 파일 {}을 읽지 못했습니다. 파일 권한과 UTF-8 인코딩을 확인하십시오",
                    path.display()
                )
            });
        }
    };
    match text.parse::<DocumentMut>() {
        Ok(doc) => Ok(Some(doc)),
        Err(e) => {
            let line = e
                .span()
                .map_or(0, |span| text[..span.start].matches('\n').count() + 1);
            bail!(
                "설정 파일 {}의 TOML 형식이 틀렸습니다({line}번 줄). 그 줄을 고친 뒤 다시 실행하십시오.",
                path.display()
            )
        }
    }
}

fn update_table(doc: &DocumentMut) -> Result<Option<&dyn TableLike>> {
    let Some(item) = doc.get("update") else {
        return Ok(None);
    };
    let table = item
        .as_table_like()
        .context("[update]에는 bin_dir, repo, syncthing_folder만 지정하십시오.")?;
    ensure!(
        table.iter().all(|(k, _)| UPDATE_KEYS.contains(&k)),
        "[update]에는 bin_dir, repo, syncthing_folder만 지정하십시오."
    );
    Ok(Some(table))
}

fn text<'a>(table: Option<&'a dyn TableLike>, key: &str, message: &str) -> Result<Option<&'a str>> {
    match table.and_then(|t| t.get(key)) {
        None => Ok(None),
        Some(item) => item.as_str().map(Some).context(message.to_owned()),
    }
}

impl Settings {
    pub fn load() -> Result<Settings> {
        let config = Host::config_base()?
            .join("wiki-librarian")
            .join("config.toml");
        let state_dir = Host::state_dir()?;
        let document = read_document(&config)?;
        let update = match &document {
            Some(doc) => update_table(doc)?,
            None => None,
        };
        let folder_message = "update.syncthing_folder에 받기만 공유의 ID를 지정하십시오.";
        let syncthing_folder = text(update, "syncthing_folder", folder_message)?;
        ensure!(
            syncthing_folder.is_none_or(|f| !f.trim().is_empty()),
            folder_message
        );
        let bin_message = "update.bin_dir에는 절대 경로를 지정하십시오.";
        let bin_dir = match text(update, "bin_dir", bin_message)? {
            Some(dir) => expand_user(dir)?,
            None => home()?.join(".local").join("bin"),
        };
        ensure!(bin_dir.is_absolute(), bin_message);
        let repo_message = "update.repo에는 소유자/저장소 이름이 필요합니다.";
        let repo = text(update, "repo", repo_message)?
            .unwrap_or(DEFAULT_REPO)
            .to_owned();
        ensure!(
            Regex::new(r"^[\w.-]+/[\w.-]+$")
                .expect("fixed pattern")
                .is_match(&repo),
            repo_message
        );
        Ok(Settings {
            wiki: bin_dir.join(Host::NAME),
            backup: bin_dir.join(Host::OLD),
            syncthing_folder: syncthing_folder.map(str::to_owned),
            state_dir,
            bin_dir,
            repo,
            document,
        })
    }

    pub fn has_config(&self) -> bool {
        self.document.is_some()
    }

    pub fn wiki_dir(&self) -> Result<Option<PathBuf>> {
        let Some(doc) = &self.document else {
            return Ok(None);
        };
        match doc.get("wiki_dir").and_then(|i| i.as_str()) {
            Some(dir) if !dir.is_empty() => Ok(Some(PathBuf::from(dir))),
            _ => bail!("설정의 wiki_dir 경로를 확인하십시오."),
        }
    }

    pub fn limits(&self) -> Result<Limits> {
        let table = match self.document.as_ref().and_then(|d| d.get("limits")) {
            None => None,
            Some(item) => Some(
                item.as_table_like()
                    .context("설정의 [limits]에는 표가 필요합니다")?,
            ),
        };
        let private_folder = text(
            table,
            "private_folder",
            "limits.private_folder에는 문자열이 필요합니다",
        )?
        .unwrap_or("")
        .to_owned();
        let never_send = match table.and_then(|t| t.get("never_send")) {
            None => Vec::new(),
            Some(item) => item
                .as_array()
                .and_then(|a| a.iter().map(|v| v.as_str().map(str::to_owned)).collect())
                .context("limits.never_send에는 문자열 목록이 필요합니다")?,
        };
        Ok(Limits {
            private_folder,
            never_send,
        })
    }
}

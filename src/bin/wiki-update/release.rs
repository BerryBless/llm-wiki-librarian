use crate::child::{self, Output};
use crate::fsx::{Scratch, file_sha256};
use crate::platform::{Host, Platform};
use crate::settings::Settings;
use crate::state::{Event, State};
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use std::fs;
use std::path::PathBuf;
use std::sync::LazyLock;

pub const SUMS: &str = "SHA256SUMS";
pub static TAG: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^main-[0-9]{8}-[0-9]{4}-[0-9a-f]{7}$").expect("fixed pattern"));

#[derive(Clone, Copy, PartialEq)]
pub enum Verdict {
    RecoveryRequired,
    IgnoredRelease,
    Blocked,
    Current,
    Available,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RecoveryRequired => "recovery_required",
            Self::IgnoredRelease => "ignored_release",
            Self::Blocked => "blocked",
            Self::Current => "current",
            Self::Available => "available",
        }
    }
}

pub struct Decision {
    pub verdict: Verdict,
    pub tag: String,
}

impl Decision {
    pub fn fill(&self, event: &mut Event) {
        event.set("result", self.verdict.as_str());
        event.set("tag", self.tag.as_str());
    }
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

#[derive(Deserialize)]
struct Release {
    #[serde(rename = "tagName")]
    tag_name: String,
    assets: Vec<Asset>,
}

pub fn decide(settings: &Settings, state: &State) -> Result<Decision> {
    if let Some(pending) = &state.pending {
        return Ok(Decision {
            verdict: Verdict::RecoveryRequired,
            tag: pending.tag.clone(),
        });
    }
    let mut args = vec!["release", "view"];
    if let Some(pin) = &state.pin {
        args.push(pin);
    }
    args.extend(["--repo", &settings.repo, "--json", "tagName,assets"]);
    let remedy = "배포 정보를 읽지 못했습니다. gh 로그인과 배포 이름을 확인하십시오.";
    let text = child::run("gh", &args, child::TIMEOUT, Output::Capture, remedy)?;
    let release: Release = serde_json::from_str(&text)
        .with_context(|| format!("{remedy} 원인: gh 출력에 tagName과 assets가 없음"))?;
    let tag = release.tag_name;
    let verdict = if !TAG.is_match(&tag) {
        Verdict::IgnoredRelease
    } else if state.failed.contains(&tag) {
        Verdict::Blocked
    } else if state.installed.as_ref() == Some(&tag) && settings.wiki.is_file() {
        Verdict::Current
    } else if ![Host::ASSET, SUMS]
        .iter()
        .all(|n| release.assets.iter().any(|a| a.name == *n))
    {
        bail!("배포 파일이 부족합니다. 실행 파일과 SHA256SUMS를 확인하십시오.");
    } else {
        Verdict::Available
    };
    Ok(Decision { verdict, tag })
}

pub enum Download {
    Verified(PathBuf),
    Mismatch,
}

pub fn download(settings: &Settings, tag: &str, scratch: &Scratch) -> Result<Download> {
    let dir = scratch.path();
    let dir_text = dir.to_string_lossy();
    let args = [
        "release",
        "download",
        tag,
        "--repo",
        &settings.repo,
        "--pattern",
        Host::ASSET,
        "--pattern",
        SUMS,
        "--dir",
        &dir_text,
    ];
    child::run(
        "gh",
        &args,
        child::TIMEOUT,
        Output::Discard,
        "내려받지 못했습니다. gh 로그인과 네트워크를 확인하십시오.",
    )?;
    let binary = dir.join(Host::ASSET);
    let sums = fs::read_to_string(dir.join(SUMS))
        .context("내려받은 SHA256SUMS를 읽지 못했습니다. 배포 파일을 확인하십시오")?;
    let line = Regex::new(&format!(
        r"(?m)^([a-fA-F0-9]{{64}}) [ *]{}\r?$",
        regex::escape(Host::ASSET)
    ))
    .expect("escaped asset name");
    let matches: Vec<&str> = line
        .captures_iter(&sums)
        .map(|c| c.get(1).expect("group").as_str())
        .collect();
    let digest = file_sha256(&binary)?;
    if matches.len() != 1 || matches[0].to_lowercase() != digest {
        return Ok(Download::Mismatch);
    }
    Ok(Download::Verified(binary))
}

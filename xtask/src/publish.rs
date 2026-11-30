use crate::compile::ASSETS;
use crate::{Verdict, instruction, repository};
use anyhow::{Result, ensure};
use chrono::Utc;
use regex::Regex;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::env;
use std::fs::{self, File};
use std::io;
use std::path::Path;
use std::process::Command;

const REPOSITORY_URL: &str =
    r"^(?:https://github\.com/|ssh://git@github\.com/|git@github\.com:)([\w.-]+/[\w.-]+)$";

#[derive(Serialize)]
pub struct Release {
    dry_run: bool,
    command: Vec<String>,
    #[serde(rename = "SHA256SUMS")]
    sums: String,
}

impl Verdict for Release {}

fn git(args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repository())
        .output()?;
    ensure!(
        output.status.success(),
        "git {} 실패: {}",
        args.join(" "),
        output.status
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

fn github_repository(origin: &str) -> Result<String> {
    let origin = origin.strip_suffix(".git").unwrap_or(origin);
    Regex::new(REPOSITORY_URL)?
        .captures(origin)
        .map(|captures| captures[1].to_owned())
        .ok_or_else(|| instruction("origin에 GitHub HTTPS 또는 SSH 저장소 주소를 지정하십시오."))
}

fn sha256(path: &Path) -> Result<String> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    Ok(format!("{:x}", digest.finalize()))
}

pub fn run(directory: &Path, dry_run: bool) -> Result<Release> {
    let repo = github_repository(&git(&["remote", "get-url", "origin"])?)?;
    if !dry_run && env::var("BRANCH_NAME").as_deref() != Ok("main") {
        return Err(instruction(
            "main에서만 배포합니다. 명령 확인은 --dry-run을 사용하십시오.",
        ));
    }
    let commit = git(&["rev-parse", "--verify", "HEAD^{commit}"])?;
    let tag = format!(
        "main-{}-{}",
        Utc::now().format("%Y%m%d-%H%M"),
        &commit[..7.min(commit.len())]
    );
    let mut sums = String::new();
    for asset in ASSETS {
        sums.push_str(&format!("{}  {asset}\n", sha256(&directory.join(asset))?));
    }
    let mut command: Vec<String> = ["gh", "release", "create", &tag]
        .into_iter()
        .chain(ASSETS)
        .map(str::to_owned)
        .collect();
    command.extend(
        [
            "SHA256SUMS",
            "--repo",
            &repo,
            "--target",
            &commit,
            "--latest",
            "--title",
            &tag,
            "--notes",
            &format!("자격 시험 통과 · {commit}"),
        ]
        .map(str::to_owned),
    );
    if !dry_run {
        fs::write(directory.join("SHA256SUMS"), &sums)?;
        let status = Command::new(&command[0])
            .args(&command[1..])
            .current_dir(directory)
            .stdout(io::stderr())
            .status()?;
        ensure!(status.success(), "gh release create 실패: {status}");
    }
    Ok(Release {
        dry_run,
        command,
        sums,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_must_be_a_github_repository() {
        for origin in [
            "https://github.com/owner/repo.git",
            "ssh://git@github.com/owner/repo",
            "git@github.com:owner/repo.git",
        ] {
            assert_eq!(github_repository(origin).unwrap(), "owner/repo");
        }
        for origin in [
            "https://gitlab.com/owner/repo",
            "https://github.com/owner/repo/extra",
            "file:///srv/repo.git",
        ] {
            assert_eq!(
                github_repository(origin).unwrap_err().to_string(),
                "origin에 GitHub HTTPS 또는 SSH 저장소 주소를 지정하십시오."
            );
        }
    }
}

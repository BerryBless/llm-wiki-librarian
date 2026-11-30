use crate::child::{self, Output};
use crate::fsx::Scratch;
use crate::platform::{BackupOutcome, Host, Platform, ServiceState, UNIT};
use crate::release::{self, Download, Verdict};
use crate::settings::Settings;
use crate::state::{Event, Pending, State};
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::io;

pub fn probe(settings: &Settings, checks: &mut Event, service: ServiceState) -> Result<()> {
    child::run(
        &settings.wiki,
        &["--help"],
        child::TIMEOUT,
        Output::Discard,
        "도움말 실행에 실패했습니다. 배포 실행 파일을 확인하십시오.",
    )?;
    checks.set("help", "ok");
    let wiki_dir = settings.wiki_dir()?;
    if settings.has_config() {
        checks.set("config", "toml_ok");
    }
    if wiki_dir.as_ref().is_some_and(|d| d.is_dir()) {
        child::run(
            &settings.wiki,
            &["ask", "사서 갱신 점검", "--limit", "1"],
            child::TIMEOUT,
            Output::Discard,
            "검색 점검에 실패했습니다. 사서 설정과 위키를 확인하십시오.",
        )?;
        checks.set("ask", "ok");
    }
    Host::probe(checks, service, wiki_dir.as_deref())
}

pub fn recover(settings: &Settings, state: &mut State) -> Result<&'static str> {
    let pending = state
        .pending
        .clone()
        .context("복구할 교체 기록이 없습니다")?;
    if pending.had_binary {
        Host::restore(&settings.backup, &settings.wiki)?;
        if let Some(service) = &pending.service {
            Host::manager(&["reset-failed", service], Output::Discard)?;
            Host::manager(&["restart", service], Output::Discard)?;
            Host::manager(&["is-active", "--quiet", service], Output::Discard)?;
        }
    } else {
        if let Some(service) = &pending.service {
            Host::manager(&["stop", service], Output::Discard)?;
        }
        match fs::remove_file(&settings.wiki) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                return Err(e).context(
                    "첫 설치 파일을 지우지 못했습니다. 실행 중인 wiki를 닫고 다시 실행하십시오",
                );
            }
            _ => {}
        }
    }
    if !state.failed.contains(&pending.tag) {
        state.failed.push(pending.tag.clone());
    }
    state.pending = None;
    state.previous = if pending.had_binary {
        state.installed.clone()
    } else {
        None
    };
    state.save(&settings.state_dir)?;
    Ok(if pending.had_binary {
        "rolled_back"
    } else {
        "removed_first_install"
    })
}

pub fn update(settings: &Settings, state: &mut State, event: &mut Event) -> Result<()> {
    let decision = release::decide(settings, state)?;
    decision.fill(event);
    match decision.verdict {
        Verdict::RecoveryRequired => {
            let outcome = recover(settings, state)?;
            event.set("result", outcome);
            return Ok(());
        }
        Verdict::Available => {}
        _ => return Ok(()),
    }
    let tag = decision.tag;
    let service = Host::service_state(UNIT)?;
    fs::create_dir_all(&settings.bin_dir).with_context(|| {
        format!(
            "{}를 만들지 못했습니다. 쓰기 권한을 확인하십시오",
            settings.bin_dir.display()
        )
    })?;
    if let BackupOutcome::Busy = Host::free_backup(&settings.backup)? {
        state.block(&tag);
        state.save(&settings.state_dir)?;
        event.set("result", "previous_binary_busy");
        event.set(
            "reason",
            "이전 실행 파일이 잠겨 있습니다. 잠금을 푼 뒤 retry로 실패 기록을 해제하십시오.",
        );
        return Ok(());
    }
    let scratch = Scratch::new(&settings.bin_dir)?;
    let binary = match release::download(settings, &tag, &scratch)? {
        Download::Verified(path) => path,
        Download::Mismatch => {
            state.block(&tag);
            state.save(&settings.state_dir)?;
            bail!("SHA256 불일치입니다. 배포 파일과 SHA256SUMS를 다시 확인하십시오.");
        }
    };
    let had_binary = settings.wiki.exists();
    if had_binary {
        Host::keep_backup(&settings.wiki, &settings.backup, &scratch)?;
    }
    state.pending = Some(Pending {
        tag: tag.clone(),
        had_binary,
        service: (service == ServiceState::Started).then(|| UNIT.to_owned()),
    });
    state.save(&settings.state_dir)?;
    let mut checks = Event::default();
    let swapped = Host::install(&binary, &settings.wiki, &settings.backup)
        .and_then(|()| probe(settings, &mut checks, service));
    event.set("checks", checks);
    if let Err(e) = swapped {
        let outcome = recover(settings, state)?;
        event.set("recovery", outcome);
        return Err(anyhow!("{e:#}"));
    }
    state.previous = if had_binary {
        state.installed.clone()
    } else {
        None
    };
    state.installed = Some(tag);
    state.pending = None;
    state.save(&settings.state_dir)?;
    event.set("result", "updated");
    Ok(())
}

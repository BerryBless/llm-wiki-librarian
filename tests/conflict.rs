use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::{env, fs};

struct FakeModel {
    addr: String,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl FakeModel {
    fn start(
        reply: impl Fn(&Value) -> Value + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let reply = Arc::new(reply);
        let handle = thread::spawn(move || {
            while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => serve_one(stream, &*reply),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            addr,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for FakeModel {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve_one(mut stream: TcpStream, reply: &(dyn Fn(&Value) -> Value + Send + Sync)) {
    stream.set_nonblocking(false).unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let n = stream.read(&mut chunk).unwrap();
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]);
    let content_len = headers
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = stream.read(&mut chunk).unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let req: Value = serde_json::from_slice(&buf[header_end..header_end + content_len]).unwrap();
    let content = &req["messages"][0]["content"];
    let raw = content
        .as_str()
        .or_else(|| content[0]["text"].as_str())
        .unwrap();
    let data: Value = serde_json::from_str(raw).unwrap();
    let verdict = reply(&data);
    let body = json!({
        "content": [{"type": "text", "text": verdict.to_string()}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 50, "output_tokens": 10},
    })
    .to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
}

struct Vault {
    root: PathBuf,
    wiki: PathBuf,
    _model: FakeModel,
}

impl Vault {
    fn new(name: &str, reply: impl Fn(&Value) -> Value + Send + Sync + 'static) -> Self {
        let model = FakeModel::start(reply);
        let root = env::temp_dir().join(format!("wiki-conflict-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        let wiki = root.join("vault");
        let state = root.join("state");
        let out = Command::new(env!("CARGO_BIN_EXE_wiki"))
            .args([
                "init",
                "--wiki-dir",
                wiki.to_str().unwrap(),
                "--state-dir",
                state.to_str().unwrap(),
            ])
            .envs(Self::env_for(&root))
            .current_dir(&root)
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let cfg = root.join("wiki-librarian/config.toml");
        let mut text = fs::read_to_string(&cfg).unwrap();
        text.push_str(&format!(
            "\n[model]\napi=\"anthropic\"\nmodel=\"fake\"\nkey_env=\"WIKI_FAKE_KEY\"\nendpoint=\"{}\"\n",
            model.addr
        ));
        fs::write(&cfg, text).unwrap();
        Self {
            root,
            wiki,
            _model: model,
        }
    }

    fn env_for(root: &std::path::Path) -> Vec<(&'static str, std::ffi::OsString)> {
        ["APPDATA", "XDG_CONFIG_HOME", "TMP", "TEMP", "TMPDIR"]
            .into_iter()
            .map(|k| (k, root.as_os_str().to_owned()))
            .chain([
                ("WIKI_FAKE_KEY", std::ffi::OsString::from("fake-key")),
                ("COMPUTERNAME", std::ffi::OsString::from("test-host")),
                ("HOSTNAME", std::ffi::OsString::from("test-host")),
            ])
            .collect()
    }

    fn run(&self, args: &[&str]) -> Value {
        let out = Command::new(env!("CARGO_BIN_EXE_wiki"))
            .args(args)
            .envs(Self::env_for(&self.root))
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn write_memo(
        &self,
        folder: &str,
        file: &str,
        title: &str,
        host: &str,
        replaces: &[&str],
        body: &str,
    ) {
        let origin = if folder == "inbox/외부" {
            "external"
        } else {
            "internal"
        };
        let dir = self.wiki.join(folder);
        fs::create_dir_all(&dir).unwrap();
        let replaces_yaml = if replaces.is_empty() {
            "[]".to_owned()
        } else {
            format!(
                "[{}]",
                replaces
                    .iter()
                    .map(|id| format!("\"{id}\""))
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let text = format!(
            "---\n제목: {title}\n날짜: 2026-12-22T12:00:00+09:00\n호스트: {host}\n근거: 시험 확인\n출처 구분: {origin}\n대체: {replaces_yaml}\n---\n{body}\n"
        );
        fs::write(dir.join(file), text).unwrap();
    }
}

impl Drop for Vault {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn conflict_coexists_with_target_ids_and_keeps_both_searchable() {
    let long_summary = format!("{}이다.", "가".repeat(397));
    assert_eq!(long_summary.chars().count(), 400);
    let summary_for_model = long_summary.clone();
    let vault = Vault::new("coexist", move |data| {
        if data["title"] == "냉각수 변경" {
            json!({
                "decision": "conflict",
                "related": ["1"],
                "summary": summary_for_model,
            })
        } else {
            json!({"decision": "new", "related": []})
        }
    });
    fs::write(
        vault.wiki.join("raw/init.md"),
        "알파 계통 냉각수 허용 압력은 17기압이다.",
    )
    .unwrap();
    fs::write(
        vault.wiki.join("wiki/냉각수.md"),
        "# 냉각수\n\n## 측정\n\n<!-- wiki-p {\"id\":\"p-oldalpha\"} -->\n알파 계통 냉각수 허용 압력은 17기압이다.\n2026-12-01 · [원자료](../raw/init.md) ^p-oldalpha\n\n## 기타\n\n참고 메모.\n",
    )
    .unwrap();
    vault.write_memo(
        "inbox",
        "update.md",
        "냉각수 변경",
        "alice",
        &[],
        "알파 계통 냉각수 허용 압력은 29기압이다.",
    );

    let round = vault.run(&["run"]);
    assert_eq!(round["applied"].as_array().unwrap().len(), 1, "{round}");

    let asked = vault.run(&["ask", "알파 계통 냉각수 허용 압력", "--limit", "5"]);
    let paragraphs = asked["paragraphs"].as_array().unwrap();

    let old = paragraphs.iter().find(|p| p["id"] == "p-oldalpha").unwrap();
    assert_eq!(old["status"], "current");
    assert!(old["replaced_by"].is_null());

    let new = paragraphs
        .iter()
        .find(|p| p["conflict"].is_string())
        .unwrap();
    assert_eq!(new["status"], "current");
    assert_eq!(new["heading"], "측정");
    assert_eq!(new["path"], "wiki/냉각수.md");
    assert_eq!(
        new["conflict"],
        json!(format!("{long_summary} (대상: p-oldalpha)"))
    );
    let topic = fs::read_to_string(vault.wiki.join("wiki/냉각수.md")).unwrap();
    assert!(topic.contains("## 기타\n\n참고 메모."), "{topic}");
}

#[test]
fn conflict_with_multiple_targets_leaves_all_current_and_lists_all_ids() {
    let vault = Vault::new("multi", |data| {
        if data["title"] == "복수 충돌" {
            let ids: Vec<String> = data["paragraphs"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["id"].as_str().unwrap().to_owned())
                .collect();
            assert_eq!(ids.len(), 2, "{data}");
            json!({
                "decision": "conflict",
                "related": ids,
                "summary": "기존 기록들과 허용 값이 다르다.",
            })
        } else {
            json!({"decision": "new", "related": []})
        }
    });
    fs::write(vault.wiki.join("raw/a.md"), "a").unwrap();
    fs::write(vault.wiki.join("raw/b.md"), "b").unwrap();
    fs::write(
        vault.wiki.join("wiki/규격.md"),
        "# 규격\n\n## 값\n\n<!-- wiki-p {\"id\":\"p-multi-a\"} -->\n제타 모듈 한도는 10이다.\n2026-12-01 · [원자료](../raw/a.md) ^p-multi-a\n\n<!-- wiki-p {\"id\":\"p-multi-b\"} -->\n제타 모듈 기준은 20이다.\n2026-12-02 · [원자료](../raw/b.md) ^p-multi-b\n",
    )
    .unwrap();
    vault.write_memo(
        "inbox",
        "multi.md",
        "복수 충돌",
        "alice",
        &[],
        "제타 모듈 한도와 기준은 30이다.",
    );

    let round = vault.run(&["run"]);
    assert_eq!(round["applied"].as_array().unwrap().len(), 1, "{round}");

    let asked = vault.run(&["ask", "제타 모듈", "--limit", "5"]);
    let paragraphs = asked["paragraphs"].as_array().unwrap();
    assert_eq!(paragraphs.len(), 3, "{asked}");

    for id in ["p-multi-a", "p-multi-b"] {
        let p = paragraphs.iter().find(|p| p["id"] == id).unwrap();
        assert_eq!(p["status"], "current");
        assert!(p["replaced_by"].is_null());
    }
    let new = paragraphs
        .iter()
        .find(|p| p["conflict"].is_string())
        .unwrap();
    let conflict = new["conflict"].as_str().unwrap();
    assert!(conflict.contains("p-multi-a"), "{conflict}");
    assert!(conflict.contains("p-multi-b"), "{conflict}");
}

#[test]
fn conflict_keeps_external_and_missing_source_holds() {
    let vault = Vault::new("holds", |data| {
        json!({
            "decision": "conflict",
            "related": [data["paragraphs"][0]["id"]],
            "summary": "기존 기록과 다르다.",
        })
    });
    fs::write(vault.wiki.join("raw/ok.md"), "ok").unwrap();
    fs::write(
        vault.wiki.join("wiki/근거없음.md"),
        "# 근거없음\n\n## 기록\n\n<!-- wiki-p {\"id\":\"p-nosrc\"} -->\n시그마 상태는 정상이다.\n2026-12-01 ^p-nosrc\n",
    )
    .unwrap();
    fs::write(
        vault.wiki.join("wiki/근거있음.md"),
        "# 근거있음\n\n## 기록\n\n<!-- wiki-p {\"id\":\"p-hassrc\"} -->\n오메가 상태는 정상이다.\n2026-12-01 · [원자료](../raw/ok.md) ^p-hassrc\n",
    )
    .unwrap();
    vault.write_memo(
        "inbox/외부",
        "ext.md",
        "외부 충돌",
        "claude.ai",
        &[],
        "오메가 상태는 중지다.",
    );
    vault.write_memo(
        "inbox",
        "nosrc.md",
        "무근거 충돌",
        "alice",
        &[],
        "시그마 상태는 중지다.",
    );

    let round = vault.run(&["run"]);
    let held = round["held"].as_array().unwrap();
    assert_eq!(held.len(), 2, "{round}");
    let ext = held
        .iter()
        .find(|h| h["file"] == "inbox/보류/ext.md")
        .unwrap();
    assert_eq!(ext["reason"], "정리 제안");
    let nosrc = held
        .iter()
        .find(|h| h["file"] == "inbox/보류/nosrc.md")
        .unwrap();
    assert!(
        nosrc["reason"]
            .as_str()
            .unwrap()
            .starts_with("충돌 근거 확인 필요 · wiki/근거없음.md (p-nosrc)"),
        "{nosrc}"
    );
}

#[test]
fn conflict_leaves_foreign_paragraph_current_and_explicit_replaces_checks_owner() {
    let vault = Vault::new("ownership", |data| {
        if data["command_only"] == true {
            json!({"decision": "new", "related": []})
        } else if data["title"] == "남의 글 충돌" {
            json!({
                "decision": "conflict",
                "related": ["1"],
                "summary": "기존 기록과 색상이 다르다.",
            })
        } else {
            json!({"decision": "new", "related": []})
        }
    });
    vault.write_memo(
        "inbox",
        "a1.md",
        "패널 색상",
        "alice",
        &[],
        "베타 패널 색상은 회색이다.",
    );
    vault.write_memo(
        "inbox",
        "b1.md",
        "밥 설정",
        "bob",
        &[],
        "감마 설정 시간은 10초다.",
    );
    let round1 = vault.run(&["run"]);
    assert_eq!(round1["applied"].as_array().unwrap().len(), 2, "{round1}");

    let beta_id = vault.run(&["ask", "베타 패널 색상"])["paragraphs"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let gamma_id = vault.run(&["ask", "감마 설정 시간"])["paragraphs"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    vault.write_memo(
        "inbox",
        "b-conflict.md",
        "남의 글 충돌",
        "bob",
        &[],
        "베타 패널 색상은 남색이다.",
    );
    vault.write_memo(
        "inbox",
        "b-self-replace.md",
        "밥 설정 정정",
        "bob",
        &[&gamma_id],
        "감마 설정 시간은 30초다.",
    );
    vault.write_memo(
        "inbox",
        "b-foreign-replace.md",
        "남의 글 대체",
        "bob",
        &[&beta_id],
        "베타 패널 색상은 노랑이다.",
    );
    let round2 = vault.run(&["run"]);
    assert_eq!(round2["applied"].as_array().unwrap().len(), 2, "{round2}");
    assert_eq!(round2["held"].as_array().unwrap().len(), 1, "{round2}");
    assert!(
        round2["held"][0]["reason"]
            .as_str()
            .unwrap()
            .starts_with("다른 사람이 올린 문단은 철회·대체할 수 없습니다"),
        "{round2}"
    );

    let beta = vault.run(&["ask", "베타 패널 색상", "--limit", "5"]);
    let beta_paragraphs = beta["paragraphs"].as_array().unwrap();
    assert_eq!(beta_paragraphs.len(), 2, "{beta}");
    let beta_old = beta_paragraphs.iter().find(|p| p["id"] == beta_id).unwrap();
    assert_eq!(beta_old["status"], "current");
    assert!(beta_old["replaced_by"].is_null());

    let gamma_old = vault.run(&["ask", &gamma_id, "--history"])["paragraphs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == gamma_id)
        .unwrap()
        .clone();
    assert_eq!(gamma_old["status"], "superseded");
    assert!(gamma_old["replaced_by"].is_string());
}

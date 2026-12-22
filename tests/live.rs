use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::time::{Duration, SystemTime};
use std::{env, fs};

struct Server {
    root: PathBuf,
    wiki: PathBuf,
    state: PathBuf,
    url: String,
    child: Child,
    _log: BufReader<ChildStderr>,
}

fn post(url: &str, token: &str, session: Option<&str>, message: &Value) -> (u16, String, String) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let mut request = agent
        .post(url)
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .header("Accept", "application/json, text/event-stream");
    if let Some(session) = session {
        request = request.header("Mcp-Session-Id", session);
    }
    let mut response = request.send(message.to_string()).unwrap();
    let session = response
        .headers()
        .get("mcp-session-id")
        .map(|v| v.to_str().unwrap().to_owned())
        .unwrap_or_default();
    let status = response.status().as_u16();
    (
        status,
        session,
        response.body_mut().read_to_string().unwrap(),
    )
}

fn hello() -> Value {
    json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
        "protocolVersion":"2025-03-26","capabilities":{},
        "clientInfo":{"name":"live-test","version":"1"}
    }})
}

fn aged(path: &Path) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(60))
        .unwrap();
}

impl Server {
    fn command(root: &Path) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wiki"));
        command
            .envs(
                ["APPDATA", "XDG_CONFIG_HOME", "TMP", "TEMP", "TMPDIR"]
                    .map(|k| (k, root.as_os_str())),
            )
            .env("COMPUTERNAME", "test-host")
            .env("HOSTNAME", "test-host")
            .current_dir(root);
        command
    }

    fn start(name: &str) -> Self {
        let root = env::temp_dir().join(format!("wiki-live-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(&root).unwrap();
        let (wiki, state) = (root.join("vault"), root.join("state"));
        let init = Self::command(&root)
            .args(["init", "--wiki-dir"])
            .arg(&wiki)
            .arg("--state-dir")
            .arg(&state)
            .output()
            .unwrap();
        assert!(
            init.status.success(),
            "{}",
            String::from_utf8_lossy(&init.stderr)
        );
        let mut child = Self::command(&root)
            .args(["rocky", "serve", "--bind", "127.0.0.1:0"])
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut log = BufReader::new(child.stderr.take().unwrap());
        let mut line = String::new();
        log.read_line(&mut line).unwrap();
        let url =
            serde_json::from_str::<Value>(&line).unwrap_or_else(|_| panic!("{line}"))["listening"]
                .as_str()
                .unwrap()
                .to_owned();
        Self {
            root,
            wiki,
            state,
            url,
            child,
            _log: log,
        }
    }

    fn cli(&self, args: &[&str]) -> Value {
        let out = Self::command(&self.root).args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{} {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn issue(&self, person: &str, flags: &[&str]) -> String {
        let args = [&["rocky", "token", "issue", "--person", person], flags].concat();
        self.cli(&args)["token"].as_str().unwrap().to_owned()
    }

    fn status(&self, token: &str) -> u16 {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        agent
            .get(self.url.replace("/mcp", "/export?scope=public"))
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .unwrap()
            .status()
            .as_u16()
    }

    fn caller(&self, token: &str) -> Caller<'_> {
        let (status, session, body) = post(&self.url, token, None, &hello());
        assert_eq!(status, 200, "{body}");
        post(
            &self.url,
            token,
            Some(&session),
            &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        );
        Caller {
            server: self,
            token: token.to_owned(),
            session,
        }
    }

    fn settings(&self) -> PathBuf {
        self.root.join("wiki-librarian/config.toml")
    }

    fn topic(&self, file: &str, id: &str, body: &str) {
        let path = self.wiki.join("wiki").join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(
            path,
            format!(
                "# 운영 기록\n\n## 절\n\n<!-- wiki-p {{\"id\":\"{id}\"}} -->\n{body}\n2026-12-20 · [원자료](../raw/2026-12-20/20261220-101500123456789-alice-note.md) ^{id}\n"
            ),
        )
        .unwrap();
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct Caller<'a> {
    server: &'a Server,
    token: String,
    session: String,
}

impl Caller<'_> {
    fn tool(&self, name: &str, arguments: Value) -> Value {
        let (status, _, body) = post(
            &self.server.url,
            &self.token,
            Some(&self.session),
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":arguments}}),
        );
        assert_eq!(status, 200, "{body}");
        let reply: Value = serde_json::from_str(&body).unwrap();
        let text = reply["result"]["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("{reply}"));
        serde_json::from_str(text).unwrap()
    }

    fn finds(&self, question: &str) -> bool {
        let answer = self.tool("wiki_ask", json!({"question": question}));
        answer["found"]
            .as_bool()
            .unwrap_or_else(|| panic!("{answer}"))
    }

    fn reads(&self, id: &str, words: &str) -> bool {
        self.tool("wiki_ask", json!({"question": id}))
            .to_string()
            .contains(words)
    }
}

const DEPLOY: &str = "p-00000000000000000000a001";
const CHECK: &str = "p-00000000000000000000a002";
const INNER: &str = "p-00000000000000000000a003";

#[test]
fn token_changes_apply_to_the_next_request() {
    let server = Server::start("tokens");
    let tokens = server.state.join("rocky-tokens.json");
    let first = server.issue("alice", &[]);
    assert_eq!(server.status(&first), 200);
    aged(&tokens);
    assert_eq!((server.status(&first), server.status(&first)), (200, 200));

    let second = server.issue("alice", &[]);
    assert_eq!((server.status(&first), server.status(&second)), (401, 200));
    aged(&tokens);
    assert_eq!((server.status(&first), server.status(&second)), (401, 200));

    let bob = server.issue("bob", &[]);
    assert_eq!(server.status(&bob), 200);
    aged(&tokens);
    assert_eq!(server.status(&bob), 200);
    server.cli(&["rocky", "token", "revoke", "--person", "bob"]);
    assert_eq!((server.status(&bob), server.status(&second)), (401, 200));

    aged(&tokens);
    assert_eq!(server.status(&second), 200);
    let kept = fs::read(&tokens).unwrap();
    fs::write(&tokens, "{").unwrap();
    assert_eq!(server.status(&second), 500);
    aged(&tokens);
    assert_eq!((server.status(&second), server.status(&second)), (500, 500));
    fs::write(&tokens, kept).unwrap();
    assert_eq!(server.status(&second), 200);
    aged(&tokens);
    assert_eq!(server.status(&second), 200);
    fs::remove_file(&tokens).unwrap();
    assert_eq!(server.status(&second), 401);
}

#[cfg(unix)]
#[test]
fn token_file_swapped_with_the_same_size_and_time_applies_to_the_next_request() {
    let server = Server::start("swap");
    let tokens = server.state.join("rocky-tokens.json");
    let first = server.issue("alice", &[]);
    aged(&tokens);
    let before = fs::metadata(&tokens).unwrap();
    assert_eq!((server.status(&first), server.status(&first)), (200, 200));

    let second = server.issue("alice", &[]);
    fs::File::options()
        .write(true)
        .open(&tokens)
        .unwrap()
        .set_modified(before.modified().unwrap())
        .unwrap();
    let after = fs::metadata(&tokens).unwrap();
    assert_eq!(
        (after.len(), after.modified().unwrap()),
        (before.len(), before.modified().unwrap())
    );
    assert_eq!((server.status(&first), server.status(&second)), (401, 200));
}

#[cfg(unix)]
#[test]
fn removed_index_is_rebuilt_by_the_next_request() {
    let server = Server::start("index");
    let alice = server.caller(&server.issue("alice", &[]));
    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 화요일에 합니다.");
    assert!(alice.finds("헬름 차트") && alice.finds("헬름 차트"));

    let index = server.state.join("search.sqlite3");
    fs::remove_file(&index).unwrap();
    for journal in ["search.sqlite3-wal", "search.sqlite3-shm"] {
        let _ = fs::remove_file(server.state.join(journal));
    }
    assert!(alice.finds("헬름 차트") && alice.reads(DEPLOY, "화요일"));
    assert!(index.exists());
}

fn link(target: &Path, link: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, link).unwrap();
    #[cfg(windows)]
    assert!(
        Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(link)
            .arg(target)
            .stdout(Stdio::null())
            .status()
            .unwrap()
            .success()
    );
}

fn unlink(link: &Path) {
    #[cfg(unix)]
    fs::remove_file(link).unwrap();
    #[cfg(windows)]
    fs::remove_dir(link).unwrap();
}

#[test]
fn relinked_vault_applies_to_the_next_request() {
    let server = Server::start("relink");
    let alice = server.caller(&server.issue("alice", &[]));
    let (first, second) = (server.root.join("first"), server.root.join("second"));
    fs::rename(&server.wiki, &first).unwrap();
    fs::create_dir_all(second.join("wiki")).unwrap();
    fs::copy(first.join("index.md"), second.join("index.md")).unwrap();

    link(&first, &server.wiki);
    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 화요일에 합니다.");
    aged(&server.settings());
    assert!(alice.reads(DEPLOY, "화요일") && alice.reads(DEPLOY, "화요일"));
    assert!(alice.finds("헬름 차트"));

    unlink(&server.wiki);
    link(&second, &server.wiki);
    assert!(!alice.reads(DEPLOY, "화요일") && !alice.finds("헬름 차트"));
    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 목요일 야간에 합니다.");
    assert!(alice.reads(DEPLOY, "목요일") && alice.finds("목요일 야간"));

    unlink(&server.wiki);
    assert!(alice.tool("wiki_ask", json!({"question": DEPLOY}))["error"].is_object());
    link(&first, &server.wiki);
    assert!(alice.reads(DEPLOY, "화요일") && !alice.reads(DEPLOY, "목요일"));
}

#[test]
fn admin_grant_applies_to_the_next_request() {
    let server = Server::start("grant");
    let tokens = server.state.join("rocky-tokens.json");
    let alice = server.caller(&server.issue("alice", &[]));
    let refused = |caller: &Caller| caller.tool("wiki_proposals", json!({}))["error"].is_object();
    aged(&tokens);
    assert!(refused(&alice) && refused(&alice));
    let mut holders: Value = serde_json::from_slice(&fs::read(&tokens).unwrap()).unwrap();
    holders["alice"]["admin"] = json!(true);
    fs::write(&tokens, holders.to_string()).unwrap();
    assert!(!refused(&alice));
    aged(&tokens);
    assert!(!refused(&alice));
    holders["alice"]["admin"] = json!(false);
    fs::write(&tokens, holders.to_string()).unwrap();
    assert!(refused(&alice));
}

#[test]
fn edited_documents_change_the_next_answer() {
    let server = Server::start("documents");
    let alice = server.caller(&server.issue("alice", &[]));
    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 화요일에 합니다.");
    assert!(alice.finds("헬름 차트") && alice.finds("헬름 차트"));
    assert!(alice.reads(DEPLOY, "화요일") && alice.reads(DEPLOY, "화요일"));

    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 목요일 야간에 합니다.");
    assert!(alice.reads(DEPLOY, "목요일") && !alice.reads(DEPLOY, "화요일"));
    assert!(alice.finds("목요일 야간") && !alice.finds("화요일"));

    assert!(!alice.finds("자일로그 레지스터"));
    server.topic(
        "점검/레지스터.md",
        CHECK,
        "자일로그 레지스터 초기값을 확인했습니다.",
    );
    assert!(alice.finds("자일로그 레지스터") && alice.reads(CHECK, "초기값"));
    fs::remove_file(server.wiki.join("wiki/점검/레지스터.md")).unwrap();
    assert!(!alice.finds("자일로그 레지스터") && !alice.reads(CHECK, "초기값"));
    assert!(alice.finds("헬름 차트"));

    server.cli(&["ask", "헬름 차트"]);
    server.topic(
        "배포.md",
        DEPLOY,
        "헬름 차트 배포는 금요일 오전으로 옮겼습니다.",
    );
    server.cli(&["ask", "헬름 차트"]);
    assert!(alice.reads(DEPLOY, "금요일") && alice.finds("금요일 오전"));
}

#[test]
fn disabled_targets_and_synonyms_change_the_next_answer() {
    let server = Server::start("switches");
    let alice = server.caller(&server.issue("alice", &[]));
    let root = server.caller(&server.issue("root", &["--admin"]));
    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 화요일에 합니다.");
    assert!(alice.finds("헬름 차트") && alice.finds("헬름 차트"));

    let disabled = server.state.join("rocky-disabled.json");
    root.tool(
        "wiki_disable",
        json!({"target": "wiki/배포.md", "reason": "시험"}),
    );
    assert!(!alice.finds("헬름 차트") && !alice.reads(DEPLOY, "화요일"));
    aged(&disabled);
    assert!(!alice.finds("헬름 차트") && !alice.finds("헬름 차트"));
    root.tool("wiki_enable", json!({"target": "wiki/배포.md"}));
    assert!(alice.finds("헬름 차트") && alice.reads(DEPLOY, "화요일"));
    aged(&disabled);
    assert!(alice.finds("헬름 차트") && alice.finds("헬름 차트"));
    root.tool("wiki_disable", json!({"target": DEPLOY, "reason": "시험"}));
    assert!(!alice.finds("헬름 차트") && !alice.reads(DEPLOY, "화요일"));
    aged(&disabled);
    assert!(!alice.finds("헬름 차트"));
    fs::write(&disabled, "{}").unwrap();
    assert!(alice.finds("헬름 차트"));

    let synonyms = server.root.join("wiki-librarian/synonyms.json");
    assert!(!alice.finds("helm"));
    fs::write(&synonyms, r#"[["헬름", "helm"]]"#).unwrap();
    assert!(alice.finds("helm"));
    aged(&synonyms);
    assert!(alice.finds("helm") && alice.finds("helm"));
    fs::write(&synonyms, "[]").unwrap();
    assert!(!alice.finds("helm"));
    aged(&synonyms);
    assert!(!alice.finds("helm"));
    fs::write(&synonyms, "[").unwrap();
    assert!(alice.tool("wiki_ask", json!({"question": "helm"}))["error"].is_object());
    fs::remove_file(&synonyms).unwrap();
    assert!(!alice.finds("helm") && alice.finds("헬름 차트"));
}

#[test]
fn changed_limits_hide_and_reveal_on_the_next_request() {
    let server = Server::start("limits");
    let alice = server.caller(&server.issue("alice", &[]));
    let reader = server.caller(&server.issue("carol", &["--private-reader"]));
    server.topic("배포.md", DEPLOY, "헬름 차트 배포는 화요일에 합니다.");
    server.topic("내부/계약.md", INNER, "유지보수 계약 갱신은 삼월입니다.");
    let settings = server.settings();
    let plain = fs::read_to_string(&settings).unwrap();
    aged(&settings);
    assert!(alice.reads(DEPLOY, "화요일") && alice.reads(DEPLOY, "화요일"));
    assert!(alice.reads(INNER, "삼월") && alice.reads(INNER, "삼월"));

    fs::write(
        &settings,
        format!(
            "{plain}\n[limits]\nnever_send = [\"wiki/배포.md\"]\nprivate_folder = \"wiki/내부\"\n"
        ),
    )
    .unwrap();
    assert!(!alice.reads(DEPLOY, "화요일") && !alice.reads(INNER, "삼월"));
    assert!(!reader.reads(DEPLOY, "화요일") && reader.reads(INNER, "삼월"));
    aged(&settings);
    assert!(!alice.reads(DEPLOY, "화요일") && !alice.reads(INNER, "삼월"));
    assert!(reader.reads(INNER, "삼월") && reader.reads(INNER, "삼월"));

    fs::write(&settings, &plain).unwrap();
    assert!(alice.reads(DEPLOY, "화요일") && alice.reads(INNER, "삼월"));
    aged(&settings);
    assert!(alice.reads(DEPLOY, "화요일"));
    fs::write(&settings, "wiki_dir = ").unwrap();
    assert!(alice.tool("wiki_ask", json!({"question": DEPLOY}))["error"].is_object());
    fs::write(&settings, &plain).unwrap();
    assert!(alice.reads(DEPLOY, "화요일"));
}

#[test]
fn held_memos_and_receipts_follow_the_files() {
    let server = Server::start("held");
    let alice = server.caller(&server.issue("alice", &[]));
    let root = server.caller(&server.issue("root", &["--admin"]));
    let memo = alice.tool(
        "wiki_memo",
        json!({"title": "배포 창 변경", "body": "배포 창이 목요일로 바뀌었습니다.", "evidence": "운영 회의록 확인", "evidence_kind": ["사용자"]}),
    );
    let receipt = memo["receipt"]
        .as_str()
        .unwrap_or_else(|| panic!("{memo}"))
        .to_owned();
    let state = |caller: &Caller| caller.tool("wiki_receipt", json!({"receipt": receipt}));
    assert_eq!(state(&alice)["state"], "accepted");
    assert_eq!(state(&alice)["state"], "accepted");
    let listed = |caller: &Caller| caller.tool("wiki_proposals", json!({}))["held"].to_string();
    assert_eq!(
        (listed(&root).as_str(), listed(&root).as_str()),
        ("[]", "[]")
    );

    let name = receipt.rsplit('/').next().unwrap();
    let held = server.wiki.join("inbox/보류");
    fs::create_dir_all(&held).unwrap();
    fs::rename(server.wiki.join(&receipt), held.join(name)).unwrap();
    let reason = held.join(format!("{name}.reason"));
    fs::write(&reason, "중복 · 먼저 올라온 메모가 있습니다\n").unwrap();
    let now = state(&alice);
    assert_eq!(
        (now["state"].as_str(), now["reason"].as_str().map(str::trim)),
        (Some("held"), Some("중복 · 먼저 올라온 메모가 있습니다"))
    );
    assert!(listed(&root).contains("먼저 올라온"));

    aged(&held.join(name));
    aged(&reason);
    assert!(listed(&root).contains("먼저 올라온") && listed(&root).contains("먼저 올라온"));
    fs::write(&reason, "충돌 근거 확인 필요 · 회의록 원문\n").unwrap();
    assert!(listed(&root).contains("회의록 원문") && !listed(&root).contains("먼저 올라온"));
    assert!(
        root.tool("wiki_conflicts", json!({}))["held"]
            .to_string()
            .contains("회의록 원문")
    );
    assert_eq!(
        state(&alice)["reason"].as_str().map(str::trim),
        Some("충돌 근거 확인 필요 · 회의록 원문")
    );

    aged(&reason);
    assert!(listed(&root).contains("회의록 원문") && listed(&root).contains("회의록 원문"));
    fs::remove_file(&reason).unwrap();
    fs::remove_file(held.join(name)).unwrap();
    assert_eq!(listed(&root), "[]");
    assert!(state(&alice)["error"].is_object());
}

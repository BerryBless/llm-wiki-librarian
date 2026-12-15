use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::{env, fs};

fn unique() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
        ^ (u128::from(std::process::id()) << 64)
        ^ (u128::from(COUNTER.fetch_add(1, Ordering::Relaxed)) << 96);
    let mut name = String::from("wl");
    while n > 0 {
        name.push(char::from(b'a' + (n % 26) as u8));
        n /= 26;
    }
    name
}

fn model_port() -> u16 {
    static PORT: OnceLock<u16> = OnceLock::new();
    *PORT.get_or_init(|| {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("content-length")
                    {
                        length = v.trim().parse().unwrap_or(0);
                    }
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                let reply = json!({"choices":[{"message":{"content":json!({"decision":"new","related":[]}).to_string()}}]}).to_string();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        port
    })
}

fn host() -> String {
    env::var("COMPUTERNAME")
        .or_else(|_| env::var("HOSTNAME"))
        .or_else(|_| fs::read_to_string("/etc/hostname"))
        .unwrap()
        .trim()
        .to_owned()
}

struct Wiki {
    root: PathBuf,
    vault: PathBuf,
    state: PathBuf,
    store: PathBuf,
    path: Option<PathBuf>,
}

impl Wiki {
    fn new(store: Option<&str>) -> Self {
        let root = env::temp_dir().join(unique());
        let vault = root.join("vault");
        let state = root.join("state");
        for dir in ["wiki", "raw", "inbox"] {
            fs::create_dir_all(vault.join(dir)).unwrap();
        }
        fs::write(vault.join("index.md"), "# 위키 색인\n").unwrap();
        fs::write(vault.join("log.md"), "# 변경 기록\n").unwrap();
        fs::create_dir_all(&state).unwrap();
        let wiki = Self {
            store: root.join("store"),
            path: None,
            root,
            vault,
            state,
        };
        wiki.configure(store);
        wiki
    }

    fn store_text(&self) -> String {
        self.store.to_string_lossy().replace('\\', "/")
    }

    fn configure(&self, store: Option<&str>) {
        self.configure_limits("", store);
    }

    fn configure_limits(&self, limits: &str, store: Option<&str>) {
        let mut text = format!(
            "wiki_dir = '{}'\nstate_dir = '{}'\n\n[model]\nmodel = \"fake\"\nendpoint = \"http://127.0.0.1:{}/v1\"\n\n[limits]\nmax_file_bytes = 64\nprivate_folder = \"wiki/비공개\"\n{limits}\n",
            self.vault.display(),
            self.state.display(),
            model_port()
        );
        if let Some(extra) = store {
            text.push_str("\n[store]\n");
            text.push_str(&extra.replace("{store}", &self.store_text()));
            text.push('\n');
        }
        let dir = self.root.join("home/config/wiki-librarian");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("config.toml"), text).unwrap();
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let dir = self.root.join("files");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn approve(&self) {
        let dir = self.state.join("store");
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            dir.join("approval.json"),
            json!({"approvals":[{"kind":"memo","destination":self.store_text(),"approved_at":"2026-11-29T13:00:00+09:00","host":host()}]}).to_string(),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str]) -> (bool, Value) {
        let home = self.root.join("home");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_wiki"));
        cmd.args(args)
            .env("APPDATA", home.join("config"))
            .env("XDG_CONFIG_HOME", home.join("config"))
            .env("USERPROFILE", &home)
            .env("HOME", &home)
            .env("RCLONE_CONFIG", home.join("rclone.conf"));
        if let Some(path) = &self.path {
            cmd.env("PATH", path);
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let value = serde_json::from_str(text.trim()).unwrap_or_else(|_| {
            panic!(
                "JSON이 아닌 출력: {text} / {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.success(), value)
    }

    fn stored_files(&self) -> Vec<PathBuf> {
        files(&self.store)
    }

    fn inbox_files(&self) -> Vec<PathBuf> {
        files(&self.vault.join("inbox"))
    }

    fn memo(&self, attach: &[&Path], extra: &[&str]) -> (bool, Value) {
        let mut args = vec![
            "memo",
            "--title",
            "광택 판정 시험",
            "--evidence",
            "유니티 실행 화면 촬영",
            "--body",
            "머리카락 상단 광택 판정 기록입니다.",
        ];
        let paths: Vec<String> = attach
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        for p in &paths {
            args.extend(["--attach", p.as_str()]);
        }
        args.extend(extra);
        self.run(&args)
    }

    fn only_memo(&self) -> String {
        let memos: Vec<_> = fs::read_dir(self.vault.join("inbox"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_file())
            .collect();
        assert_eq!(memos.len(), 1, "{memos:?}");
        fs::read_to_string(&memos[0]).unwrap()
    }
}

fn files(root: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push(path);
            }
        }
    }
    found.sort();
    found
}

fn sha256(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

fn what(v: &Value) -> String {
    v["error"]["what"].as_str().unwrap_or_default().to_owned()
}

fn fix(v: &Value) -> String {
    v["error"]["fix"].as_str().unwrap_or_default().to_owned()
}

const BIG: &[u8] = &[b'b'; 100];
const SMALL: &[u8] = b"small png";
const CLIP: &[u8] = b"clip mp4 bytes";

impl Drop for Wiki {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const LOCAL: &str = "remote = '{store}'";

#[test]
fn status_without_store_answers_off() {
    let wiki = Wiki::new(None);
    let (ok, v) = wiki.run(&["store", "status"]);
    assert!(ok, "{v}");
    assert_eq!(v["store"], "꺼짐");
    assert!(v["message"].as_str().unwrap().contains("보관소 꺼짐"));
}

#[test]
fn status_reports_settings_rclone_approval_and_index() {
    let wiki = Wiki::new(Some(LOCAL));
    let (ok, v) = wiki.run(&["store", "status"]);
    assert!(ok, "{v}");
    assert_eq!(v["store"], "켜짐");
    assert_eq!(v["remote"], wiki.store_text());
    assert_eq!(v["remote_kind"], "local");
    assert_eq!(v["max_per_memo"], 5);
    assert_eq!(v["rclone"]["ready"], true, "{v}");
    assert!(v["rclone"]["version"].as_str().unwrap().starts_with("1."));
    assert_eq!(v["approved"], false);
    assert_eq!(v["indexed"], 0);
    assert!(!wiki.state.join("store").exists());
    wiki.approve();
    let (_, v) = wiki.run(&["store", "status"]);
    assert_eq!(v["approved"], true);
}

#[test]
fn approve_refuses_without_a_terminal_and_revoke_and_remote_change_end_it() {
    let wiki = Wiki::new(Some(LOCAL));
    let (ok, v) = wiki.run(&["store", "approve"]);
    assert!(!ok);
    assert!(
        v["error"]["what"]
            .as_str()
            .unwrap()
            .contains("터미널에서 직접 실행"),
        "{v}"
    );
    assert!(
        v["error"]["fix"]
            .as_str()
            .unwrap()
            .contains("에이전트가 대신 실행하지 마십시오")
    );
    assert!(!wiki.state.join("store/approval.json").exists());
    wiki.approve();
    let (ok, v) = wiki.run(&["store", "approve", "--revoke"]);
    assert!(ok, "{v}");
    assert_eq!(v["revoked"], 1);
    assert_eq!(wiki.run(&["store", "status"]).1["approved"], false);
    wiki.approve();
    wiki.configure(Some("remote = '{store}/other'"));
    assert_eq!(wiki.run(&["store", "status"]).1["approved"], false);
    wiki.configure(Some(LOCAL));
    assert_eq!(wiki.run(&["store", "status"]).1["approved"], true);
}

#[test]
fn status_names_a_missing_remote_and_a_missing_rclone() {
    let wiki = Wiki::new(Some("remote = 'wlnosuchremote:store'"));
    let (ok, v) = wiki.run(&["store", "status"]);
    assert!(ok, "{v}");
    assert_eq!(v["rclone"]["ready"], false);
    assert!(
        v["rclone"]["problem"]
            .as_str()
            .unwrap()
            .contains("원격 wlnosuchremote이 rclone 설정에 없음"),
        "{v}"
    );
    let mut wiki = Wiki::new(Some(LOCAL));
    let empty = wiki.root.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    wiki.path = Some(empty);
    let (ok, v) = wiki.run(&["store", "status"]);
    assert!(ok, "{v}");
    assert_eq!(v["rclone"]["ready"], false);
    assert!(
        v["rclone"]["problem"]
            .as_str()
            .unwrap()
            .contains("rclone 없음"),
        "{v}"
    );
}

#[test]
fn t01_without_store_large_files_keep_the_old_refusals() {
    let wiki = Wiki::new(None);
    let clip = wiki.file("clip.mp4", CLIP);
    let big = wiki.file("big.png", BIG);
    let (ok, v) = wiki.memo(&[&clip], &["--public"]);
    assert!(!ok);
    assert_eq!(what(&v), "동영상은 첨부할 수 없습니다.");
    assert_eq!(fix(&v), "볼트 밖에 두고 경로를 본문에 적으십시오.");
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        "첨부 big.png이 100바이트로 한도 64바이트를 넘습니다."
    );
    assert_eq!(
        fix(&v),
        "줄이지 말고 볼트 밖에 두고 경로를 본문에 적으십시오."
    );
    assert!(wiki.inbox_files().is_empty());
}

#[test]
fn t02_each_store_check_gives_its_result() {
    let wiki = Wiki::new(Some(LOCAL));
    let big = wiki.file("big.png", BIG);
    let clip = wiki.file("clip.mp4", CLIP);
    wiki.approve();
    let (ok, v) = wiki.memo(&[&big], &["--private"]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        format!(
            "비공개 메모의 큰 파일은 보관소로 보내지 않습니다. 보관소는 외부({})입니다.",
            wiki.store_text()
        )
    );
    assert_eq!(fix(&v), "볼트 밖에 두고 경로를 본문에 적으십시오.");
    let (ok, v) = wiki.memo(&[&clip], &[]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        "보관소로 보낼 첨부 clip.mp4에는 --public이 필요합니다."
    );
    assert!(fix(&v).starts_with("회사·고객의 문서"));
    wiki.configure(Some("remote = '{store}'\nmax_bytes = 50"));
    let (ok, v) = wiki.memo(&[&clip, &big], &["--public"]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        "첨부 big.png이 100바이트로 보관소 한도 50바이트를 넘습니다."
    );
    assert_eq!(fix(&v), "볼트 밖에 두고 경로를 본문에 적으십시오.");
    wiki.configure(Some("remote = '{store}'\nmax_per_memo = 1"));
    let (ok, v) = wiki.memo(&[&clip, &big], &["--public"]);
    assert!(!ok);
    assert_eq!(what(&v), "보관소로 갈 첨부가 2개로 한도 1개를 넘습니다.");
    assert_eq!(fix(&v), "wiki store plan으로 묶음 보관을 쓰십시오.");
    wiki.configure(Some("remote = 'wlnosuchremote:store'"));
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        "보관소에 접속할 준비가 안 됐습니다: 원격 wlnosuchremote이 rclone 설정에 없음."
    );
    assert_eq!(fix(&v), "wiki store status로 확인하십시오.");
    wiki.configure(Some(LOCAL));
    fs::remove_file(wiki.state.join("store/approval.json")).unwrap();
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        format!(
            "보관소 {}로의 전송을 사용자가 승인하지 않았습니다.",
            wiki.store_text()
        )
    );
    assert_eq!(
        fix(&v),
        "사용자가 터미널에서 wiki store approve를 직접 실행해야 합니다. 에이전트가 대신 실행하지 마십시오."
    );
    assert!(wiki.inbox_files().is_empty());
    assert!(wiki.stored_files().is_empty());
    wiki.approve();
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(ok, "{v}");
    assert_eq!(v["stored"][0]["reused"], false);
    assert_eq!(wiki.stored_files().len(), 1);
}

#[test]
fn t02_missing_rclone_is_refused_before_anything_is_written() {
    let mut wiki = Wiki::new(Some(LOCAL));
    let big = wiki.file("big.png", BIG);
    wiki.approve();
    let empty = wiki.root.join("empty-path");
    fs::create_dir_all(&empty).unwrap();
    wiki.path = Some(empty);
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    assert_eq!(what(&v), "보관소에 접속할 준비가 안 됐습니다: rclone 없음.");
    assert!(wiki.inbox_files().is_empty());
}

#[test]
fn t03_mixed_attachments_split_between_vault_and_store() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let small = wiki.file("small.png", SMALL);
    let big = wiki.file("big.png", BIG);
    let clip = wiki.file("clip.mp4", CLIP);
    let (ok, v) = wiki.memo(&[&small, &big, &clip], &["--public"]);
    assert!(ok, "{v}");
    let file = v["file"].as_str().unwrap();
    let memo_name = file.rsplit('/').next().unwrap();
    assert_eq!(
        v["attachments"],
        json!([format!("inbox/첨부/{memo_name}/small.png")])
    );
    let big_at = format!(
        "{}/sha256/{}/{}.png",
        wiki.store_text(),
        &sha256(BIG)[..2],
        sha256(BIG)
    );
    let clip_at = format!(
        "{}/sha256/{}/{}.mp4",
        wiki.store_text(),
        &sha256(CLIP)[..2],
        sha256(CLIP)
    );
    assert_eq!(
        v["stored"],
        json!([
            {"name":"big.png","bytes":100,"sha256":sha256(BIG),"location":big_at,"reused":false},
            {"name":"clip.mp4","bytes":CLIP.len(),"sha256":sha256(CLIP),"location":clip_at,"reused":false}
        ])
    );
    assert_eq!(fs::read(&big_at).unwrap(), BIG);
    assert_eq!(fs::read(&clip_at).unwrap(), CLIP);
    assert_eq!(wiki.stored_files().len(), 2);
    let text = wiki.only_memo();
    assert!(text.contains(&format!(
        "첨부:\n- small.png\n보관:\n- 이름: big.png\n  크기: 100\n  sha256: {}\n  위치: {big_at}\n- 이름: clip.mp4\n  크기: {}\n  sha256: {}\n  위치: {clip_at}\n",
        sha256(BIG),
        CLIP.len(),
        sha256(CLIP)
    )), "{text}");
    let encoded = format!("첨부/{memo_name}/small.png").replace(' ', "%20");
    assert!(
        text.ends_with(&format!(
            "머리카락 상단 광택 판정 기록입니다.\n\n보관 · big.png · 100바이트 · `{big_at}`\n\n보관 · clip.mp4 · {}바이트 · `{clip_at}`\n\n[첨부 · small.png]({encoded})",
            CLIP.len()
        )),
        "{text}"
    );
    assert_eq!(
        files(&wiki.vault.join("inbox/첨부"))
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        ["small.png"]
    );
    let index: Value =
        serde_json::from_slice(&fs::read(wiki.state.join("store/index.json")).unwrap()).unwrap();
    assert_eq!(index[sha256(BIG)]["names"], json!(["big.png"]));
    assert_eq!(index[sha256(CLIP)]["location"], clip_at);
    let log = fs::read_to_string(wiki.state.join("store/log.jsonl")).unwrap();
    let lines: Vec<Value> = log
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|l| l["result"] == "sent"));
}

#[test]
fn t04_same_content_is_stored_once() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let big = wiki.file("big.png", BIG);
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(ok, "{v}");
    let renamed = wiki.file("renamed.PNG", BIG);
    let (ok, v) = wiki.memo(&[&renamed], &["--public"]);
    assert!(ok, "{v}");
    assert_eq!(v["stored"][0]["reused"], true);
    assert_eq!(v["stored"][0]["name"], "renamed.PNG");
    assert_eq!(wiki.stored_files().len(), 1);
    let twin = wiki.file("twin.png", BIG);
    let other = wiki.file("other.mp4", CLIP);
    let (ok, v) = wiki.memo(&[&twin, &other, &big], &["--public"]);
    assert!(ok, "{v}");
    assert_eq!(v["stored"].as_array().unwrap().len(), 3);
    assert_eq!(v["stored"][2]["reused"], true);
    assert_eq!(wiki.stored_files().len(), 2);
    let index: Value =
        serde_json::from_slice(&fs::read(wiki.state.join("store/index.json")).unwrap()).unwrap();
    assert_eq!(
        index[sha256(BIG)]["names"],
        json!(["big.png", "renamed.PNG", "twin.png"])
    );
}

#[test]
fn t05_a_different_file_at_the_location_stops_without_overwriting() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let big = wiki.file("big.png", BIG);
    let at = wiki
        .store
        .join(format!("sha256/{}/{}.png", &sha256(BIG)[..2], sha256(BIG)));
    fs::create_dir_all(at.parent().unwrap()).unwrap();
    fs::write(&at, b"other").unwrap();
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    assert!(
        what(&v).starts_with("보관소의 ")
            && what(&v)
                .ends_with("가 보낸 파일과 다릅니다(크기 5 ≠ 100). 메모는 만들지 않았습니다."),
        "{v}"
    );
    assert_eq!(
        fix(&v),
        "wiki store verify로 확인하고 사용자에게 알리십시오."
    );
    assert_eq!(fs::read(&at).unwrap(), b"other");
    assert!(wiki.inbox_files().is_empty());
}

fn block(wiki: &Wiki, content: &[u8]) -> PathBuf {
    let shard = wiki.store.join(format!("sha256/{}", &sha256(content)[..2]));
    fs::create_dir_all(shard.parent().unwrap()).unwrap();
    fs::write(&shard, b"not a folder").unwrap();
    shard
}

#[test]
fn t06_rclone_failures_refuse_with_the_rclone_line_and_no_memo() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let big = wiki.file("big.png", BIG);
    block(&wiki, BIG);
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    let message = what(&v);
    assert!(
        message.starts_with("첨부 big.png을 보관소로 보내지 못했습니다: "),
        "{v}"
    );
    assert!(message.ends_with(". 메모는 만들지 않았습니다. 이미 올라간 파일 0개는 보관소에 남아 있고 다시 실행하면 재사용됩니다."), "{v}");
    let line = message
        .trim_start_matches("첨부 big.png을 보관소로 보내지 못했습니다: ")
        .split(". 메모는")
        .next()
        .unwrap();
    assert!(
        !line.is_empty() && !line.starts_with("rclone 종료 코드"),
        "{v}"
    );
    assert_eq!(fix(&v), "원인을 고친 뒤 같은 명령을 다시 실행하십시오.");
    assert!(wiki.inbox_files().is_empty());
    let log = fs::read_to_string(wiki.state.join("store/log.jsonl")).unwrap();
    assert!(log.contains("\"result\":\"failed\""));
}

#[test]
fn t07_failure_on_the_second_file_then_rerun_reuses_the_first() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let mut contents: Vec<Vec<u8>> = vec![];
    let mut n = 0u32;
    while contents.len() < 3 {
        let candidate = format!("{n:0>80}").into_bytes();
        n += 1;
        let prefix = &sha256(&candidate)[..2];
        if contents.iter().all(|c| &sha256(c)[..2] != prefix) {
            contents.push(candidate);
        }
    }
    let paths: Vec<PathBuf> = contents
        .iter()
        .enumerate()
        .map(|(i, c)| wiki.file(&format!("part{i}.png"), c))
        .collect();
    let refs: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
    let shard = block(&wiki, &contents[1]);
    let (ok, v) = wiki.memo(&refs, &["--public"]);
    assert!(!ok);
    assert!(
        what(&v).starts_with("첨부 part1.png을 보관소로 보내지 못했습니다: "),
        "{v}"
    );
    assert!(what(&v).contains("이미 올라간 파일 1개는"), "{v}");
    assert!(wiki.inbox_files().is_empty());
    assert_eq!(wiki.stored_files().len(), 2);
    fs::remove_file(shard).unwrap();
    let (ok, v) = wiki.memo(&refs, &["--public"]);
    assert!(ok, "{v}");
    let reused: Vec<_> = v["stored"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["reused"].as_bool().unwrap())
        .collect();
    assert_eq!(reused, [true, false, false]);
    assert_eq!(wiki.stored_files().len(), 3);
    wiki.only_memo();
}

#[test]
fn t09_dry_run_touches_neither_the_store_nor_the_inbox() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let small = wiki.file("small.png", SMALL);
    let big = wiki.file("big.png", BIG);
    let (ok, v) = wiki.memo(&[&small, &big], &["--public", "--dry-run"]);
    assert!(ok, "{v}");
    assert_eq!(v["dry_run"], true);
    assert_eq!(v["stored"][0]["sent"], false);
    assert_eq!(v["stored"][0]["sha256"], sha256(BIG));
    assert!(wiki.stored_files().is_empty());
    assert!(!wiki.store.exists());
    assert!(wiki.inbox_files().is_empty());
    assert!(!wiki.state.join("store/log.jsonl").exists());
}

#[test]
fn t14_sensitive_memo_with_large_files_sends_nothing() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let big = wiki.file("big.png", BIG);
    let (ok, v) = wiki.run(&[
        "memo",
        "--title",
        "광택 판정 시험",
        "--evidence",
        "시험",
        "--body",
        "password: hunter22",
        "--attach",
        &big.to_string_lossy(),
        "--public",
    ]);
    assert!(!ok);
    assert_eq!(what(&v), "민감정보 패턴 감지 (비밀번호)");
    assert!(!wiki.store.exists());
    assert!(wiki.inbox_files().is_empty());
}

#[test]
fn store_lines_over_the_judge_limit_are_refused_before_sending() {
    let wiki = Wiki::new(None);
    wiki.configure_limits("judge_chars = 300", Some(LOCAL));
    wiki.approve();
    let small = wiki.file("small.png", SMALL);
    let (ok, v) = wiki.memo(&[&small], &["--public", "--dry-run"]);
    assert!(ok, "{v}");
    let big = wiki.file("big.png", BIG);
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(!ok);
    assert_eq!(
        what(&v),
        "보관 줄을 붙인 메모가 판정 한도 judge_chars(300)를 넘습니다."
    );
    assert!(!wiki.store.exists());
    assert!(wiki.inbox_files().is_empty());
}

#[test]
fn broken_index_gives_the_same_transfer_result() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let big = wiki.file("big.png", BIG);
    assert!(wiki.memo(&[&big], &["--public"]).0);
    fs::write(wiki.state.join("store/index.json"), "{broken").unwrap();
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(ok, "{v}");
    assert_eq!(v["stored"][0]["reused"], true);
    fs::remove_file(wiki.state.join("store/index.json")).unwrap();
    let (ok, v) = wiki.memo(&[&big], &["--public"]);
    assert!(ok, "{v}");
    assert_eq!(v["stored"][0]["reused"], true);
    assert_eq!(wiki.stored_files().len(), 1);
}

#[test]
fn t10_librarian_keeps_the_store_line_and_drops_the_attachment_line() {
    let wiki = Wiki::new(Some(LOCAL));
    wiki.approve();
    let small = wiki.file("small.png", SMALL);
    let big = wiki.file("big.png", BIG);
    let (ok, v) = wiki.memo(&[&small, &big], &["--public"]);
    assert!(ok, "{v}");
    let big_at = v["stored"][0]["location"].as_str().unwrap().to_owned();
    let line = format!("보관 · big.png · 100바이트 · `{big_at}`");
    let (ok, v) = wiki.run(&["run"]);
    assert!(ok, "{v}");
    assert_eq!(v["applied"].as_array().unwrap().len(), 1, "{v}");
    let topic = fs::read_to_string(wiki.vault.join("wiki/광택 판정 시험.md")).unwrap();
    assert!(topic.contains(&line), "{topic}");
    assert!(!topic.contains("첨부 · small.png"), "{topic}");
    let raw = v["applied"][0].as_str().unwrap();
    let raw_name = raw.rsplit('/').next().unwrap();
    let day = raw.split('/').nth(1).unwrap();
    assert!(
        wiki.vault
            .join(format!("raw/{day}/첨부/{raw_name}/small.png"))
            .is_file()
    );
    let (ok, v) = wiki.run(&["ask", "광택 판정"]);
    assert!(ok, "{v}");
    let paragraph = &v["paragraphs"][0];
    assert!(paragraph["body"].as_str().unwrap().ends_with(&line), "{v}");
    assert_eq!(paragraph["sources"], json!([raw]));
}

fn hand_written(wiki: &Wiki, folder: &str, name: &str, visibility: &str, stored: &str) {
    let dir = wiki.vault.join(folder);
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(name),
        format!(
            "---\n제목: 보관 형식 시험\n날짜: 2026-11-29T13:00:00+09:00\n호스트: wltest\n근거: 손으로 쓴 머리말 시험\n출처 구분: internal\n공개 범위: {visibility}\n보관:\n{stored}---\n보관 형식 시험 본문입니다.\n"
        ),
    )
    .unwrap();
}

#[test]
fn t11_librarian_holds_malformed_and_private_store_headers() {
    let wiki = Wiki::new(Some(LOCAL));
    let sha = sha256(BIG);
    let good_at = format!("{}/sha256/{}/{sha}.png", wiki.store_text(), &sha[..2]);
    let entry = |name: &str, size: &str, sha: &str, at: &str| {
        format!("- 이름: {name}\n  크기: {size}\n  sha256: {sha}\n  위치: '{at}'\n")
    };
    let cases = [
        (
            "a-hash.md",
            entry("big.png", "100", "abc", &good_at),
            "sha256",
        ),
        ("b-size.md", entry("big.png", "큼", &sha, &good_at), "크기"),
        (
            "c-place.md",
            entry(
                "big.png",
                "100",
                &sha,
                &format!("gdrive:elsewhere/sha256/{}/{sha}.png", &sha[..2]),
            ),
            "위치",
        ),
        ("d-ext.md", entry("big.jpg", "100", &sha, &good_at), "위치"),
        (
            "e-key.md",
            format!(
                "{}  메모: 덧붙임\n",
                entry("big.png", "100", &sha, &good_at)
            ),
            "보관",
        ),
        ("f-empty.md", "  []\n".to_owned(), "보관"),
    ];
    for (name, stored, _) in &cases {
        hand_written(&wiki, "inbox", name, "public", stored);
    }
    hand_written(
        &wiki,
        "inbox/비공개",
        "g-private.md",
        "private",
        &entry("big.png", "100", &sha, &good_at),
    );
    hand_written(
        &wiki,
        "inbox",
        "h-good.md",
        "public",
        &entry("big.png", "100", &sha, &good_at),
    );
    let (_, v) = wiki.run(&["run"]);
    let held = v["held"].as_array().unwrap();
    for (name, _, field) in &cases {
        let item = held
            .iter()
            .find(|h| h["file"] == format!("inbox/보류/{name}"))
            .unwrap_or_else(|| panic!("{name} {v}"));
        assert_eq!(
            item["reason"],
            format!(
                "보관 위치 형식 오류 · {field} · 고칠 곳: wiki memo로 다시 올림(손으로 쓴 머리말은 받지 않음)"
            ),
            "{name}"
        );
    }
    let private = held
        .iter()
        .find(|h| h["file"] == "inbox/보류/비공개/g-private.md")
        .unwrap_or_else(|| panic!("{v}"));
    assert_eq!(
        private["reason"],
        "비공개 메모에 보관소 위치가 있음 · 고칠 곳: --public으로 다시 올리거나 보관 칸을 뺌"
    );
    assert_eq!(held.len(), cases.len() + 1, "{v}");
    assert_eq!(v["applied"].as_array().unwrap().len(), 1, "{v}");
}

fn external(wiki: &Wiki, name: &str, title: &str, body: &str) {
    let dir = wiki.vault.join("inbox/외부");
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join(name),
        format!(
            "---\n제목: '{title}'\n날짜: 2026-12-14T07:55:00+09:00\n호스트: claude.ai\n근거: 사용자 말 (대화, 2026-12-14 07:55 KST)\n출처 구분: external\n---\n{body}\n"
        ),
    )
    .unwrap();
}

#[test]
fn external_memo_with_unusable_title_is_held_not_retried() {
    let wiki = Wiki::new(None);
    let long = "편".repeat(61);
    let cases = [
        (
            "a-colon.md",
            "편집자 연습 모드 17회 결과: 판정 (요약)".to_owned(),
            "쓸 수 없는 글자 `:` `(` `)`",
        ),
        ("b-long.md", long, "180바이트 초과(183바이트)"),
    ];
    for (name, title, _) in &cases {
        external(&wiki, name, title, &format!("{name} 연습 결과 본문입니다."));
    }
    external(
        &wiki,
        "c-good.md",
        "편집자 연습 모드 17회 결과",
        "편집자 연습 모드 열일곱 번째 결과 기록입니다.",
    );
    let (ok, v) = wiki.run(&["run"]);
    assert!(ok, "{v}");
    assert_eq!(v["failed"], json!([]), "{v}");
    let held = v["held"].as_array().unwrap();
    for (name, _, problem) in &cases {
        let item = held
            .iter()
            .find(|h| h["file"] == format!("inbox/보류/{name}"))
            .unwrap_or_else(|| panic!("{name} {v}"));
        assert_eq!(
            item["reason"],
            format!(
                "주제 파일명으로 쓸 수 없는 메모 제목 · {problem} · 고칠 곳: 제목을 고쳐 다시 올림"
            ),
            "{name}"
        );
        assert!(wiki.vault.join(format!("inbox/보류/{name}")).is_file());
        assert!(!wiki.vault.join(format!("inbox/외부/{name}")).exists());
    }
    assert_eq!(held.len(), cases.len(), "{v}");
    assert_eq!(v["applied"].as_array().unwrap().len(), 1, "{v}");
    assert!(wiki.vault.join("wiki/외부 메모.md").is_file());
    assert!(files(&wiki.vault.join("inbox/외부")).is_empty());
    let (ok, v) = wiki.run(&["run"]);
    assert!(ok, "{v}");
    assert_eq!(v["failed"], json!([]), "{v}");
    assert_eq!(v["held"], json!([]), "{v}");
    assert_eq!(v["remaining"], 0, "{v}");
}

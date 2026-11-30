#![cfg(unix)]

use serde_json::{Value, json};
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::{env, fs};

const DENIAL: &str = "공개 문서 경로와 편집자 허용 명령을 확인하십시오.";

fn tree() -> PathBuf {
    let root = env::temp_dir().join(format!("editor-guard-{}", std::process::id()));
    if root.exists() {
        fs::remove_dir_all(&root).unwrap();
    }
    for dir in [
        "vault/wiki/프로젝트",
        "vault/wiki/비공개",
        "vault/wiki/숨김/.git",
        "vault/wiki/잠금",
        "vault/wiki/외부",
        "vault/wiki/텍스트만",
        "vault/wiki/섞임",
        "vault/raw/자료",
        "state",
        "report",
    ] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for (file, text) in [
        ("vault/index.md", "# index"),
        ("vault/wiki/공개.md", "공개"),
        ("vault/wiki/프로젝트/계획.md", "계획"),
        ("vault/wiki/프로젝트/메모.txt", "메모"),
        ("vault/wiki/비공개/일기.md", "비밀"),
        ("vault/wiki/잠금/고객 계약.md", "계약"),
        ("vault/wiki/외부/고객 계약서.md", "계약"),
        ("vault/wiki/숨김/보통.md", "보통"),
        ("vault/wiki/텍스트만/하나.md", "하나"),
        ("vault/wiki/섞임/그림.png", "png"),
        ("vault/wiki/섞임/글.md", "글"),
        ("vault/wiki/api_key.md", "x"),
        ("vault/wiki/server.pem", "x"),
        ("vault/wiki/.env", "x"),
        ("vault/raw/자료/원문.md", "원문"),
        ("state/state.json", "{}"),
        ("outside.md", "밖"),
    ] {
        fs::write(root.join(file), text).unwrap();
    }
    symlink(root.join("outside.md"), root.join("vault/wiki/링크.md")).unwrap();
    symlink(
        root.join("vault/wiki/프로젝트"),
        root.join("vault/wiki/폴더 링크"),
    )
    .unwrap();
    root.canonicalize().unwrap()
}

fn fill(value: &mut Value, root: &str) {
    match value {
        Value::String(s) => *s = s.replace("{root}", root),
        Value::Array(items) => items.iter_mut().for_each(|v| fill(v, root)),
        Value::Object(map) => map.values_mut().for_each(|v| fill(v, root)),
        _ => {}
    }
}

fn guard(event: &Value, context: &Value) -> std::process::Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wiki"))
        .arg("editor-guard")
        .env("WIKI_EDITOR_CONTEXT", context.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(event.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn verdict(output: &std::process::Output) -> Result<Option<String>, String> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    match output.status.code() {
        Some(2) if stdout.is_empty() && stderr.trim() == DENIAL => Err("deny".into()),
        Some(0) if stdout.is_empty() && stderr.is_empty() => Ok(None),
        Some(0) if stderr.is_empty() => {
            let decision: Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(
                decision["hookSpecificOutput"]["permissionDecision"],
                "allow"
            );
            Ok(decision["hookSpecificOutput"]["updatedInput"]["command"]
                .as_str()
                .map(str::to_owned))
        }
        _ => Err(format!("unexpected {:?} {stdout} {stderr}", output.status)),
    }
}

#[test]
fn built_guard_matches_fixture_cases() {
    let root = tree();
    let root_text = root.to_str().unwrap();
    let context = json!({
        "wiki_dir": format!("{root_text}/vault"),
        "state_file": format!("{root_text}/state/state.json"),
        "report_state_file": format!("{root_text}/report/report.json"),
        "limits": {"private_folder": "wiki/잠금", "never_send": ["**/*계약*"]},
    });
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures/editor-guard.jsonl");
    let mut failures = Vec::new();
    for line in fs::read_to_string(fixture).unwrap().lines() {
        let mut case: Value = serde_json::from_str(line).unwrap();
        fill(&mut case, root_text);
        let got = verdict(&guard(&case["event"], &context));
        let expected = match (case["allow"].as_bool().unwrap(), case["listing"].as_array()) {
            (false, _) => Err("deny".to_string()),
            (true, None) => Ok(None),
            (true, Some(entries)) => Ok(Some(
                shlex::try_join(
                    ["ls", "-d", "--"]
                        .into_iter()
                        .chain(entries.iter().map(|e| e.as_str().unwrap())),
                )
                .unwrap(),
            )),
        };
        if got != expected {
            failures.push(format!("{}: {got:?} != {expected:?}", case["name"]));
        }
    }
    fs::remove_dir_all(&root).unwrap();
    assert!(failures.is_empty(), "{failures:#?}");
}

#[test]
fn malformed_input_or_context_is_denied() {
    let event = json!({"tool_name":"Bash","tool_input":{"command":"wiki lint"},"cwd":"/"});
    let context = json!({"wiki_dir":"/x","state_file":"/x/s.json","limits":{},"added_later":1});
    assert_eq!(verdict(&guard(&event, &context)), Ok(None));
    assert_eq!(
        verdict(&guard(
            &event,
            &json!({"wiki_dir":"/x","state_file":"/x/s.json"})
        )),
        Err("deny".into())
    );
    assert_eq!(
        verdict(&guard(&json!("not an event"), &context)),
        Err("deny".into())
    );
}

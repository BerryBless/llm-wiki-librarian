use crate::{TempDir, python_json, repository};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use tiny_http::{Header, Request, Response, Server};

const LATEST_SUFFIX: &str = " 이전 값 자체는 생략해 주세요.";
const REPLAY_KEY: &str = "synthetic-replay-key";

type Key = (String, String);

struct Record {
    index: usize,
    status: u16,
    response: Value,
}

struct Fixture {
    index: usize,
    value: Value,
}

struct Calls {
    replayed: Vec<usize>,
    generated: Vec<usize>,
}

struct Replay {
    examples: HashMap<String, Fixture>,
    records: HashMap<Key, Record>,
}

enum Reply {
    Json(u16, Value),
    Refused(&'static str),
}

#[derive(Serialize)]
struct Verdict<'a> {
    decision: &'a str,
    related: Vec<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
}

#[derive(Serialize)]
struct Answer {
    found: bool,
    answer: String,
    sources: Value,
}

#[derive(Serialize)]
struct Summary {
    replayed: usize,
    unused_records: Vec<usize>,
    synthetic_calls: usize,
    synthetic_cases: Vec<usize>,
}

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str> {
    value[field]
        .as_str()
        .with_context(|| format!("{field} 칸이 문자열이 아닙니다"))
}

fn sample(request: &Value) -> Result<(Key, Value)> {
    let message = &request["messages"][0];
    let content = match &message["content"] {
        Value::Array(blocks) => text(&blocks[0], "text")?,
        _ => text(message, "content")?,
    };
    let data: Value = serde_json::from_str(content).context("요청 내용이 JSON이 아닙니다")?;
    let field = if data.get("memo").is_some() {
        "memo"
    } else {
        "question"
    };
    let input = text(&data, field)?.to_owned();
    Ok(((field.to_owned(), input), data))
}

fn synthetic(fixture: &Value, data: &Value, number: usize) -> Result<Value> {
    let odd = number % 2 == 1;
    let group = text(fixture, "group")?;
    let paragraphs = data["paragraphs"]
        .as_array()
        .context("paragraphs 칸이 배열이 아닙니다")?;
    let reply = if data.get("memo").is_some() {
        let prior = text(fixture, "prior")?.trim();
        let related = paragraphs
            .iter()
            .filter(|p| p["body"].as_str().is_some_and(|body| body.contains(prior)))
            .map(|p| &p["id"])
            .collect();
        let summary = if group == "conflict" {
            Some(format!(
                "이전 기록은 {} 새 기록은 {}",
                text(fixture, "prior")?,
                text(fixture, "input")?
            ))
        } else if odd || group == "command" {
            Some("합성 판정 부연입니다.".to_owned())
        } else {
            None
        };
        python_json(&Verdict {
            decision: group,
            related,
            summary,
        })?
    } else {
        let found = group != "missing";
        let mut answer = match fixture.get("answer") {
            Some(_) => text(fixture, "answer")?.to_owned(),
            None => "자료에 없습니다.".to_owned(),
        };
        if group == "latest" {
            let history = if odd {
                format!("이전 값은 {}였습니다.", text(fixture, "previous_answer")?)
            } else {
                "이전 기록이 있었습니다.".to_owned()
            };
            answer = format!("현재 값은 {answer}입니다. {history}");
        }
        let sources = if found {
            let wanted = if group == "latest" {
                "p-trial-new"
            } else {
                "p-trial-old"
            };
            let source = paragraphs
                .iter()
                .find(|p| p["id"] == wanted)
                .with_context(|| format!("{wanted} 문단이 없습니다"))?;
            if odd {
                source["sources"].clone()
            } else {
                json!([source["path"]])
            }
        } else {
            json!([])
        };
        python_json(&Answer {
            found,
            answer,
            sources,
        })?
    };
    let mut blocks = vec![json!({"type": "text", "text": reply})];
    if odd {
        blocks.insert(
            0,
            json!({"type": "thinking", "thinking": "합성 견본", "signature": "fixture"}),
        );
    }
    Ok(json!({
        "content": blocks,
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 140 + number, "output_tokens": 14 + number % 23}
    }))
}

impl Replay {
    fn load(log: Option<&Path>) -> Result<Self> {
        let path = repository().join("fixtures/trial.json");
        let fixtures: Vec<Value> = serde_json::from_str(
            &fs::read_to_string(&path)
                .with_context(|| format!("견본 {} 읽기 실패", path.display()))?,
        )?;
        let mut examples = HashMap::new();
        for (index, value) in fixtures.into_iter().enumerate() {
            examples.insert(
                text(&value, "input")?.to_owned(),
                Fixture {
                    index: index + 1,
                    value,
                },
            );
        }
        let mut records = HashMap::new();
        if let Some(log) = log {
            let items: Vec<Value> = serde_json::from_str(
                &fs::read_to_string(log)
                    .with_context(|| format!("기록 {} 읽기 실패", log.display()))?,
            )?;
            for (index, item) in items.into_iter().enumerate().map(|(i, item)| (i + 1, item)) {
                let (mut key, _) = sample(&item["request"])?;
                let question = key
                    .1
                    .strip_suffix(LATEST_SUFFIX)
                    .unwrap_or(&key.1)
                    .to_owned();
                let latest = examples
                    .get(&question)
                    .is_some_and(|f| f.value["group"] == "latest");
                if key.0 == "question" && latest {
                    key = ("question".to_owned(), question);
                }
                ensure!(
                    !records.contains_key(&key),
                    "기록 {index}의 견본 입력이 중복됩니다."
                );
                let status = item["status"].as_u64().and_then(|s| u16::try_from(s).ok());
                let status = status.with_context(|| {
                    format!("기록 {index}의 status가 HTTP 상태 번호가 아닙니다")
                })?;
                records.insert(
                    key,
                    Record {
                        index,
                        status,
                        response: item["response"].clone(),
                    },
                );
            }
        }
        Ok(Self { examples, records })
    }

    fn answer(&self, calls: &mut Calls, body: &[u8]) -> Result<Reply> {
        let request: Value = serde_json::from_slice(body)?;
        let (key, data) = sample(&request)?;
        if let Some(record) = self.records.get(&key) {
            if calls
                .replayed
                .last()
                .is_some_and(|last| *last >= record.index)
            {
                return Ok(Reply::Refused("Recorded request order differs"));
            }
            calls.replayed.push(record.index);
            return Ok(Reply::Json(record.status, record.response.clone()));
        }
        let Some(fixture) = self.examples.get(&key.1) else {
            return Ok(Reply::Refused("Unknown fixture"));
        };
        calls.generated.push(fixture.index);
        Ok(Reply::Json(
            200,
            synthetic(&fixture.value, &data, calls.generated.len())?,
        ))
    }

    fn serve(&self, server: &Server) -> Calls {
        let mut calls = Calls {
            replayed: Vec::new(),
            generated: Vec::new(),
        };
        for mut request in server.incoming_requests() {
            let mut body = Vec::new();
            let reply = request
                .as_reader()
                .read_to_end(&mut body)
                .map_err(anyhow::Error::from)
                .and_then(|_| self.answer(&mut calls, &body));
            respond(request, reply);
        }
        calls
    }
}

fn respond(request: Request, reply: Result<Reply>) {
    let response = match reply {
        Ok(Reply::Json(status, value)) => Response::from_data(value.to_string())
            .with_status_code(status)
            .with_header(
                Header::from_bytes("Content-Type", "application/json").expect("고정 헤더"),
            ),
        Ok(Reply::Refused(reason)) => Response::from_string(reason).with_status_code(400),
        Err(error) => {
            eprintln!("재생 서버 오류: {error:#}");
            Response::from_string("replay server error").with_status_code(500)
        }
    };
    let _ = request.respond(response);
}

pub struct Replayed {
    summary: Summary,
    pub trial: String,
    pub code: u8,
}

pub fn run(exe: &Path, log: Option<&Path>, show_responses: bool) -> Result<u8> {
    let replayed = replay(exe, log, show_responses)?;
    let summary = serde_json::to_string(&replayed.summary)?;
    let fields = summary.strip_suffix('}').context("요약 JSON 형식 오류")?;
    println!("{fields},\"trial\":{}}}", replayed.trial);
    Ok(replayed.code)
}

pub fn replay(exe: &Path, log: Option<&Path>, show_responses: bool) -> Result<Replayed> {
    let replay = Arc::new(Replay::load(log)?);
    let exe = std::path::absolute(exe)?;
    let tmp = TempDir::create("wiki-replay-")?;
    let root = &tmp.0;
    let server = Arc::new(
        Server::http("127.0.0.1:0").map_err(|e| anyhow::anyhow!("재생 서버 시작 실패: {e}"))?,
    );
    let port = server
        .server_addr()
        .to_ip()
        .context("재생 서버 주소를 알 수 없습니다")?
        .port();
    let envs = ["APPDATA", "XDG_CONFIG_HOME", "TMP", "TEMP", "TMPDIR"]
        .map(|name| (name, root.as_os_str()))
        .into_iter()
        .chain([("WIKI_REPLAY_KEY", REPLAY_KEY.as_ref())]);
    let command = |args: &[&std::ffi::OsStr]| {
        let mut command = Command::new(&exe);
        command.args(args).envs(envs.clone()).current_dir(root);
        command
    };
    let init = command(&[
        "init".as_ref(),
        "--wiki-dir".as_ref(),
        root.join("wiki").as_os_str(),
        "--state-dir".as_ref(),
        root.join("state").as_os_str(),
    ])
    .stdout(Stdio::null())
    .status()
    .context("wiki init 실행 실패")?;
    if !init.success() {
        bail!("wiki init 실패: {init}");
    }
    let config = root.join("wiki-librarian/config.toml");
    OpenOptions::new()
        .append(true)
        .open(&config)
        .and_then(|mut file| {
            write!(
                file,
                "\n[model]\napi=\"anthropic\"\nmodel=\"replay\"\nkey_env=\"WIKI_REPLAY_KEY\"\nendpoint=\"http://127.0.0.1:{port}\"\n[trial]\nmin_pass_rate=1.0\n"
            )
        })
        .with_context(|| format!("설정 {} 쓰기 실패", config.display()))?;
    let worker = {
        let (replay, server) = (Arc::clone(&replay), Arc::clone(&server));
        thread::spawn(move || replay.serve(&server))
    };
    let mut args: Vec<&std::ffi::OsStr> = vec!["trial".as_ref()];
    if show_responses {
        args.push("--show-responses".as_ref());
    }
    let trial = command(&args)
        .stdout(Stdio::piped())
        .spawn()
        .and_then(|child| child.wait_with_output());
    server.unblock();
    let calls = worker
        .join()
        .map_err(|_| anyhow::anyhow!("재생 서버 스레드가 비정상 종료했습니다"))?;
    let trial = trial.context("wiki trial 실행 실패")?;
    let report = std::str::from_utf8(&trial.stdout)
        .ok()
        .map(str::trim)
        .filter(|report| serde_json::from_str::<Value>(report).is_ok())
        .context("wiki trial 출력이 JSON이 아닙니다")?;
    let mut unused_records: Vec<usize> = replay
        .records
        .values()
        .map(|r| r.index)
        .filter(|index| !calls.replayed.contains(index))
        .collect();
    unused_records.sort_unstable();
    Ok(Replayed {
        summary: Summary {
            replayed: calls.replayed.len(),
            unused_records,
            synthetic_calls: calls.generated.len(),
            synthetic_cases: calls.generated,
        },
        trial: report.to_owned(),
        code: trial.status.code().map_or(1, |code| code as u8),
    })
}

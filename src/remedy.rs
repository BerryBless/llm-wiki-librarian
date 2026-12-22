use super::*;

#[derive(Debug, Clone, Copy)]
pub enum Fix {
    ReservedMarkup,
    Sensitive,
    Topic,
    PrivateTopic,
    Evidence,
    CurrentParagraph,
    PrivateTarget,
    PublicTarget,
    AmbiguousParagraph,
    ReturnedKey,
    Superseded,
    SupersededRetraction,
    Retracted,
    RetractedReplacement,
    ExternalReplacement,
    ExternalRetraction,
    Owner,
    Busy,
    Librarian,
    BodyFile,
    AttachmentVisibility,
    Video,
    OversizedAttachment,
    PrivateFolder,
    Usage,
    Init,
    Config,
    Held,
    Editor,
    Memo,
    Ask,
    References,
    Run,
    Protect,
    ExternalEdit,
    Trial,
    Restore,
    Export,
    Import,
    EmptyState,
    Command,
    Isolation,
    Connect,
    Auth,
    Request,
    Forbidden,
    MissingModel,
    Refused,
    Truncated,
    Rate,
    Unavailable,
    Timeout,
    Response,
    Key,
    Store,
    StorePrivate,
    StorePublic,
    StoreApproval,
    StoreReady,
    StoreSend,
    StoreMismatch,
    StoreCount,
    StoreSize,
}
impl Fix {
    pub(super) fn text(self) -> &'static str {
        match self {
            Self::ExternalEdit => "외부 수정 처리 뒤 다시 처리됩니다",
            Self::ReservedMarkup => {
                "본문의 사서 관리 표식과 ^p- 블록 참조를 지우고, 대체 대상은 --replaces에 지정하십시오."
            }
            Self::CurrentParagraph => {
                "wiki ask로 현재 문단 번호를 다시 확인하고 --replaces나 --retracts에 한 번씩 지정하십시오. --replaces에는 wiki memo가 돌려준 file 값도 적을 수 있습니다."
            }
            Self::PrivateTarget => "--private를 붙이십시오.",
            Self::PublicTarget => "--private를 빼십시오.",
            Self::Superseded => {
                "wiki ask --history에서 replaced_by를 따라 현재 문단 번호를 찾아 --replaces에 지정하십시오."
            }
            Self::SupersededRetraction => {
                "wiki ask --history에서 replaced_by를 따라 현재 문단 번호를 찾아 --retracts에 지정하십시오."
            }
            Self::Retracted => "이미 철회됐습니다. 할 일 없음.",
            Self::RetractedReplacement => {
                "철회된 문단은 대체할 수 없습니다. --replaces 없이 새 메모로 올리십시오."
            }
            Self::ExternalRetraction => {
                "외부 메모는 철회할 수 없습니다. 기존 서술과 다르면 --retracts 없이 사실을 올리십시오."
            }
            Self::ExternalReplacement => {
                "--replaces 없이 외부 메모를 올리십시오. 기존 서술과 충돌하면 정리 제안으로 보류됩니다."
            }
            Self::Owner => {
                "담당 기기에서 실행하십시오. 담당을 옮길 때는 이전 사서를 중지하고 동기화를 확인한 뒤 새 기기에서 wiki claim을 실행하십시오."
            }
            Self::Busy => {
                "실행 중인 작업이 끝난 뒤 다시 실행하십시오. wiki serve가 실행 중이면 먼저 종료하십시오."
            }
            Self::Librarian => {
                "config.toml의 [librarians]에 등록된 이름을 사용하거나 사서 지정 옵션을 생략하십시오."
            }
            Self::AmbiguousParagraph => {
                "wiki ask --history에서 같은 번호가 나온 문서 경로를 확인하고 중복된 사본을 정리하십시오."
            }
            Self::ReturnedKey => {
                "모델 서버가 인증 헤더를 답변에 포함하는 원인을 확인하고 노출된 열쇠를 교체하십시오."
            }
            Self::Sensitive => "민감정보를 메모에서 지우거나 가리고 다시 등록하십시오.",
            Self::Topic => {
                "wiki ask 결과에 나오는 주제 문서 경로를 --topic에 글자 그대로 지정하거나 --topic을 빼고 다시 올리십시오."
            }
            Self::PrivateTopic => "공개 문서에 올릴 내용이면 --public을 쓰십시오.",
            Self::Evidence => {
                "--evidence에 확인한 근거를, --body 또는 --body-file에 남길 사실을 적으십시오."
            }
            Self::BodyFile => {
                "읽을 수 있는 UTF-8 글 파일을 --body-file로 지정하거나 --body로 본문을 입력하십시오."
            }
            Self::Usage => "wiki --help 또는 해당 하위 명령의 --help에서 인자를 확인하십시오.",
            Self::AttachmentVisibility => attachments::PRIVACY_RULE,
            Self::Video => "볼트 밖에 두고 경로를 본문에 적으십시오.",
            Self::OversizedAttachment => "줄이지 말고 볼트 밖에 두고 경로를 본문에 적으십시오.",
            Self::PrivateFolder => {
                "설정 [limits] private_folder를 리눅스 서버와 같은 값으로 두십시오."
            }
            Self::Init => {
                "wiki init --wiki-dir <위키> --state-dir <별도 상태 폴더>로 쓰기 가능한 위치를 지정하십시오."
            }
            Self::Config => {
                "config.toml에서 오류에 표시된 설정을 docs/config.md에 맞게 수정하십시오."
            }
            Self::Held => {
                "wiki held 목록에서 보류 이름을 확인하고 오류에 표시된 원인을 해결하십시오."
            }
            Self::Editor => "편집자 명령의 인자와 오류에 표시된 파일 경로 및 권한을 확인하십시오.",
            Self::Memo => {
                "제목·근거·본문과 첨부 파일을 확인하십시오. 민감한 내용은 지우고 동영상·대용량 파일은 볼트 밖에 두십시오."
            }
            Self::Ask => {
                "민감정보 없는 질문을 입력하고 위키 문서와 검색 색인 폴더를 읽을 수 있는지 확인하십시오."
            }
            Self::References => {
                "상태 폴더의 runs/references/counts.json 내용과 읽기·쓰기 권한을 확인하십시오."
            }
            Self::Protect => "담당 기기의 보호 기준과 사본, 보류 폴더의 쓰기 권한을 확인하십시오.",
            Self::Run => {
                "실패한 메모의 근거·대상 문서·원자료 링크 및 상태 폴더의 쓰기 권한을 확인하고 다시 실행하십시오."
            }
            Self::Trial => {
                "사용할 [model] 절을 지정하고 실패한 견본의 판정 형식을 확인한 뒤 wiki trial을 다시 실행하십시오."
            }
            Self::Restore => {
                "보관된 회차를 지정하고 이후에 바뀐 파일이나 보류 메모를 확인한 뒤 --dry-run으로 확인하십시오."
            }
            Self::Export => {
                "진행 중인 사서 작업을 마치고 위키와 상태 폴더 밖의 새 tar 파일명을 --out에 지정하십시오."
            }
            Self::Import => {
                "wiki export로 만든 온전한 tar 파일을 --from에 지정하고 비어 있는 상태 폴더를 사용하십시오."
            }
            Self::EmptyState => {
                "기존 상태를 보존하고 config.toml의 state_dir를 새 빈 폴더로 지정하십시오."
            }
            Self::Command => {
                "설정의 command 실행 파일과 인자를 확인하고 이 기기에서 실행할 수 있도록 설치하십시오."
            }
            Self::Isolation => {
                "도구·플러그인·MCP·훅을 끄고 자가 확인에 응답하는 명령을 지정하십시오. Claude는 model-claude.toml을 사용하십시오."
            }
            Self::Connect => {
                "endpoint의 주소와 포트를 확인하고 호환 서버를 시작한 뒤 다시 실행하십시오."
            }
            Self::Auth => "설정 폴더의 .env에서 key_env가 가리키는 열쇠가 유효한지 확인하십시오.",
            Self::Rate => "서버의 호출 한도와 할당량을 확인하고 대기한 뒤 다시 실행하십시오.",
            Self::Unavailable => "모델 서버 상태를 확인하고 복구 뒤 다시 실행하십시오.",
            Self::Request => {
                "서버가 지원하는 모델 이름, effort와 구조화 출력 지원 여부를 확인하십시오."
            }
            Self::Forbidden => "해당 열쇠에 지정한 모델을 호출할 권한이 있는지 확인하십시오.",
            Self::MissingModel => "endpoint 주소와 사용할 수 있는 모델 ID를 확인하십시오.",
            Self::Refused => "모델이 거부한 입력과 근거를 검토한 뒤 요청을 수정하십시오.",
            Self::Truncated => {
                "입력을 짧은 근거 단위로 나누거나 effort를 낮춘 뒤 다시 실행하십시오."
            }
            Self::Timeout => {
                "서버 상태와 부하를 확인한 뒤 다시 실행하십시오. 처리 중인 메모는 대기함에 남습니다."
            }
            Self::Response => {
                "모델이 요청한 JSON 객체 하나를 반환하는지 확인하십시오. OpenAI 호환 서버는 choices[0].message.content에, Anthropic 서버는 content의 text 블록에 담아야 합니다."
            }
            Self::Key => {
                "설정 폴더의 .env 항목 또는 같은 이름의 환경 변수를 확인하십시오. 리눅스에서는 .env를 본인 소유로 두고 chmod 600을 적용하십시오."
            }
            Self::Store => "wiki store status로 보관소 설정, rclone과 승인 상태를 확인하십시오.",
            Self::StorePrivate | Self::StoreSize => "볼트 밖에 두고 경로를 본문에 적으십시오.",
            Self::StorePublic => attachments::PRIVACY_RULE,
            Self::StoreApproval => {
                "사용자가 터미널에서 wiki store approve를 직접 실행해야 합니다. 에이전트가 대신 실행하지 마십시오."
            }
            Self::StoreReady => "wiki store status로 확인하십시오.",
            Self::StoreSend => "원인을 고친 뒤 같은 명령을 다시 실행하십시오.",
            Self::StoreMismatch => "wiki store verify로 확인하고 사용자에게 알리십시오.",
            Self::StoreCount => "wiki store plan으로 묶음 보관을 쓰십시오.",
        }
    }

    fn tool_text(self) -> &'static str {
        match self {
            Self::Usage => "tools/list에 나온 이 도구의 입력 칸과 설명을 확인하십시오.",
            Self::CurrentParagraph => {
                "wiki_ask로 현재 문단 번호를 다시 확인하고 replaces나 retracts에 한 번씩 적으십시오. replaces에는 wiki_memo가 돌려준 receipt 값도 적을 수 있습니다."
            }
            Self::Superseded => {
                "wiki_ask를 history: true로 불러 replaced_by를 따라 현재 문단 번호를 찾아 replaces에 적으십시오."
            }
            Self::SupersededRetraction => {
                "wiki_ask를 history: true로 불러 replaced_by를 따라 현재 문단 번호를 찾아 retracts에 적으십시오."
            }
            Self::RetractedReplacement => {
                "철회된 문단은 대체할 수 없습니다. replaces 없이 새 메모로 올리십시오."
            }
            Self::Topic => {
                "wiki_ask 결과에 나오는 주제 문서 경로를 topic에 글자 그대로 적거나 topic을 빼고 다시 올리십시오."
            }
            Self::PrivateTopic => "공개 문서에 올릴 내용이면 private를 false로 하십시오.",
            Self::Evidence => "evidence에 확인한 근거를, body에 남길 사실을 적으십시오.",
            Self::ReservedMarkup => {
                "본문의 사서 관리 표식과 ^p- 블록 참조를 지우고, 대체 대상은 replaces에 적으십시오."
            }
            Self::PrivateTarget => "private를 true로 하십시오.",
            Self::PublicTarget => "private를 빼거나 false로 하십시오.",
            Self::AttachmentVisibility => {
                "회사·고객의 문서, 도면, 계약서, 개인정보나 비밀값이 보이는 것은 private: true. 직접 만든 다이어그램, 시험 결과 화면, 위키·사서 화면은 private: false."
            }
            Self::AmbiguousParagraph => {
                "wiki_ask를 history: true로 불러 같은 번호가 나온 문서 경로를 확인하고 Rocky 서버 운영자에게 알리십시오."
            }
            Self::Busy => "실행 중인 사서 작업이 끝난 뒤 다시 부르십시오.",
            Self::Config
            | Self::Held
            | Self::Init
            | Self::Owner
            | Self::Librarian
            | Self::Store
            | Self::StoreReady
            | Self::StoreMismatch
            | Self::StoreCount
            | Self::StoreApproval => "오류 내용을 Rocky 서버 운영자에게 알리십시오.",
            _ => self.text(),
        }
    }
}
#[derive(Debug)]
struct Issue {
    what: String,
    fix: Fix,
    advice: Option<String>,
}
impl std::fmt::Display for Issue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.what)
    }
}
impl std::error::Error for Issue {}
#[derive(Debug)]
pub struct ArgumentReason(pub &'static str);
impl std::fmt::Display for ArgumentReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}
impl std::error::Error for ArgumentReason {}
pub fn problem(what: impl Into<String>, fix: Fix) -> anyhow::Error {
    advised(what, fix, None)
}

pub fn argument_error(error: &clap::Error, command: Option<&str>) -> anyhow::Error {
    use clap::error::{ContextKind as C, ContextValue, ErrorKind as E};

    let context = |kind| error.get(kind).map(ToString::to_string).unwrap_or_default();
    let arg = context(C::InvalidArg);
    let (what, fix) = match error.kind() {
        E::ArgumentConflict => {
            let others: &[String] = match error.get(C::PriorArg) {
                Some(ContextValue::String(one)) => std::slice::from_ref(one),
                Some(ContextValue::Strings(many)) => many,
                _ => &[],
            };
            if matches!(others, [one] if one == &arg) {
                (
                    format!("{arg} 인자를 여러 번 지정했습니다"),
                    "중복된 인자를 한 번만 지정하십시오.".into(),
                )
            } else {
                let names: Vec<_> = std::iter::once(&arg)
                    .chain(others)
                    .filter_map(|arg| arg.split_whitespace().next())
                    .collect();
                (
                    format!("함께 쓸 수 없는 인자입니다: {}", names.join(", ")),
                    "함께 쓸 수 없는 인자를 빼고 다시 실행하십시오.".into(),
                )
            }
        }
        E::UnknownArgument => (
            format!("알 수 없는 인자입니다: {arg}"),
            format!(
                "해당 인자를 빼거나 {} --help에서 인자 이름을 확인하십시오.",
                command
                    .filter(|s| !s.starts_with('-'))
                    .map_or("wiki".into(), |s| format!("wiki {s}"))
            ),
        ),
        E::InvalidSubcommand => (
            format!(
                "알 수 없는 하위 명령입니다: {}",
                context(C::InvalidSubcommand)
            ),
            "wiki --help에서 하위 명령 이름을 확인하십시오.".into(),
        ),
        E::MissingRequiredArgument => (
            format!("필수 인자가 빠졌습니다: {arg}"),
            match command {
                Some("editor-notice") => {
                    "요약 본문은 --file과 --body 중 하나로 지정하십시오.".into()
                }
                _ => format!("누락된 인자를 지정하십시오: {arg}"),
            },
        ),
        E::ValueValidation
            if let Some(reason) = std::error::Error::source(error)
                .and_then(|source| source.downcast_ref::<ArgumentReason>()) =>
        {
            (format!("{arg}에 유효한 값이 필요합니다"), reason.0.into())
        }
        E::InvalidValue | E::ValueValidation => {
            let values = context(C::ValidValue);
            let fix = if values.is_empty() {
                format!("{arg}에 형식에 맞는 값을 지정하십시오.")
            } else {
                format!("{arg}에 다음 값 중 하나를 지정하십시오: {values}")
            };
            (format!("{arg}에 유효한 값이 필요합니다"), fix)
        }
        E::DisplayHelpOnMissingArgumentOrSubcommand | E::MissingSubcommand => (
            "하위 명령이 빠졌습니다".into(),
            "wiki --help에서 하위 명령을 골라 지정하십시오.".into(),
        ),
        _ => return problem(error.to_string(), Fix::Usage),
    };
    advised(what, Fix::Usage, Some(fix))
}
pub fn advised(what: impl Into<String>, fix: Fix, advice: Option<String>) -> anyhow::Error {
    Issue {
        what: what.into(),
        fix,
        advice,
    }
    .into()
}
pub fn assign(e: anyhow::Error, fix: Fix) -> anyhow::Error {
    if e.is::<Issue>() {
        e
    } else {
        problem(format!("{e:#}"), fix)
    }
}
pub fn details(e: &anyhow::Error, fallback: Fix) -> Value {
    render(e, fallback, Fix::text)
}

pub fn tool_details(e: &anyhow::Error, fallback: Fix) -> Value {
    render(e, fallback, Fix::tool_text)
}

fn render(e: &anyhow::Error, fallback: Fix, text: fn(Fix) -> &'static str) -> Value {
    let issue = e.downcast_ref::<Issue>();
    let fix = issue
        .and_then(|v| v.advice.as_deref())
        .unwrap_or_else(|| text(issue.map_or(fallback, |v| v.fix)));
    json!({"what":e.to_string(),"fix":fix})
}

pub fn issue(e: &anyhow::Error) -> bool {
    e.is::<Issue>()
}

pub fn invalid_response(e: &anyhow::Error) -> bool {
    e.downcast_ref::<Issue>()
        .is_some_and(|i| matches!(i.fix, Fix::Response))
}

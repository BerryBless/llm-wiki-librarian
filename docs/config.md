# 사서 설정

윈도우에서는 `%APPDATA%\wiki-librarian\config.toml`, 리눅스에서는 `$XDG_CONFIG_HOME/wiki-librarian/config.toml`을 읽습니다. 리눅스 기본 설정 폴더는 `~/.config`입니다. 경로는 기기에 맞게 지정합니다. 실행 시각은 타이머나 작업 스케줄러에서 정합니다.

보호 기준은 `state_dir/protect/manifest.json`에 저장합니다. 담당 기기의 시험 환경에서 serve를 멈추고 `wiki protect accept SCHEMA.md`를 실행하면 지정한 파일의 현재 판을 기준으로 인정합니다. `init`, `check`, `accept`는 모두 `--dry-run`을 지원합니다.

## 최상위

| 칸 | 예시 | 용도 |
|---|---|---|
| `wiki_dir` | `"/srv/wiki/vault/LLM-Wiki"` | 위키 폴더. wiki와 index.md가 있어야 합니다. |
| `state_dir` | `"/srv/wiki/state"` | 위키와 겹치지 않는 이 기기의 절대 경로입니다. |
| `vault_root` | `"/srv/wiki/vault"` | 위키를 포함하는 기존 볼트 폴더의 절대 경로입니다. `[editor]` 또는 `[report]`를 설정할 때 필요합니다. |

## ask

| 칸 | 예시 | 용도 |
|---|---|---|
| `remote` | `"wiki-server"` | 데스크톱에서 `ask`, `references`, `held`, `requeue`, `editor-record`, `editor-report`를 실행할 SSH 대상입니다. |
| `remote_wiki` | `"/home/user/.local/bin/wiki"` | 원격 실행 파일의 절대 경로입니다. 원격 조회를 쓸 때 두 칸을 함께 지정합니다. |

## update

| 칸 | 예시 | 용도 |
|---|---|---|
| `bin_dir` | `"~/.local/bin"` | 실행 파일 설치 폴더. 기본값은 사용자 홈의 .local/bin입니다. |
| `repo` | `"BerryBless/llm-wiki-librarian"` | 배포 파일을 받는 GitHub 소유자/저장소입니다. |
| `syncthing_folder` | `"llm-wiki"` | 데스크톱의 `wiki_dir`에 연결된 Syncthing 받기만 공유 ID입니다. 생략하면 로컬 변경 처리가 꺼집니다. 대기함은 별도 양방향 공유로 설정합니다. |

## limits

| 칸 | 예시 | 용도 |
|---|---|---|
| `never_send` | `[]` | 모델에 본문을 보내지 않을 경로의 glob 목록입니다. |
| `private_folder` | `"wiki/비공개"` | 비공개 문서를 보관할 wiki/ 아래 폴더. 생략하면 사용하지 않습니다. |
| `max_file_bytes` | `1048576` | 첨부 파일과 PDF의 크기 상한입니다. 단위는 바이트입니다. |
| `max_topic_chars` | `30000` | 1 이상의 정수입니다. 현재 문단 본문 글자 수의 합이 이 값을 넘으면 lint와 하루 점검에서 큰 문서로 보고합니다. 대체·철회된 문단과, `wiki-p` 표지 없이 모든 줄이 `- [이름](raw 경로)` 링크뿐인 출처 목록은 제외합니다. |
| `judge_chars` | `4000` | 모델 판정 입력의 최대 글자 수입니다. |
| `ask_chars` | `4000` | 검색 문단과 출처에 쓰는 최대 글자 수입니다. |
| `placement_min_overlap` | `0.6` | 기존 문서로 배치할 최소 검색어 일치 비율입니다. 0보다 크고 1 이하입니다. |
| `held_days` | 없음(끔) | 1부터 36500까지의 정수(일)입니다. 적으면 사서 회차가 이 일수보다 오래된 보류 메모를 첨부와 함께 지웁니다. 기준은 `wiki held`에 보이는 보류 시각(`held_at`, 보류 사유 파일을 쓴 시각)입니다. "외부 수정 · "으로 시작하는 보류, 사유 파일이 없는 보류, 하위 폴더, 사서가 붙이는 이름 형식(`날짜8자리-시각15자리-….md`)이 아닌 파일은 지우지 않습니다. `wiki run --dry-run`의 `purge`에 지울 목록이 나옵니다. 지운 것과 실패는 `<state_dir>/purged.jsonl`에 남고 `사서 현황.md`의 "최근 7일"에 건수가 나옵니다. |
| `external_topic` | `"wiki/외부 메모.md"` | 관련 문서가 없는 외부 메모를 모으는 공개 문서입니다. |

## backup

| 칸 | 예시 | 용도 |
|---|---|---|
| `remote` | `""` | 원격 백업 경로. 비우면 로컬 사본만 보관합니다. |

## store

메모 첨부 가운데 동영상과 `max_file_bytes`를 넘는 파일을 볼트 밖 보관소로 보냅니다. 메모에는 위치만 남습니다. 올리는 기기에만 설정합니다.

| 칸 | 예시 | 용도 |
|---|---|---|
| `remote` | `"remote:wiki-librarian-store"` | 큰 첨부와 동영상을 보관할 rclone 원격의 전용 폴더입니다. 생략하면 보관소를 쓰지 않고 큰 첨부를 거부합니다. `[backup] remote`와 겹칠 수 없습니다. |
| `link_template` | `"https://drive.google.com/file/d/{id}/view"` | 메모에 붙일 열기 주소의 틀입니다. `{id}`는 보관소가 알려 준 파일 ID로 바뀝니다. 생략하면 주소를 붙이지 않습니다. |
| `max_bytes` | `1073741824` | 보관소로 보낼 파일 하나의 크기 상한입니다. 단위는 바이트입니다. |
| `max_per_memo` | `5` | 메모 한 건이 보관소로 보낼 수 있는 파일 수입니다. 1 이상의 정수입니다. |
| `timeout_secs` | `600` | 파일 하나의 전송 제한 시간입니다. 넘으면 실패로 처리합니다. |

## trial

| 칸 | 예시 | 용도 |
|---|---|---|
| `min_pass_rate` | `0.0` | 합성 시험 최소 통과율로 0부터 1까지입니다. |

## model

| 칸 | 예시 | 용도 |
|---|---|---|
| `name` | `"claude"` | 실행 기록에 표시할 이름입니다. |
| `command` | `["claude", "-p"]` | 표준 입출력 모델 실행 인자 배열입니다. 주소 방식과 함께 쓸 수 없습니다. 도구 차단을 통과하는 예는 model-claude.toml에 있습니다. |
| `api` | `"anthropic"` | 주소 방식의 API 종류입니다. 생략하면 OpenAI 호환 서버를 사용합니다. |
| `model` | `"claude-sonnet-5-5"` | 주소 방식의 서버 모델 이름입니다. |
| `endpoint` | `"http://127.0.0.1:8080/v1"` | 서버 주소입니다. Anthropic은 기본 주소를 사용할 수 있습니다. |
| `endpoint_env` | `"LOCAL_LLM_BASE_URL"` | 서버 주소를 읽을 환경 변수 이름입니다. endpoint와 함께 지정할 수 없습니다. |
| `effort` | `"low"` | Anthropic의 추론 강도입니다. |
| `key_env` | `"ANTHROPIC_API_KEY"` | 인증 값을 읽을 환경 변수 이름입니다. 비밀값은 설정에 적지 않습니다. |
| `fallback` | `[model.fallback]` 절 | 보조 모델입니다. 형식은 [model]과 같고, 그 안에 다시 `fallback`을 둘 수 없습니다. 주 모델이 연결 실패·시간 초과·형식 오류로 답하지 못하면 같은 요청을 보조 모델로 한 번 보냅니다. 넘어간 호출은 회차 기록 `usage`에 `{"fallback": 보조 이름, "main_error": 사유}`로 남고, 실행 기록의 모델 이름은 `주 이름, 보조 보조 이름`입니다. |

## librarians.infra

| 칸 | 예시 | 용도 |
|---|---|---|
| `scope` | `"wiki/인프라"` | 질문 사서가 찾을 폴더. writer의 범위는 wiki 전체입니다. |
| `guide` | `"서버와 배포 기록"` | 담당 폴더의 배치 안내입니다. |
| `model` | `{ api = "anthropic", model = "claude-sonnet-5-5", key_env = "ANTHROPIC_API_KEY" }` | 사서별 모델. 형식은 [model]과 같으며 생략하면 기본 모델을 씁니다. |

## editor

| 칸 | 예시 | 용도 |
|---|---|---|
| `dry_run` | `true` | 참이면 대기함 대신 편집자 상태 폴더에 메모를 저장합니다. |
| `state_file` | `"~/.local/state/wiki-editor/state.json"` | 위키 밖의 편집 기록 파일. 부모 폴더에 집계와 요약도 저장합니다. |
| `notice_dir` | `"1 PARA/노트"` | 위키 밖에 있는 기존 알림 폴더의 볼트 기준 상대 경로입니다. |
| `max_retracts_per_day` | `10` | 한국 날짜 기준 하루 철회 문단 수의 상한입니다. |

## editor.rules.broken_link

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `10` | 하루 메모 수 상한입니다. |

## editor.rules.large_document

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `false` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `2` | 하루 메모 수 상한입니다. |

## editor.rules.duplicate_title

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `5` | 하루 메모 수 상한입니다. |

## editor.rules.duplicate_hold

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 중복 보류 메모의 검토를 허용합니다. |
| `per_day` | `5` | 하루 메모 수 상한입니다. |

## editor.rules.missing_footer

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `10` | 하루 메모 수 상한입니다. |

## editor.rules.external_pile

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `10` | 하루 메모 수 상한입니다. |

## editor.rules.cleanup_proposal

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `1` | 생략하면 제한이 없습니다. 지정할 때는 1 이상입니다. |

## editor.rules.stale_state

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `20` | 하루 메모 수 상한입니다. |

## editor.rules.contradiction

| 칸 | 예시 | 용도 |
|---|---|---|
| `enabled` | `true` | 이 규칙의 메모 등록을 허용합니다. |
| `per_day` | `5` | 하루 메모 수 상한입니다. |

## report

`wiki editor-report`는 `vault_root` 아래에 프로젝트별 보고판을 만듭니다. 프로젝트 표의 설정 예시는 `config.example.toml`에 있습니다.

`[report]`가 없으면 프로젝트 점검·묻기의 프로젝트 칸·알림의 보고판 링크를 생략합니다. 로컬 `editor-report`는 오류를 내고 편집자는 보고판 단계를 건너뜁니다. 원격에서 실행하는 명령은 서버 설정을 따릅니다.

| 칸 | 기본값 | 용도 |
|---|---|---|
| `dir` | `1 PARA/프로젝트/위키 보고판` | 위키와 겹치지 않는 볼트 기준 상대 경로입니다. 위키의 상위 폴더도 제외합니다. |
| `state_file` | 편집자 상태 파일과 같은 폴더의 `report.json` | 태스크 번호와 상태, 사용자 판정 |
| `unclassified_alert` | 10 | 미분류 문단이 이 수 이상일 때 프로젝트 표 후보를 표시합니다. 1 이상의 정수입니다. |
| `done_hide_days` | 14 | 완료 후 기본 보기에 표시하는 일수입니다. 0 이상의 정수입니다. |
| `log_hours` | 24 | 허브에 표시하는 최근 변경 시간입니다. 1 이상의 정수입니다. |
| `unclassified.name` | 미분류 | 어느 프로젝트에도 속하지 않는 문단의 묶음 이름 |
| `unclassified.code` | ETC | 미분류 태스크의 코드 |

`[[report.projects]]`마다 파일명으로 쓸 수 있는 `name`, 영문 대문자 2~6자의 `code`, 한 줄 설명 `description`, 시작일 `start`(예시 `"2026-11-25"`), 문서 경로 배열 `docs`를 지정합니다. 이름과 코드는 미분류를 포함하여 각각 고유해야 합니다.

`docs`에 `wiki/문서.md`를 적으면 한 문서, `wiki/폴더/`를 적으면 그 아래 문서가 속합니다. 프로젝트 사이에 겹치는 경로는 대소문자를 구분하지 않고 검사합니다. 보호 문서를 지정하면 설정 오류입니다. 아직 존재하지 않는 문서는 보고판 실행 결과의 경고에서 확인할 수 있습니다.

선택 칸 `not_doing`과 `undecided`는 문자열 배열입니다. `[[report.projects.outside]]`마다 볼트 밖 자료의 대상 `what`, 위치 `where`, 상태 `state`, 다시 열 조건 `reopen`을 문자열로 적습니다.

`wiki memo --project "프로젝트 이름"`은 내부 메모에 프로젝트를 지정합니다. 그 기기에 `[report]`가 있으면 이름을 표와 대조하고 `project_checked: true`를 반환합니다. `[ask] remote`만 있으면 형식만 검사해 저장하고 `project_checked: false`를 반환합니다. 두 설정이 모두 없으면 오류를 냅니다.

서버 사서는 표에 없는 이름을 보류합니다. `wiki held`에서 사유를 확인한 뒤 이름을 고쳐 새로 올리거나, 서버 표에 프로젝트를 추가하고 `wiki requeue`로 다시 처리할 수 있습니다. 사서에 `[report]`가 있으면 프로젝트 지정을 생략한 대체 메모는 첫 대상 문단의 표식을 이어받습니다. 유효한 표식이 없으면 문서 경로로 분류합니다. 미분류 문단은 `wiki lint`의 `no_project`에서 확인합니다.

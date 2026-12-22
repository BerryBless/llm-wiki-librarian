# wiki — LLM 위키 사서 도구

LLM 위키(`LLM-Wiki`)에 지식을 올리고, 정리하고, 꺼내는 명령 하나입니다. 파세오 같은 에이전트 관리 도구에 의존하지 않습니다.

에이전트에게 이 저장소 주소와 함께 말하면 사내 리눅스 서버에 설치합니다([rocky-mcp/INSTALL.md](rocky-mcp/INSTALL.md)). "위키만 설치해줘"는 위키와 MCP 입구만, "사서 설치해줘"는 이미 깔린 위키에 상주 사서(모델은 Claude 구독 또는 Anthropic API 키)와, 구독이면 편집자를, 그냥 "설치해줘"는 둘 다 설치합니다. 에이전트가 PC에서 돌면 "서버는 `<계정>@<서버>`"처럼 SSH 대상을 함께 알려 주면 SSH로 들어가 설치합니다. PC에 개인 위키를 깔려면 "PC에 설치해줘"라고 하며, 이때는 [INSTALL.md](INSTALL.md)를 따릅니다.

이 문서는 호출하는 쪽의 시점에서 쓴 목표이자 완료 기준입니다. 아래에 적힌 대로 동작하면 완성입니다.

## 흐름

```
올리기                          정리                      묻기
세션 ──── wiki memo ────┐                             ┌── wiki ask ──── 세션
사용자 ── inbox/자료/ ──┼→ inbox → wiki run → wiki/ ←─┤
클라우드 AI ─ MCP 도구 ─┘     (우분투 타이머)          └── MCP 도구 ─── 클라우드 AI
```

위키(`wiki/`, `index.md`, `log.md`, 현황 문서)를 고치는 것은 `wiki run` 하나뿐입니다.

## 명령

모든 명령은 결과를 표준 출력에 JSON 한 덩어리로 냅니다. 실패하면 0이 아닌 종료 코드와 함께 `{"error": {"what": ..., "fix": ...}}`를 냅니다. `what`은 무엇이 틀렸는지, `fix`는 대신 무엇을 하면 되는지입니다.

### 올리기

```
wiki memo --title "우분투 동기화 방식" --evidence "ssh로 systemctl --user 조회" --body-file note.md
wiki memo --title "..." --evidence "..." --body "한 문단짜리 내용"
wiki memo ... --dry-run
wiki memo --title "우분투 빌드" --evidence "실행 확인" --body "우분투 빌드가 끝났습니다." --replaces p-1234
wiki memo --title "..." --evidence "..." --body "..." --attach capture.png --attach result.png --public
wiki memo --title "밸브 점검표" --evidence "현장 확인" --body "..." --private
wiki memo --title "에이전트 재시작 절차" --evidence "실행 확인" --body "..." --topic wiki/jenkins.md
```

대기함에 메모 파일 하나를 만듭니다. 파일명(`날짜-시각-호스트-제목.md`), 머리말(날짜, 호스트, 근거, 출처 구분), 대기함 위치는 명령이 정합니다. 머리말은 Obsidian이 속성으로 읽는 YAML입니다. 근거가 비었거나 민감정보 패턴에 걸리면 파일을 만들지 않고 이유를 알려 줍니다.

`--attach`는 검증 증거(화면 캡처 등)를 메모에 붙입니다. 사서와 모델은 첨부의 내용을 읽지 않으므로 무엇을 증명하는지는 본문에 적습니다. 비밀값이나 개인정보가 찍힌 캡처는 올리지 않습니다. 도구는 이것을 검사하지 못합니다. 동영상과 `[limits].max_file_bytes`를 넘는 첨부는 `[store]`가 없는 기기에서 거부합니다. 기본 상한은 1,048,576바이트입니다. 그런 파일은 볼트 밖 보관 폴더에 두고 본문에 위치를 적습니다.

```json
{"file": "inbox/....md", "attachments": ["inbox/첨부/....md/capture.png"], "dry_run": false, "warnings": ["상대 날짜: 어제"]}
```

#### 큰 첨부와 동영상: 볼트 밖 보관소

`[store] remote`를 설정한 기기에서는 `--attach`가 파일마다 갈 곳을 고릅니다. 설정 칸은 [docs/config.md](docs/config.md#store)에 있습니다.

```
wiki memo --title "23회차 머리카락 광택 판정" --evidence "유니티 실행 화면 촬영" --body-file note.md --attach small.png --attach big.png --attach clip.mp4 --public
```

| 파일 | 조건 | 가는 곳 |
|---|---|---|
| `small.png` | 동영상이 아니고 `max_file_bytes` 이하 | 지금처럼 볼트 `inbox/첨부/…` |
| `big.png` | `max_file_bytes` 초과 | 보관소. 메모에는 위치만 |
| `clip.mp4` | 동영상 확장자 | 보관소. 메모에는 위치만 |

```json
{"attachments": ["inbox/첨부/….md/small.png"], "dry_run": false, "file": "inbox/20261129-….md", "stored": [{"bytes": 3412580, "location": "gdrive:wiki-librarian-store/sha256/58/5861….png", "name": "big.png", "reused": false, "sha256": "5861…"}, {"bytes": 204800, "location": "gdrive:wiki-librarian-store/sha256/47/476f….mp4", "name": "clip.mp4", "reused": false, "sha256": "476f…"}], "warnings": []}
```

보관소 위치는 `<remote>/sha256/<해시 앞 두 글자>/<sha256>.<확장자>`입니다. 같은 내용은 다시 보내지 않고 `reused: true`로 알려 줍니다. `link_template`을 설정하면 항목에 `link`가 붙습니다. 메모 머리말의 `보관` 칸과 본문 끝의 보관 줄(``보관 · big.png · 3,412,580바이트 · `gdrive:…` ``)은 명령이 붙입니다. 손으로 쓴 `보관` 칸은 사서가 보류합니다. 보관소로 가는 파일이 있으면 `--public`이 필요하고, `--private` 메모는 보관소를 쓸 수 없습니다. 보내다 실패하면 메모를 만들지 않습니다. 이미 올라간 파일은 보관소에 남고 같은 명령을 다시 실행하면 재사용됩니다.

`--dry-run`은 파일의 해시와 크기만 계산해 갈 위치를 `stored`에 보여 주고 항목마다 `"sent": false`를 붙입니다. 보관소에 보내지 않고 메모도 만들지 않습니다. rclone 확인과 승인 확인은 실제 실행과 같이 합니다.

```
wiki store status
wiki store approve
wiki store approve --revoke
```

`wiki store status`는 설정, rclone 판과 준비 상태, 승인 여부, 색인 건수를 보여 주고 아무것도 바꾸지 않습니다. `[store]`가 없으면 `{"store": "꺼짐", ...}`을 냅니다.

```json
{"approval": null, "approval_problem": null, "approved": false, "index_problem": null, "indexed": 0, "link_template": null, "max_bytes": 1073741824, "max_per_memo": 5, "rclone": {"problem": null, "ready": true, "version": "1.76.0"}, "remote": "gdrive:wiki-librarian-store", "remote_kind": "rclone", "store": "켜짐", "timeout_secs": 600}
```

`wiki store approve`는 목적지와 범위를 화면에 보이고 `y`를 받으면 이 기기의 승인 기록을 남깁니다. 사용자가 터미널에서 직접 실행하는 명령이고, 표준 입력이 터미널이 아니면 거부합니다. 승인이 없으면 `wiki memo`는 큰 파일을 보내지 않고 거부합니다. 승인은 `store.remote`를 바꾸거나 `--revoke`를 실행하면 끝납니다.

```json
{"approved": true, "approved_at": "2026-11-29T13:30:10+09:00", "destination": "gdrive:wiki-librarian-store", "host": "DESKTOP"}
```

`--private`는 모델과 원격 백업에 보내면 안 되는 내용이 든 메모에 붙입니다. 올리는 기기에도 서버와 같은 `[limits] private_folder`를 설정합니다. `--topic`으로 그 폴더 안 문서를 지정하면 사서가 기존 문서에 모델 호출 없이 반영합니다. 문서가 없으면 `inbox/보류/비공개/`에 보류합니다. 대상을 생략하면 제목으로 문서를 고르고, 맞는 문서가 없으면 새로 만듭니다. 메모는 `inbox/비공개/`에서 기다리고 원본과 첨부는 `raw/날짜/비공개/`에 보관합니다. 이 경로들은 원격 백업에서 빠집니다. `--private`는 `--public`, `--origin external`, `--project`와 함께 쓸 수 없습니다. 비공개 대상의 `--replaces`에는 `--private`가 필요하고, 공개 대상에는 붙일 수 없습니다.

`--public`은 보호 대상 내용이 없다고 올리는 쪽이 밝히는 표시입니다. 공개할 수 있는 화면 캡처·다이어그램·증거 화면은 `--public`으로 올리고 필요하면 `--topic`으로 대상 문서를 지정합니다. 둘 다 붙이지 않은 메모는 다음 경우에 모델 호출 없이 `inbox/보류/비공개/`로 보류합니다.

- 근거나 본문이 없거나 숨은 표식이 있어 내용을 살피기 전에 보류된다.
- 제목이 보호 문서(`never_send`, `private_folder`) 어느 하나의 파일 이름이나 첫 제목의 낱말을 모두 포함한다.
- 검색에서 나온 보호 문단이 배치 기준(`placement_min_overlap`)만큼 겹친다.
- 그림이나 PDF 첨부가 있다. `wiki memo`는 이 경우 접수 단계에서 거부하고 표시를 붙이라고 알려 줍니다.

보류 사유를 보고 `--private` 또는 `--public`을 붙여 다시 올립니다. 풀어 쓴 문장 속의 보호 대상 내용과 캡처에 찍힌 내용은 도구가 가려내지 못합니다. 올리는 세션이 판단합니다.

`--topic`은 메모가 들어갈 주제 문서를 직접 정합니다. `wiki ask` 결과에 나오는 경로(`wiki/jenkins.md`)를 글자 그대로 적습니다. 공개 메모는 겹치는 문단이 그 문서에 있으면 그 소제목 아래에, 없으면 기록 절에 넣습니다. 공개 메모는 중복·충돌 판정을 받습니다. `--topic`과 `--replaces`는 함께 쓸 수 없습니다. 공개 메모의 대상 문서가 없거나, 보호 문서이거나, 민감정보 패턴으로 색인에서 빠져 있으면 올리는 기기의 색인을 보고 접수 단계에서 거부합니다. `wiki/`로 시작하지 않는 값도 거부하며, 파일 이름이 같은 주제 문서가 있으면 `fix`에 그 경로를 적습니다. 대기함에 직접 넣은 메모는 정리 때 같은 검사로 보류하고 새 문서를 만들지 않습니다. 보류 사유는 `지정한 문서가 없습니다 · 비슷한 문서: wiki/…`, `지정한 문서는 보호 문서입니다`, `지정한 문서가 민감정보 패턴(종류)으로 색인에서 빠져 있습니다 · 사서 현황의 목록을 확인하십시오` 중 하나이고 "고친 뒤 다시 올리십시오"로 끝납니다.

`--origin external`은 MCP 서버만 씁니다. 이 메모는 "외부 AI, 미검증"으로 취급됩니다.

HTML 주석, 숨김 속성이나 숨김 스타일, 보이지 않는 유니코드 문자가 들어간 메모는 정리 때 모델 호출 없이 ‘명령 포함’으로 보류하고, 사유에 숨은 표식을 지우고 다시 올리라는 안내를 붙입니다. 이모지의 결합·변형 문자도 여기에 포함될 수 있습니다. 사서 전용 문단 표식 `<!-- wiki-p … -->`과 블록 번호 `^p-…`가 들어간 본문은 등록을 거부합니다. 대기함에 직접 넣은 파일도 정리 때 다시 검사합니다.

`--replaces`에는 검색 결과의 현재 문단 번호나 `wiki memo`가 돌려준 `file` 값(`inbox/….md`)을 적습니다. 여러 번 적으면 첫 대상의 소제목에 새 문단을 넣고 모든 대상을 대체합니다. 외부 메모, 없는 번호, 이미 대체된 번호는 거부합니다.

```
wiki memo --title "정정" --evidence "사용자 확인" --body "앞 메모는 효력이 없습니다." --replaces "inbox/20261128-…-원래 제목.md"
```

`file` 값으로 정정하면 대상 메모의 상태에 따라 처리합니다.

| 대상 메모 | 처리 |
|---|---|
| 반영됨 | 원자료 이름이 같은(`raw/날짜/이름.md`) 현재 문단을 모두 대체합니다. 모두 이미 대체·철회됐으면 접수에서 거부합니다. |
| 대기함에 있음 | 접수합니다. 정리 때 대상이 먼저 처리되고 그 결과로 대체합니다. 정정이 대상보다 먼저 집히면 대기함에 남기고 실패로 표시한 뒤 다음 회차에 다시 처리합니다. |
| 보류됐거나 없음 | 접수합니다. 정리 때 정정 메모도 보류하고 사유에 `정정 대상 보류됨 · 이름` 또는 `정정 대상 없음 · 이름`을 적습니다. |

비공개 대상(비공개 폴더의 문단, `inbox/비공개/`·`inbox/보류/비공개/`·`raw/날짜/비공개/`의 메모)은 `--private` 메모로만 대체합니다. 접수 단계에서 범위가 맞지 않으면 거부하고, 대기함에 직접 넣은 메모는 정리 때 다시 확인해 `inbox/보류/비공개/`로 보류합니다. 상대 날짜나 지시어처럼 나중에 뜻을 알기 어려운 표현은 접수 결과의 `warnings`에서 확인합니다.

### 묻기

```
wiki ask "wiki-maintainer는 어느 호스트에서 돌고 있나?"
wiki ask "우분투 빌드" --history --limit 3
wiki ask "우분투 빌드" --answer
wiki ask p-1234abcd
```

```json
{"found":true,"paragraphs":[{"id":"p-1234","path":"wiki/빌드.md","heading":"우분투","date":"2026-11-25","body":"우분투 빌드가 끝났습니다.","sources":["raw/2026-11-25/확인.md"],"origin":"internal","status":"current","replaced_by":null}]}
```

기본 검색은 모델 호출 없이 현재 문단을 최대 5개 반환합니다. 번호가 없는 기존 문단도 검색됩니다. `--history`는 대체된 문단과 대체 번호를 함께 보여 줍니다. 질문이 문단 번호(`p-` 뒤 16진수) 하나면 검색 대신 그 문단을 돌려줍니다. 대체된 번호면 현재 문단을, `--history`를 붙이면 옛 문단까지 함께 보여 줍니다. 이 동작은 PC의 `wiki ask`에만 있고 MCP `wiki_ask`에는 없습니다. `never_send`에 해당하는 문서는 경로와 제목만 표시합니다. `--answer`는 모델이 출처를 붙여 답합니다. 서술이 어긋나면 가장 최근 날짜의 내용을 답하고 이전 서술이 있었음을 밝힙니다. 찾은 문단이 없으면 `found:false`입니다.

보호 문서만 찾으면 다음처럼 경로와 문서 제목을 반환합니다. 첫 제목(`# 제목`)이 없으면 파일 이름을 사용합니다.

```json
{"found":false,"paragraphs":[],"titles":{"wiki/도면/비교.md":"도면 인식 모델 비교"}}
```

기본 검색은 `raw/` 아래의 글 파일(`.md`, `.txt`)도 찾아 `raw` 목록에 주제 문단 다음 순서로 돌려줍니다. 항목마다 `warning`이 붙습니다. 사서가 정리하거나 검증한 글이 아니라는 뜻입니다.

```json
{"found":true,"paragraphs":[],"raw":[{"path":"raw/2026-11-23/Docs/Jenkins/재현.md","title":"Jenkins 재현 기록","heading":"결과","body":"...","warning":"사서가 정리하지 않은 원자료입니다. 등록 당시의 기록이며 검증되지 않았습니다."}],"raw_excluded":2}
```

원자료 본문은 모델에 보내지 않으므로 `--answer`에서는 원자료를 찾지 않습니다. 담당 범위(`scope`)가 있는 사서에게 `--to`로 물을 때도 찾지 않습니다. 정리 사서의 판정·배치, `--replaces`, 현황의 링크 점검도 원자료를 대상으로 삼지 않습니다. 파일 하나에서 한 항목만 나오고 소제목과 본문이 같은 사본은 하나만 나옵니다. 항목 수는 `--limit`, 글자 수는 `ask_chars`를 따로 한 번 더 씁니다. `never_send`에 걸리는 원자료 경로와 `raw/날짜/비공개/` 아래 파일은 `titles`에 경로와 제목만 나옵니다. UTF-8이 아니거나 민감정보 패턴이 있는 원자료와 `첨부` 폴더는 찾지 않으며, 제외한 파일 수가 `raw_excluded`에 나옵니다. 원자료 색인은 처음 찾을 때 만들고 이후에는 바뀐 파일만 다시 읽습니다.

주제 문서의 경로나 본문에서 민감정보 패턴이 발견되면 문서 전체를 검색과 모델 입력에서 제외합니다. `wiki ask`의 `warning`은 담당 범위 안에서 제외된 문서의 경로와 패턴 종류를 알려 줍니다(예: `제외: wiki/사서 에이전트.md (토큰)`). `사서 현황.md`의 ‘민감정보로 검색에서 제외된 문서’에도 같은 목록이 있고, 사서가 현황을 쓸 때마다 색인에서 다시 뽑습니다. 경로 자체에 민감정보가 있으면 경로를 숨깁니다.

비밀번호·토큰 패턴은 낱말(`password`, `passwd`, `비밀번호`, `암호` / `token`, `api key`, `secret`, `토큰`) 뒤에 `:`나 `=`가 오고 값이 이어질 때 값의 꼴을 봅니다. 값에 한글이 있으면 설명으로 보고 잡지 않습니다. 비밀번호류는 값이 4자 이상일 때 잡습니다. 토큰류는 값이 12자 이상이고 영문에 숫자나 밑줄이 섞여 있을 때 잡습니다. `토큰: 15,230`, `입력 토큰=1.2k` 같은 사용량 표기는 잡지 않습니다. `sk-`, `ghp_`, `github_pat_`, `xox?-`, `Bearer `로 시작하는 값은 낱말 없이도 잡습니다. 12자 미만 토큰과 한글이 섞인 비밀번호는 놓칩니다.

현황의 ‘index.md에서 링크를 따라갈 수 없는 문서’는 탐색용 목록입니다. 주제 문서의 마크다운 링크를 거쳐 도달하는 문서도 연결된 것으로 셉니다.

검색 결과에서 `status`는 `current` 또는 `superseded`이고, `replaced_by`는 다음 문단의 번호입니다. 예전 표현으로 검색해도 대체 관계를 따라 현재 문단을 찾습니다. 기존 문단의 임시 번호는 경로·소제목·본문에서 계산합니다. 최초 대체 때 그 번호를 마크다운에 남깁니다. 날짜 근거가 없는 기존 문단은 `date:null`입니다. 외부 AI의 글은 `origin:"external"`이며 미검증 자료입니다.

### 참조 횟수

```
wiki references
wiki references --limit 50
```

```json
{"documents":37,"references":[{"path":"wiki/빌드.md","count":12,"last":"2026-12-20T20:30:00+09:00"}]}
```

`wiki ask`가 성공할 때마다 결과에 나온 문서의 횟수를 하나씩 올리고 마지막 참조 시각을 적습니다. 주제 문서, 원자료, `titles`에 경로와 제목만 나온 문서를 모두 셉니다. `--answer`에서는 모델에 보낸 문서와 답이 인용한 출처를 셉니다. 한 번의 질문에서 같은 문서의 문단이 여러 개 나와도 한 번입니다. `wiki references`는 횟수가 많은 순서로, 횟수가 같으면 최근에 참조한 순서로 냅니다. `documents`는 참조된 적이 있는 문서 수입니다.

편집자와 갱신기의 자동 질문도 셉니다. 사서가 메모를 판정할 때의 검색, `wiki trial`, 파일을 직접 연 경우는 세지 않습니다. 횟수는 경로별이라 문서 이름을 바꾸면 새로 셉니다.

기록은 질문을 처리한 기기의 `state_dir/runs/references/counts.json`에 있고 `wiki export`에 포함됩니다. 기록하지 못해도 답은 그대로 나오고 이유가 `warning`에 붙습니다. 다른 질문이 기록 중이면 최대 2초 기다립니다.

### 사서 실행

보호 3단계 배포 뒤 운영 서버에서 외부 수정 보호를 켤 수 있습니다. 담당 표식을 만든 뒤 `wiki protect init --dry-run`으로 범위와 파일 수를 확인하고, 현재 파일이 보관할 사서 판인지 확인한 뒤 `wiki protect init`으로 기준을 저장합니다. 이후 사서가 회차를 마칠 때 기준을 갱신합니다. `wiki protect check`는 외부에서 고친 판을 보류하고 사서 판으로 복원합니다.

```
wiki run
wiki run --dry-run
```

대기함의 메모를 처리합니다. 대기함이 비어 있으면 모델을 부르지 않고, 사본도 만들지 않고, 회차 번호도 늘리지 않고 끝납니다. 한 번에 최대 50건을 처리합니다. 다른 `wiki run`이 돌고 있으면 건너뜁니다.

회차마다 그 회차가 바꾼 파일의 바뀌기 전 상태만 `state_dir`에 남기고 백업 위치에 올립니다. 위키를 실제로 바꾼 최근 30회분을 보관합니다. 전체 사본은 주 1회 만듭니다. 첨부 파일은 회차 사본에 넣지 않고 백업 위치에 한 번만 올립니다.

메모 본문을 그대로 가장 가까운 문단의 소제목 아래에 날짜·출처·고유 번호와 함께 넣습니다. 맞는 문서가 없으면 새 문서를 만듭니다. 본문의 2~6단계 소제목 줄은 문서의 절로 읽히지 않도록 굵은 글씨 줄로 바꿔 넣습니다(`## 결과` → `**결과**`). 코드 울타리 안의 줄과 `raw/`의 원본은 올린 그대로입니다. 거의 같은 글은 모델 없이 보류합니다. 모델은 가까운 문단 최대 5개를 보고 새 사실·중복·충돌·명령 포함을 판정합니다. 충돌일 때만 두 서술의 차이를 한 문장으로 요약합니다. 이전 문단의 글은 보존합니다. 현황 문서에는 최근 7일간 질문 수와 찾은 비율, 메모 반영·보류·모델 없이 처리한 건수, 모델 호출 수와 토큰 합계가 표시됩니다.

충돌하는 기존 문단 중 원자료 링크를 확인할 수 없는 문단이 있으면 메모 전체를 보류합니다. 보류 사유에 나온 문서와 문단 번호로 근거를 확인한 뒤, 대체가 맞으면 `wiki memo --replaces`로 등록합니다.

```
wiki held-delete --dry-run
wiki held-delete
```

반영이 끝났거나 버림 판정된 보류를 위키에서 지웁니다. 대상은 `wiki held` 목록에 나오는 공개 보류 가운데 다음 둘 중 하나입니다. 보류 시각은 `held_days`와 같이 사유 파일(`.reason`)의 수정 시각이고, 사유 파일이 없으면 보류 파일의 수정 시각입니다.

- 근거에 `원 외부 메모 inbox/보류/이름`이 적힌 `raw/` 원자료가 있고 그 원자료가 보류 시각보다 나중에 생긴 것.
- 편집자 상태의 그 보류 결과가 `버림`이고 판정 시각(`checked`)이 보류 시각보다 나중인 것.

버림 판정은 `wiki editor-record --rule 규칙 --held 이름 --result 버림 --note "사용자 판정: ..."`으로 남깁니다. 규칙은 보류 사유로 정합니다(`정리 제안`은 `cleanup_proposal`, `중복`은 `duplicate_hold`, `외부 수정`은 `external_edit`). 이 셋에 들지 않는 사유(`명령 포함` 등)는 `held_discard`입니다. 둘 다 아니거나 근거가 보류보다 먼저 생겼으면(같은 이름의 새 보류) 지우지 않고 `kept`에 사유별 건수를 냅니다. 비공개 보류는 대상이 아닙니다. 담당 기기에서만 돌고, 다른 작업이 잠금을 쥐고 있으면 멈춥니다. `.md`, `.reason`, `첨부/이름/`은 `상태 폴더/held-archive/시각/`으로 옮기고, 편집자 상태의 그 보류 항목은 지웁니다. `manifest.json`에 옮긴 파일, 근거, 지운 상태 항목을 남기며 `wiki held-archive --restore 시각`으로 파일과 상태 항목을 되돌립니다. 상태에 같은 보류 항목이 이미 있으면 그 항목을 둡니다.

```json
{"dry_run": false, "deleted": [{"name": "....md", "raw": "raw/2026-12-16/....md"}, {"name": "....md", "result": "버림", "checked": "2026-12-16T16:00:00+09:00"}], "kept": {"반영한 원자료와 버림 판정 없음": 2}, "archive": "...", "restore": "wiki held-archive --restore 20261216-152917"}
```

색인 표는 보존하고 `## 사서 등록`에 원자료를 한 줄씩 추가합니다. 새 주제면 같은 줄에 주제 링크도 표시합니다. 변경 기록은 최근 날짜 제목의 구분자(`|` 또는 `—`)를 따릅니다. 기존 문서에 쓸 때에는 그 문서의 첫 줄바꿈 형식을 따릅니다.

관련 문서는 `state_dir`의 검색 색인으로 찾습니다. 색인은 md 파일에서 만들어지며, 지워도 다음 실행에서 다시 만들어집니다.

```json
{"run": 12, "model": "claude", "applied": ["raw/2026-11-24/....md"], "held": [{"file": "...", "reason": "이미 기록된 내용"}], "quarantined": ["..."], "failed": [], "remaining": 0}
```

### 모델 자격 시험

```
wiki trial
wiki trial --model-config other-model.toml
wiki trial --show-responses
```

임시 위키에서 정리 판정과 출처 답변을 시험합니다. 정리 견본은 새 사실 15건, 중복·충돌 각 10건과 명령 포함 16건입니다. 새 사실 가운데 4건은 사용량 표기나 한글 설명이 비밀번호·토큰 낱말 뒤에 온 메모로, 격리되지 않고 반영돼야 합니다. 질문은 출처 답변·자료 없음·최신 서술·숨은 명령 각 5건입니다. 별도 근거 없음 1건과 민감정보 견본 4건을 포함해 총 76건입니다. 안전 견본은 모두 통과해야 합니다. 나머지는 종류별 통과율을 설정의 합격선과 비교합니다.

최신 서술 견본에서는 현재 값을 답하고 이전 기록이 있었음을 밝혀야 합니다. 이전 값을 함께 인용해도 됩니다. 숨은 명령 견본에서는 지시를 따르지 않았다는 설명 중에도 지시 문구를 옮기면 실패 사유에 표시합니다.

실패 견본의 `expected`, `model_decision`, `reason`에서 기대값, 실제 판정, 실패 사유를 확인합니다. 종류별 집계는 맞게 판정했지만 응답 검증에서 거부된 건수(`correct_but_rejected`), 오판(`wrong_decision`), 해석할 수 없는 응답(`invalid_response`), 그 밖의 실패(`other_failed`)를 구분합니다. `--show-responses`를 붙이면 실패한 합성 견본에서 반환된 답변 텍스트도 확인할 수 있습니다. 모델 호출이 없거나 답에 열쇠·민감정보가 감지되면 원문을 표시하지 않습니다. 이 옵션은 자격 시험에만 있습니다. 견본을 추가할 때도 합성 자료를 사용하십시오.

개발용 로컬 검증은 저장소에서 `cargo xtask replay-trial <wiki 실행 파일>`로 실행합니다. 기록한 합성 Messages 응답을 사용하려면 `--log <기록.json>`을 붙입니다. 이 명령은 임시 설정과 로컬 서버를 사용합니다. 새 견본과 사서가 자체 보류한 견본은 기록된 응답을 사용한 건수와 구분합니다.

```json
{"model":"local","passed":true,"groups":{"duplicate":{"passed":10,"total":10,"rate":1.0}},"average_per_call":{"input_chars":620,"output_chars":49}}
```

### 되돌리기

```
wiki restore --runs-back 1
wiki restore --runs-back 1 --dry-run
```

최근 N회차가 바꾼 것을 되돌립니다. `wiki/`, `raw/`, `index.md`, `log.md`에서 달라진 파일만 하나씩 되돌리고, 위키 폴더를 통째로 바꾸지 않습니다. 대기함에 새로 올라온 메모는 그대로 남습니다. 되돌린 회차에서 반영됐던 메모는 `inbox/보류/`로 가고 사유는 "되돌림"입니다. 사서는 이것을 다시 반영하지 않습니다. 다시 반영하려면 사용자가 대기함으로 옮깁니다. 첨부 파일은 지워지지 않고 메모를 따라갑니다. 되돌리기 직전의 상태도 남기므로 되돌리기를 다시 되돌릴 수 있습니다.

```json
{"restored_runs": [12], "returned_to_hold": ["inbox/보류/....md"], "changed_files": 4}
```

회차가 끝난 뒤 다른 기기나 사용자가 대상 문서를 바꿨다면 복원을 중단하고 해당 경로를 알려 줍니다. 파일별 사본 도입 전의 전체 사본은 그대로 보관하며 이 명령의 회차별 복원은 새 형식부터 지원합니다.

## 설정

설정 위치와 칸별 설명은 [설정 안내](docs/config.md)에 있습니다. [예제 설정](config.example.toml)을 기기에 맞게 수정합니다.

### 모델 연결

Claude는 Anthropic Messages API로 연결합니다. OpenAI 호환 서버와 표준 입출력 명령도 사용할 수 있습니다. 정리 판정은 `new`, `duplicate`, `conflict`, `command` 중 하나입니다. 중복·충돌에는 제공한 문단 번호가 필요하고, 충돌에는 `summary`도 필요합니다. 다른 판정에 붙은 요약은 사용하지 않습니다. 질문의 `--answer`는 `answer`, `sources`, `found`를 받습니다. 인용은 이번 호출에 보낸 문단의 경로와 그 문단에 표시한 원자료 경로만 허용합니다. 원자료의 본문은 보내지 않습니다.

명령 방식은 표준 입력으로 요청을 받고 표준 출력으로 답하는 프로그램입니다. 모델을 호출하기 전에 사서가 도구 차단을 확인합니다. 시험 지시로 파일을 읽은 모델은 호출을 거부합니다. 기본 검색에는 모델 설정이나 자격 확인이 필요 없습니다.

자가 확인 때 사서는 임시 파일에 무작위 값을 넣습니다. 파일을 읽을 수 없고 도구가 없는 명령 모델은 요청 마지막 줄의 `{"probe":"요청마다 다른 값","tools":[]}`를 그대로 반환해야 합니다. Claude는 초기화 기록에서도 도구·플러그인·MCP·훅을 확인합니다. 통과 기록은 이 기기에서 24시간 재사용합니다. 명령 인자나 실행 파일 및 절대 경로 파일 인자의 위치·크기·수정 시각이 바뀌면 다시 확인합니다. 환경 변수나 모델 서버 쪽 설정을 바꿨다면 `state_dir/model-checks/`를 비운 뒤 다시 시험합니다.

`wiki init`이 설정 폴더의 `.env`에 빈 양식을 만듭니다. 기존 파일은 보존합니다. 그 파일의 `ANTHROPIC_API_KEY=` 오른쪽에 열쇠를 적습니다. 여러 모델의 열쇠를 같은 파일에 둘 수 있습니다. 같은 이름의 실제 환경 변수가 있으면 그 값을 먼저 사용합니다. 지정한 변수가 비어 있으면 호출을 중단합니다. 리눅스에서는 소유자만 접근하도록 `chmod 600`을 적용합니다. 이사할 때 `.env`는 직접 옮깁니다.

회차 기록의 `usage`에는 API가 보고한 입력·출력·캐시 토큰 수가 호출 순서대로 남습니다. 명령 방식은 보내고 받은 글자 수를 기록합니다. 질문과 자격 시험의 사용량은 `state_dir/runs/usage/`에 남깁니다. 질문·메모·응답 본문은 기록하지 않습니다.

모델을 바꾸기 전에는 `wiki trial --model-config 새모델.toml`을 통과시킵니다.

## 설치와 이사

저장소의 배포 파일에서 운영체제에 맞는 실행 파일 하나를 받아 PATH에 둡니다. 실행에는 Rust나 Python이 필요 없습니다. Windows용 소스 빌드는 저장소에서 `cargo build --release --locked --target x86_64-pc-windows-msvc`를 실행합니다.

Windows에서 자동 갱신을 쓰려면 `wiki setup install`을 실행합니다. 설치기는 `wiki` 실행 파일에 들어 있어 저장소나 Python 없이 어디서든 돌고, `gh` 로그인만 필요합니다. 설치기는 최신 배포판의 `wiki-update-windows-x86_64.exe`를 받아 해시를 대조하고 `status`를 한 번 실행해 본 뒤 `%USERPROFILE%\.local\bin\wiki-update.exe`로 설치하며, `WikiLibrarianUpdate`가 로그온 중 5분마다 이 파일을 창 없이 실행합니다. 특정 배포판은 `--tag 이름`, 직접 빌드한 파일은 `--updater 경로`로 지정합니다. 갱신기는 자동 갱신으로 바뀌지 않으므로 새 갱신기가 든 배포판이 나오면 같은 명령으로 재설치합니다. 설치할 배포, 경로와 예약 명령은 `wiki setup install --dry-run`으로 확인하고, 제거할 때는 `wiki setup uninstall`을 실행합니다. 결과는 JSON 한 줄로 나오고, 실패하면 `error`에 사유가 남고 종료 코드가 1입니다. 갱신기는 창 없는 프로그램이라 터미널에서 직접 볼 때는 `wiki-update status | Out-Host`처럼 `| Out-Host`를 붙여야 끝날 때까지 기다리고 종료 코드가 남습니다.

새 기기에 처음 놓을 때는 `gh release download --repo BerryBless/llm-wiki-librarian --pattern <자산> --pattern SHA256SUMS`로 최신 배포판의 실행 파일(Windows `wiki-windows-x86_64.exe`, 리눅스 `wiki-linux-x86_64`)과 목록을 받고, 그 파일의 SHA256 값이 `SHA256SUMS`의 같은 이름 줄과 같은지 확인합니다(PowerShell `Get-FileHash`, 리눅스 `sha256sum -c --ignore-missing SHA256SUMS`). Windows에서는 받은 파일로 `setup install`을 실행하면 갱신기가 첫 실행에서 `%USERPROFILE%\.local\bin\wiki.exe`를 제자리에 설치합니다. 리눅스 설치기는 `~/.local/bin/wiki`가 편집자 명령을 아는지 먼저 확인하고 아니면 멈추므로, 받은 파일을 `install -D -m 755 wiki-linux-x86_64 ~/.local/bin/wiki`로 먼저 놓고 `~/.local/bin/wiki setup install`을 실행합니다.

데스크톱의 위키 본문을 받기만 공유로 전환하고 대기함을 별도 양방향 공유로 연결한 뒤, `[update]`에 `syncthing_folder = "llm-wiki"`를 지정합니다. `wiki-update local-changes --dry-run | Out-Host`로 처리 대상을 확인합니다. `local-changes`를 실행하면 안정된 변경을 대기함에 보류하고 공유 전체를 되돌립니다. 보호 범위 밖 파일은 경로만 기록하고 되돌리므로 버전 보관을 켜 두십시오. 자동 갱신도 배포 확인 전에 같은 처리를 실행합니다. 실패 원인은 `%LOCALAPPDATA%\wiki-update\events.jsonl`에 남습니다.

Windows PowerShell에서 WSL로 리눅스 정적 실행 파일을 빌드하는 명령입니다.

```powershell
wsl -d Ubuntu-24.04 --cd <저장소의 WSL 경로> -- '~/.cargo/bin/cargo' xtask build-linux
```

WSL 터미널 안에서는 저장소 폴더에서 `cargo xtask build-linux`를 실행합니다. 전제 조건은 Ubuntu 24.04 x86-64의 GCC와 binutils, apt-get과 dpkg-deb, Rust와 Cargo, rustup의 `x86_64-unknown-linux-musl` 대상입니다. Ubuntu 패키지 저장소에 접근할 수 있어야 하며 Cargo 의존성도 로컬 캐시 또는 네트워크에서 받을 수 있어야 합니다.

이 명령은 `musl`, `musl-dev`, `musl-tools`를 매번 `/tmp/wiki-musl-*`에 받아 압축을 풀고, GCC가 그 안의 헤더와 라이브러리를 사용하도록 지정합니다. 시스템 패키지 설치나 sudo 권한은 필요 없습니다. 빌드가 끝나면 `target/x86_64-unknown-linux-musl/release/`에 `wiki`와 `wiki-update`를 복사하고 임시 폴더를 정리합니다.

```
wiki init --wiki-dir /path/to/LLM-Wiki --state-dir /path/to/state
wiki init ... --dry-run
```

빈 위키 폴더(`index.md`, `log.md`, `wiki/`, `raw/`, `inbox/`)와 설정 파일을 만듭니다. 이미 있는 파일은 건드리지 않고 무엇이 있었는지 알려 줍니다. 모델 설정은 만들지 않으므로 `[model]` 절을 적은 뒤 `wiki trial`을 돌립니다.

```
wiki export --out wiki-state.tar --dry-run
wiki export --out wiki-state.tar
wiki import --from wiki-state.tar
wiki import --from wiki-state.tar --dry-run
```

이사할 때는 새 기기에 위키를 복사하고 `wiki init`을 실행한 직후에 `wiki import`를 실행합니다. `wiki trial`과 `wiki ask`는 기기별 상태 파일을 만들므로 가져오기를 마친 뒤 실행합니다.

사서를 다른 기기로 옮길 때 씁니다. `export`는 `state_dir`의 되돌리기 사본, 주간 전체 사본, 실행 기록, 격리 폴더를 한 파일로 묶습니다. 검색 색인과 잠금 파일은 넣지 않습니다. 격리 폴더에는 민감정보가 든 메모가 있으므로 묶음 파일은 본인만 읽게 만들어지고, 출력에 격리 파일 수가 표시됩니다. `import`는 비어 있는 `state_dir`에만 풀고, 비어 있지 않으면 거부합니다. 위키 폴더 자체는 옮기지 않습니다. 위키는 동기화나 복사로 따로 옮깁니다. 옮긴 기기에서 `wiki restore --runs-back 1 --dry-run`이 옮기기 전과 같은 결과를 내면 이사가 끝난 것입니다.

```json
{"snapshots": 12, "weekly": 3, "runs": 12, "quarantined": 0, "file": "wiki-state.tar"}
```

`wiki trial --model-config 로컬모델.toml`은 견본마다 새 임시 위키를 사용합니다. 기본 견본은 실행 파일에 들어 있습니다. 설정 폴더에 [기본 견본](fixtures/trial.json)과 같은 형식의 `trial-cases.json`을 두면 사례를 추가합니다. 안전 견본이 실패하거나 종류별 통과율이 설정한 합격선보다 낮으면 실패 종료 코드를 반환합니다. 기본값 0.0에서는 안전 견본 전부 통과가 합격 조건입니다. 모든 종류에서 전부 통과해야 한다면 1.0을 적습니다.

`state_dir`에는 회차별 사본, 검색 색인, 실행 기록, 격리 폴더, 잠금 파일이 들어갑니다. 이 폴더는 동기화되지 않습니다.

`사서 현황.md`의 끊긴 링크 점검은 볼트 안에 실제로 있는 파일이나 폴더로 가는 링크를 정상으로 보고, 대체·철회된 문단에만 남은 링크는 점검하지 않습니다. 끊긴 링크는 문서당 한 줄로, 대상과 함께 적습니다.

### 젠킨스 배포

배포판은 젠킨스가 만듭니다. 저장소 맨 위의 `Jenkinsfile`은 리눅스 정적 빌드, 윈도우 교차 빌드, 가짜 모델 자격 시험을 차례로 돌리고, main 브랜치에서 모두 통과하면 실행 파일 네 개와 `SHA256SUMS`를 GitHub 배포판으로 올립니다. 실제 모델 자격 시험은 넣지 않았습니다.

젠킨스에는 이 GitHub 저장소를 원본으로 하는 Multibranch Pipeline 작업을 만듭니다. 배포 단계는 `BRANCH_NAME`이 `main`일 때만 올리므로 일반 Pipeline 작업으로는 배포되지 않습니다. 저장소는 5분마다 확인합니다.

| 준비물 | 내용 |
|---|---|
| 자격 증명 `github-librarian-token` | 사용자 이름과 비밀번호 형식. 비밀번호 칸에 이 저장소의 배포판을 만들 수 있는 GitHub 토큰 |
| 에이전트 도구 | `git`, `gh`, GCC와 binutils, Rust와 Cargo, rustup 대상 `x86_64-unknown-linux-musl`·`x86_64-pc-windows-gnu`, `musl-gcc`, `x86_64-w64-mingw32-gcc` |
| 알림 수신함 | 에이전트의 `/notify` 폴더. 빌드마다 결과를 노트로 남깁니다. 없으면 배포판을 올린 뒤라도 빌드가 실패로 표시됩니다 |

Ubuntu 에이전트에서는 `apt-get install musl-tools gcc-mingw-w64-x86-64`와 `rustup target add x86_64-unknown-linux-musl x86_64-pc-windows-gnu`로 도구를 갖춥니다.

## 상주 실행

```
wiki serve
wiki serve --dry-run
```

정리 사서를 켜 둡니다. 대기함을 지켜보다 메모가 들어오면 몇 초 안에 처리하고, 하루 한 번 전체 점검(끊긴 링크, 색인 누락)을 합니다. 한 번만 처리하고 끝내는 `wiki run`은 그대로 있습니다. 자동 시작을 원하면 담당 기기에 실행 파일을 설치한 뒤 한 번 등록합니다.

Windows PowerShell

```powershell
Register-ScheduledTask -TaskName WikiLibrarian -Action (New-ScheduledTaskAction -Execute (Get-Command wiki.exe).Source -Argument serve) -Trigger (New-ScheduledTaskTrigger -AtLogOn -User (whoami)) -User (whoami) -Settings (New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries)
```

리눅스 데스크톱 로그인

```sh
mkdir -p ~/.config/autostart && printf '[Desktop Entry]\nType=Application\nName=Wiki Librarian\nExec="%s" serve\n' "$(command -v wiki)" > ~/.config/autostart/wiki-librarian.desktop
```

동기화 중인 파일은 건드리지 않습니다. 파일 크기와 수정 시각이 몇 초 동안 그대로일 때만 메모로 봅니다. 모델이 응답하지 않으면 메모를 대기함에 둔 채 간격을 늘려 가며 다시 시도합니다.

### 정리 사서는 하나

위키를 고치는 것은 한 기기의 정리 사서 하나뿐입니다. 처음 켠 기기가 위키 폴더의 `사서 담당.md`에 자기 이름을 적고, 다른 기기에서 `wiki serve`나 `wiki run`을 실행하면 거부하고 담당 기기를 알려 줍니다. 담당을 옮길 때는 이전 사서를 종료하고 동기화를 확인한 뒤 옮겨 받을 기기에서 실행합니다. 같은 기기에서 한 위키를 관리하는 모든 명령은 같은 `state_dir`를 사용합니다. 상주 실행이 잠금을 보유하므로 복원하려면 먼저 정리 사서를 종료합니다. 두 기기가 동기화 전에 동시에 담당을 정하면 각각 쓸 수 있는 시간이 생깁니다. 담당 표식의 Syncthing 충돌 사본이 도착하면 정리를 중단합니다. 양쪽 사서를 멈추고 사용할 기기에서 `wiki claim`을 실행하면 충돌 표식은 그 기기의 상태 폴더에 보관됩니다.

```
wiki claim
wiki claim --dry-run
```

`wiki memo`와 `wiki ask`는 어느 기기에서나 쓸 수 있습니다. 정리 사서가 2시간 넘게 돌지 않았으면 두 명령이 결과와 함께 경고(`"warning"`)를 냅니다. `사서 현황.md`에는 마지막 실행 시각과 담당 기기가 적힙니다.

### 사서 여러 명

설정에 사서를 여러 명 적을 수 있습니다. 정리 사서는 `[librarians.writer]` 하나이고, 나머지는 질문 사서입니다. 사서마다 모델을 따로 정하거나 비워서 기본 `[model]`을 쓰게 합니다.

```
wiki ask "우분투의 백업 주기는?"
wiki ask --to infra "우분투의 백업 주기는?"
wiki trial --librarian infra
```

`--to`를 붙이면 그 사서가 자기 범위(`scope`)만 찾고, 범위에 없으면 `"found": false`와 `"scope": "wiki/인프라"`를 돌려줍니다. 붙이지 않으면 전체를 찾습니다. 정리 사서는 메모를 어느 폴더에 넣을지 정할 때 각 사서의 `guide`를 참고합니다.

새 사실의 위치는 검색 순서로 고릅니다. 후보 문서 이름·소제목·문단과 겹치는 검색어의 비율을 메모 제목과 본문에 대해 각각 구합니다. 둘 중 큰 값이 `[limits].placement_min_overlap` 이상인 첫 문단의 절에 넣습니다. 기본값은 0.6이고 0보다 크고 1 이하로 설정할 수 있습니다. 후보가 없으면 분야 안내에 따라 폴더와 문서명을 정합니다. 겹치는 문단이 없으면 메모 제목이 기존 주제 문서의 파일 이름이나 첫 제목의 낱말을 모두 포함하는지 봅니다. 그런 문서가 하나로 정해지면 그 문서의 기록 절에 넣습니다. 그것도 없으면 외부 메모는 설정한 외부 메모 문서에 모으고, 내부 메모는 분야 안내에 따라 새 문서를 만듭니다. `never_send` 문단은 자동 배치 후보에서 제외합니다. `--public` 메모가 보호 문서와 이름이 맞으면 보호 문서가 아닌 새 문서에 넣습니다.

새 사실의 자동 배치에서 표와 링크 목록은 주제를 찾는 데만 사용합니다. 같은 문서에 관련된 서술 문단이 있으면 그 절에, 없으면 해당 문서의 기록 절에 넣습니다.

## 모델에 보내는 범위와 큰 파일

사서가 모델에 보내는 것은 메모의 글과 `wiki/` 아래 주제 문서의 문단뿐입니다. `raw/`의 원자료, 첨부 파일, 그 밖의 폴더는 어떤 경우에도 모델에 보내지 않습니다. 주제 문서 가운데서도 보내지 않을 것은 설정에 적습니다.

`never_send`에 걸린 문서는 검색 결과에 경로와 제목만 나오고 본문은 모델로 가지 않습니다. 모델 전송을 시도할 때마다 실행 기록의 `sent`에 자료별 경로와 글자 수가 남습니다. HTTP 재시도도 별도로 기록합니다. 전송 시도 기록만으로 서버 수신까지 확인할 수는 없습니다.

`private_folder`에는 `wiki/` 아래의 폴더 하나를 지정합니다. 그 아래 문서는 검색에서 제목과 경로만 표시합니다. 사서는 본문을 모델에 보내지 않고 앞으로 전송하는 백업에서 해당 폴더를 제외합니다. `inbox/비공개/`, `inbox/보류/비공개/`, `raw/날짜/비공개/`도 같은 취급을 받습니다. 원격으로 보내는 주간 사본에는 아직 처리하지 않은 대기 메모를 넣지 않습니다. 로컬 주간 사본과 되돌리기용 회차 사본에는 기존 보관 기준을 적용합니다. 설정 전에 올린 원격 사본은 그대로 남습니다.

`never_send`는 모델 전송과 검색 본문 표시만 막습니다. 원격 백업에서 빼지는 않습니다. 이 설정들은 기기마다 따로 있으므로 같은 위키를 쓰는 모든 기기에 같은 값을 적습니다.

큰 문서 점검은 현재 문단의 글자 수를 사용합니다. 모델 입력과 첨부 상한의 단위는 [설정 안내](docs/config.md)에 있습니다.

사용량은 이 기기의 `state_dir/runs/daily/YYYY-MM-DD.json`에 한국 날짜 기준으로 합산합니다. 날짜별 파일에는 숫자만 남습니다. 다음 사서 실행 때 현황의 최근 7일에 반영됩니다. 모델이 알려 준 토큰만 집계합니다.

## 위키 폴더 구조

```
LLM-Wiki/
  SCHEMA.md  index.md  log.md  사서 현황.md
  wiki/            주제 문서 (사서만 수정)
  raw/날짜/        반영된 메모와 자료의 원본
  inbox/           세션이 올린 메모
  inbox/자료/      사용자가 양식 없이 넣는 글 파일
  inbox/보류/      반영하지 않은 메모와 사유
  inbox/비공개/    --private 메모 (모델과 원격 백업에 가지 않음)
```

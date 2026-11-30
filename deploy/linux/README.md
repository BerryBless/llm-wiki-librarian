# 리눅스 사서 자동 갱신

Ubuntu 24.04 x86-64에서 현재 사용자 권한으로 실행합니다. 갱신기와 설치기 모두에 systemd 사용자 관리자와 저장소 BerryBless/llm-wiki-librarian의 배포 파일을 읽을 수 있는 gh 로그인이 필요합니다. 설치기는 `wiki setup`이고 unit 파일 넷이 `wiki` 실행 파일 안에 들어 있어 저장소 체크아웃이나 Python 없이 어디서든 실행합니다. 갱신기 `~/.local/bin/wiki-update`는 배포판의 `wiki-update-linux-x86_64` 정적 실행 파일이라 실행에 Python이 필요 없습니다.

1. `~/.local/bin/wiki setup install --dry-run`으로 받을 배포, 경로와 등록 명령을 확인하고 `~/.local/bin/wiki setup install`로 설치·등록합니다. 결과는 JSON 한 줄이고 실패하면 `error`에 사유가 남고 종료 코드가 1입니다. 설치기는 최신 배포판의 갱신기와 `SHA256SUMS`를 받아 해시를 대조하고 `status`를 한 번 실행해 본 뒤 자리에 놓습니다. 특정 배포판은 `--tag 이름`, 직접 빌드한 파일은 `--updater 경로`로 지정합니다. 갱신기는 자동 갱신으로 바뀌지 않으므로 새 갱신기가 든 배포판이 나오면 같은 명령으로 재설치합니다. 로그인 후 타이머가 시작되고 약 5분 간격으로 확인합니다. 로그아웃 중에도 실행하려면 사용자 서비스 관리자가 계속 실행되는 서버 구성이 필요합니다.
2. `~/.local/bin/wiki-update check`로 최신 판과 설치 상태를 비교합니다. `~/.local/bin/wiki-update update --dry-run`으로 교체 여부를 보고 `~/.local/bin/wiki-update update`로 즉시 실행합니다.
3. `~/.local/bin/wiki-update status`로 설치 이름표, 이전 판, 실패한 판, 고정 상태를 봅니다. `systemctl --user list-timers wiki-update.timer`로 다음 실행을 확인합니다. 시도별 결과는 `~/.local/state/wiki-updater/events.jsonl`에 한 줄씩 쌓입니다.
4. 특정 판에 머무르려면 `~/.local/bin/wiki-update pin main-20261125-0900-abcdef0` 다음에 `~/.local/bin/wiki-update update`를 실행합니다. 예시 이름표를 실제 배포 이름으로 바꿉니다. `~/.local/bin/wiki-update unpin`으로 최신 판 추적을 재개합니다.
5. 해시 불일치나 설치 후 점검 실패는 이 기기에서 해당 이름표를 차단합니다. 원인을 고친 뒤 `~/.local/bin/wiki-update retry main-20261125-0900-abcdef0`로 차단을 풉니다. 다음 갱신 때 다시 검사합니다. 더 새 이름표는 바로 검사합니다.
6. `~/.local/bin/wiki setup uninstall`을 실행하면 타이머와 갱신기를 제거합니다. 사서 실행 파일, 이전 실행 파일, 결과 기록은 보관합니다. 모든 변경 명령은 `--dry-run`을 지원합니다.

최신 배포의 이름이 `main-` 형식이고 리눅스 파일의 SHA256 값이 목록과 일치할 때만 교체합니다. 이전 실행 파일은 같은 폴더의 `wiki.previous`에 보관합니다. 설치된 판이 관리 대상이 되기 전의 파일도 보관하지만 그 이름표는 알 수 없습니다. 도움말, 설정 파일의 TOML 형식과 위키 경로, 위키가 준비된 경우 모델 없는 검색을 검사합니다. 검색은 사서 자체 상태 폴더에 검색 통계나 색인을 남길 수 있습니다. 서비스가 있으면 재시작한 뒤 같은 실행이 60초 동안 유지되는지 검사합니다. 점검 실패 시 이전 파일을 복구하고 서비스를 다시 시작합니다. 최초 설치라 이전 파일이 없으면 실패한 실행 파일을 제거합니다. 교체 도중 중단되면 다음 갱신이 복구를 먼저 수행합니다.

설정은 [설정 안내](../../docs/config.md)를 따릅니다.

설치기는 매일 한국 시각 04시에 실행하는 `wiki-editor.timer`도 등록합니다. 서비스는 `~/.local/bin/wiki editor-run`을 실행하고, 도구 호출 검사는 `wiki editor-guard`가 맡습니다. 편집자 지시문은 `wiki` 실행 파일 안에 들어 있어 자동 갱신으로 함께 바뀝니다. 설치기는 편집자가 도는 중이거나 설치된 `wiki`가 `editor-run`을 모르면 아무것도 바꾸지 않고 멈추며, 예전 파이썬 실행기·가드와 `~/.local/share/wiki-editor/`의 두 파일을 지웁니다. 편집자에는 로그인된 Claude Code, 설정의 `vault_root`와 이미 만들어진 `notice_dir`가 필요합니다. `systemctl --user list-timers wiki-editor.timer`로 예약을 확인합니다. 편집자는 기본 7일 연습을 마친 뒤 검토 요청을 보내며 실전 전환은 사용자가 결정합니다.

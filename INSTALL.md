# PC에 설치해줘

에이전트가 이 저장소 주소와 함께 "PC에 설치해줘"를 받았을 때 따르는 절차입니다. 그냥 "설치해줘", "위키만 설치해줘", "사서 설치해줘"는 사내 서버 설치이며 [rocky-mcp/INSTALL.md](rocky-mcp/INSTALL.md)를 따릅니다. 사용자가 직접 할 일은 4단계의 열쇠 입력 하나뿐입니다.

대상은 Windows x86-64와 리눅스 x86-64입니다. Rust, Python, `gh` 로그인은 필요 없습니다.

이미 깔린 `wiki`가 있으면 지우거나 덮어쓰지 않습니다. 2단계에서 멈추고 사용자에게 알립니다.

## 1. 배포 파일 받기와 대조

최신 배포판의 실행 파일과 `SHA256SUMS`를 빈 임시 폴더에 받습니다. 값이 다르면 설치하지 않고 멈춥니다.

Windows PowerShell

```powershell
$base = 'https://github.com/BerryBless/llm-wiki-librarian/releases/latest/download'
$tmp = Join-Path ([IO.Path]::GetTempPath()) ("wiki-" + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory $tmp | Out-Null
curl.exe -fsSL -o "$tmp\wiki-windows-x86_64.exe" "$base/wiki-windows-x86_64.exe"
curl.exe -fsSL -o "$tmp\SHA256SUMS" "$base/SHA256SUMS"
$want = (Select-String -Path "$tmp\SHA256SUMS" -Pattern ' wiki-windows-x86_64.exe$').Line.Split(' ')[0]
$got = (Get-FileHash "$tmp\wiki-windows-x86_64.exe" -Algorithm SHA256).Hash.ToLower()
if ($want -ne $got) { throw 'SHA256 불일치: 설치하지 않습니다' }
```

리눅스

```sh
base=https://github.com/BerryBless/llm-wiki-librarian/releases/latest/download
tmp=$(mktemp -d)
curl -fsSL -o "$tmp/wiki-linux-x86_64" "$base/wiki-linux-x86_64"
curl -fsSL -o "$tmp/SHA256SUMS" "$base/SHA256SUMS"
(cd "$tmp" && sha256sum -c --ignore-missing SHA256SUMS)
```

## 2. 실행 파일 놓기

| 운영체제 | 위치 |
|---|---|
| Windows | `%USERPROFILE%\.local\bin\wiki.exe` |
| 리눅스 | `~/.local/bin/wiki` |

그 자리에 파일이 이미 있으면 멈추고, 이미 설치된 `wiki`가 있다고 사용자에게 알립니다.

```powershell
$bin = "$env:USERPROFILE\.local\bin"
if (Test-Path "$bin\wiki.exe") { throw '이미 설치된 wiki.exe가 있습니다' }
New-Item -ItemType Directory -Force $bin | Out-Null
Copy-Item "$tmp\wiki-windows-x86_64.exe" "$bin\wiki.exe"
```

```sh
[ -e ~/.local/bin/wiki ] && { echo '이미 설치된 wiki가 있습니다'; exit 1; }
install -D -m 755 "$tmp/wiki-linux-x86_64" ~/.local/bin/wiki
```

이 폴더가 PATH에 없으면 사용자 PATH에 더합니다. 그 뒤 임시 폴더를 지웁니다.

## 3. 위키 만들기

사용자가 위치를 말하지 않았으면 아래 기본값을 씁니다.

| 운영체제 | 위키 폴더 | 상태 폴더 |
|---|---|---|
| Windows | `%USERPROFILE%\LLM-Wiki` | `%LOCALAPPDATA%\wiki-librarian` |
| 리눅스 | `~/LLM-Wiki` | `~/.local/state/wiki-librarian` |

```
wiki init --wiki-dir <위키 폴더> --state-dir <상태 폴더>
```

빈 위키(`index.md`, `log.md`, `wiki/`, `raw/`, `inbox/`), 설정 파일 `config.toml`, 열쇠 양식 `.env`가 생깁니다. 설정 폴더는 Windows `%APPDATA%\wiki-librarian`, 리눅스 `~/.config/wiki-librarian`입니다. 이미 있는 파일은 건드리지 않습니다. Obsidian 볼트 안에 위키 폴더를 두면 Obsidian에서 바로 읽을 수 있습니다.

## 4. 모델 연결

`wiki ask`의 기본 검색은 모델 없이 동작합니다. 메모를 위키에 정리하는 `wiki run`에는 모델이 필요합니다.

`config.toml` 끝에 다음을 더합니다.

```toml
[model]
name = "claude"
api = "anthropic"
model = "claude-sonnet-5-5"
key_env = "ANTHROPIC_API_KEY"
```

`.env`의 `ANTHROPIC_API_KEY=` 오른쪽에는 사용자가 직접 열쇠를 적습니다. 에이전트는 열쇠를 묻거나, 읽거나, 대화와 파일에 적지 않습니다. 파일 위치만 알려 주고 사용자가 적었다고 답할 때까지 기다립니다. 리눅스에서는 `chmod 600 ~/.config/wiki-librarian/.env`를 적용합니다.

열쇠를 적은 뒤 `wiki trial`로 자격 시험을 돌립니다. `"passed": true`가 나와야 합니다.

## 5. 확인

```
wiki memo --title "설치 확인" --evidence "설치 직후 시험" --body "위키 사서 설치를 확인했습니다." --public
wiki run
wiki ask "설치 확인"
```

`wiki ask`가 `"found": true`와 방금 올린 문단을 돌려주면 설치가 끝난 것입니다. 사용자에게 위키 폴더, 설정 폴더, 시험 결과를 알립니다.

## 6. 상주 실행 (사용자가 원할 때)

메모가 들어오면 몇 초 안에 정리하게 하려면 로그인할 때 `wiki serve`가 돌도록 등록합니다. 명령은 [README의 상주 실행](README.md#상주-실행)에 있습니다. 자동 갱신(`wiki setup install`)은 `gh` 로그인이 필요해서 기본 설치에 넣지 않았습니다.

## 지우기

`wiki serve`를 등록했으면 먼저 해제합니다. 그다음 실행 파일과 상태 폴더를 지웁니다. 위키 폴더는 사용자가 지우라고 할 때만 지웁니다.

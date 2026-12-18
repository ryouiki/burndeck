# burndeck

Windows 10/11에서 AI 구독 계정의 사용량을 화면 가장자리의 항상 위에 뜨는 레일로 보여 줍니다. 리셋 전까지 남을 한도와 남은 시간을 기준으로 지금 쓸 계정을 추천합니다. 5시간 한도를 거의 다 쓴 계정은 건너뛰고 오래된 값은 순위에서 감점합니다.

링에 마우스를 올리면 상세 카드가, 레일을 클릭하면 전체 순위가 열립니다. 우클릭하거나 트레이 메뉴에서 새로고침, 설정, 유령 모드, 시작 시 실행, 종료를 선택하세요.

## 설치와 첫 실행

비공개 저장소에 접근 권한이 있는 GitHub CLI로 받습니다.

```powershell
gh release download --repo ryouiki/burndeck --pattern burndeck.exe
.\burndeck.exe
```

소스에서 빌드할 때는 rustup의 자체 포함 GNU 툴체인을 씁니다. `windows`는 0.58로 고정합니다. MSVC와 별도 C 컴파일러는 필요 없습니다.

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
$env:RUSTUP_TOOLCHAIN = "stable-x86_64-pc-windows-gnu"
$env:CARGO_TARGET_DIR = "target-app"
cargo build --release -p burndeck
.\target-app\release\burndeck.exe
```

처음 레일을 열면 이 PC에서 발견한 로그인으로 주석이 달린 `config.toml`을 만듭니다. 이후에는 **설정 파일 열기**로 직접 편집하세요. 저장하면 다음 분에 반영됩니다. 오류가 있으면 직전 설정을 유지하고 트레이 설명과 로그에 알립니다.

## Claude 계정 3개 연결

1. 기본 계정 A는 `CLAUDE_CONFIG_DIR`를 설정하지 않고 로그인합니다. 이미 로그인했다면 그대로 둡니다.
2. B와 C는 별도 폴더에서 각각 로그인합니다. 아래의 이메일 자리를 바꾸고 브라우저에서 계정을 확인하세요.

```powershell
New-Item -ItemType Directory -Force "$env:USERPROFILE\.claude-b" | Out-Null
$env:CLAUDE_CONFIG_DIR = "$env:USERPROFILE\.claude-b"
claude auth login --email <계정 B 이메일>
claude auth status --text
Remove-Item Env:\CLAUDE_CONFIG_DIR
```

3. C도 위 순서대로 `.claude-c`에서 로그인합니다. 평소 B나 C로 Claude Code를 쓸 때도 그 폴더를 `CLAUDE_CONFIG_DIR`로 지정합니다.
4. 레일을 처음 열거나 기존 설정에 아래 항목을 맞춰 넣습니다. 기존 Claude 항목과 `accounts = []` 줄이 있으면 중복되지 않게 정리하세요. `id`는 이 PC에서만 쓰는 별칭입니다.

```toml
[[accounts]]
id = "claude-a"
provider = "claude"
label = "Claude A"
initial = "A"

[[accounts]]
id = "claude-b"
provider = "claude"
label = "Claude B"
initial = "B"
config_dir = "~/.claude-b"

[[accounts]]
id = "claude-c"
provider = "claude"
label = "Claude C"
initial = "C"
config_dir = "~/.claude-c"
```

5. 실행 파일을 둘 위치에서 상태줄 설정을 미리 봅니다. 확인 후 각 명령 끝에 `--apply`를 붙여 적용하세요. 기존 `settings.json`은 같은 폴더에 `.bak`으로 백업하고 기존 상태줄 명령은 `--chain`으로 연결합니다.

```powershell
.\burndeck.exe claude-setup --config-dir "~/.claude"   --account claude-a
.\burndeck.exe claude-setup --config-dir "~/.claude-b" --account claude-b
.\burndeck.exe claude-setup --config-dir "~/.claude-c" --account claude-c
```

6. 각 계정의 대화형 Claude Code에서 응답을 받은 뒤 `burndeck doctor`로 상태줄 스냅샷의 유무와 나이를 확인합니다.

## 수집 경로

계정마다 `source = "official"`이 기본입니다. `"unofficial"`은 비공식 경로만 쓰고, `"official-then-unofficial"`은 공식 조회가 실패하거나 수치가 없을 때 비공식 경로를 시도합니다.

| 공급자 | 공식 | 비공식 |
|---|---|---|
| Claude | 상태줄 스냅샷, 필요 시 `claude -p "/usage"` | OAuth 사용량 GET → CLI 캐시 |
| Codex | `codex app-server` | WHAM 사용량 GET → rollout 로그 |
| Gemini (Antigravity) | `agy usage --json` | 미지원 |
| Grok | `grok usage --json` → 에이전트 과금 조회 | 과금 GET → CLI 로그 |

**`active_refresh`는 Claude만 기본값이 `true`입니다.** 스냅샷이 없거나 오래되면 Claude CLI에 최신 값을 묻습니다. 이때 CLI가 자체 로그인을 갱신할 수 있습니다. Claude에서 `false`로 두면 공식 경로는 스냅샷만 읽습니다. burndeck은 직접 토큰을 갱신하지 않습니다.

기본 조회 간격은 10분, Gemini는 30분입니다. 계정별로 `poll_minutes`를 바꾸거나 `manual = true`로 조회를 끕니다. 한도가 여러 묶음이면 `primary_scope`로 표시할 묶음을 고릅니다(예: Gemini의 `"gemini"`, `"3p"`).

## 명령

```text
burndeck doctor
burndeck fetch [--account <id>] [--source official|unofficial] [--json]
burndeck statusline --account <id> [--chain "<명령>"]
burndeck claude-setup --config-dir <폴더> --account <id> [--apply]
burndeck --demo
burndeck --self-test <폴더>
burndeck --render-png <파일> --view rail|hover|panel
burndeck --help
burndeck --version
```

## 파일과 제거

- 설정은 `%APPDATA%\burndeck\config.toml`에 있습니다.
- `%LOCALAPPDATA%\burndeck\`에 계정 상태(`states\`), 이력(`history.jsonl`), Claude 스냅샷(`claude\`), 창 상태(`ui.json`), 순환 로그(`burndeck.log`, `burndeck.log.1`)를 둡니다.
- `BURNDECK_HOME`을 지정하면 그 아래 `config\config.toml`과 `data\`를 씁니다. 공급자 로그인 폴더는 그대로입니다.

제거할 때는 시작 시 실행을 끄고 레일을 종료합니다. 상태줄을 등록했다면 백업을 참고해 각 `settings.json`의 `statusLine`을 복원하세요. 실행 파일과 위 두 폴더를 지우고 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`에 `burndeck` 값이 남아 있으면 그 값만 삭제합니다.

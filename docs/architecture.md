# 아키텍처

대상은 Windows 10/11 전용, 목표는 상주 메모리 10~20MB와 대기 중 CPU 0%입니다. 실행 파일 하나로 배포합니다.

## 스택

- **언어**: Rust (stable, `x86_64-pc-windows-gnu` 툴체인. C++ 빌드 도구 없이 빌드됨)
- **UI**: Win32 창 + Direct2D/DirectWrite 직접 렌더링. UI 프레임워크, 웹뷰, 비동기 런타임을 쓰지 않음
- **의존성**: `windows`(Win32 바인딩), `serde`/`serde_json`, `toml`. C 컴파일러가 필요한 크레이트(`ring`, `openssl` 등)는 금지
- **HTTP**: 비공식 경로에서만 필요하며 OS 내장 WinHTTP를 사용
- **동시성**: UI 스레드 하나 + 수집 워커 스레드 하나. 워커가 결과를 공유 상태에 쓰고 `PostMessage`로 UI를 깨움

## 워크스페이스

```
Cargo.toml                 워크스페이스
crates/
  core/      burndeck-core     순수 로직. Win32 의존 없음, 단위 테스트 대상
  collect/   burndeck-collect  공급자별 수집기, 프로세스 실행, WinHTTP
  app/       burndeck          실행 파일. 레일 UI, 트레이, CLI 하위 명령
```

### burndeck-core

- **모델**: `Reading`(수집 1회 결과), `UsageWindow`(창 하나: 종류, 길이, 사용률 0..1, 리셋 시각), `FetchError`(분류: signin / expired / ratelimited / unsupported / network / parse / unknown), `Trust`(live / stale / ratelimited / signin / unknown / manual)
- **정규화**: 창은 위치가 아니라 길이로 분류한다. 300분 안팎은 short(5시간), 10080분 또는 43200분은 long(주간/월간). 리셋 시각이 지난 창은 0%로 보고 "추정"으로 표시
- **페이스 계산**: `docs/design/spec-b-edge-rail.md`의 BURN 절을 그대로 구현
  - 경과 비율 `e = 1 - h/T`, 페이스 차 `d = u - e`
  - 소진 속도 `b = 0.5·(u/경과시간) + 0.5·(최근 24시간 변화/24)`, 이력이 없으면 앞 항만
  - 리셋 시 예상 사용 `P = min(1, u + b·h)`, 예상 낭비 `W = 1 - P`
  - 상태 밴드: `d < -5%p` 남는 중, `-5..+10%p` 페이스 맞음, `> +10%p` 과속, `u ≥ 100%` 완소
- **순위**: `S = W(%p) / max(h, 6) × avail × conf`. short 창이 95% 이상이면 `avail = 0`, `conf`는 live 1.0 / stale 0.6 / 그 외 0. 상위 3개에 1·2·3 배지, 1위가 "지금" 캡슐
- **설정**: 기기별 `%APPDATA%\burndeck\config.toml`. 계정 목록, 계정별 `source`(`official` 기본 / `unofficial` / `official-then-unofficial`), 폴링 간격, 도킹 위치
- **저장**: `%LOCALAPPDATA%\burndeck\` 아래 계정별 최신 스냅샷과 24시간 이력(JSONL). 토큰이나 계정 식별자는 저장하지 않음
- **문구**: 한국어 표시 문자열 생성(남은 시간, 캡션, 예측 문장)

### burndeck-collect

수집기는 `fetch(&AccountConfig) -> Result<Reading, FetchError>` 하나만 구현합니다. 공급자별 구체 경로는 `probes/`의 실측 결과를 따릅니다.

| 공급자 | official | unofficial |
|---|---|---|
| Claude | statusline 캡처 스냅샷 파일 읽기 | `api/oauth/usage` 읽기 전용 GET |
| Codex | `codex app-server` JSON-RPC | rollout 파일의 마지막 `rate_limits` |
| Gemini (Antigravity) | `agy usage --json` | (보류) |
| Grok | `grok usage --json` | CLI 과금 엔드포인트 GET |

공통 규칙:

- 토큰을 갱신하지 않고, CLI의 자격 증명·설정 파일에 쓰지 않는다
- 토큰 값은 메모리에서만 쓰고 로그·스냅샷·오류 메시지에 넣지 않는다
- 만료된 토큰이면 네트워크 호출 없이 `expired`를 돌려준다
- 자식 프로세스는 콘솔 창 없이 띄우고 시간 제한 후 반드시 종료한다
- 비공식 HTTP는 호출당 1회, 재시도 없음. 429를 받으면 다음 주기를 건너뛴다
- 폴링 간격은 계정당 기본 10분에 ±20% 지터, Antigravity는 기본 30분

### burndeck (app)

실행 파일 하나가 인자에 따라 다르게 동작합니다.

| 명령 | 동작 |
|---|---|
| `burndeck` | 레일 UI 실행 (중복 실행 방지) |
| `burndeck statusline --account <id>` | Claude Code statusline 명령으로 등록되는 캡처 도우미. stdin JSON에서 `rate_limits`를 읽어 스냅샷을 쓰고, 기존 statusline 명령이 있으면 그대로 이어서 실행 |
| `burndeck fetch [--account <id>]` | 수집을 1회 실행하고 정규화된 JSON을 출력 (점검용) |
| `burndeck doctor` | 이 PC에서 발견된 CLI와 로그인 상태를 점검 |

#### 창과 렌더링

- 레일은 `WS_POPUP` + `WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` 창. 작업 표시줄 단추가 없고 포커스를 빼앗지 않는다
- 32비트 DIB에 Direct2D DC 렌더 타깃(프리멀티플라이드 알파)으로 그린 뒤 `UpdateLayeredWindow`로 올린다. GPU 스왑체인을 만들지 않아 메모리가 가장 적다
- 다시 그리는 시점은 데이터 변경, 분 단위 틱(캡션의 남은 시간), 마우스 진입/이탈, 테마·DPI 변경뿐. 대기 중에는 타이머 하나만 돈다
- 표면은 반투명 단색(대기 88%, 호버·확장 97%). 배경 블러는 1차 범위에서 제외
- 둥근 모서리와 그림자는 비트맵 안에 직접 그린다
- Per-Monitor v2 DPI 인식. 텍스트는 DirectWrite 그레이스케일 안티에일리어싱

#### 상태와 상호작용

| 상태 | 크기(100% 배율) | 진입 |
|---|---|---|
| 접힘 | 528×56 | 기본 |
| 호버 카드 | +300×172 별도 팝업 | 링 위에 마우스 |
| 확장 | 528×488 | 레일 클릭 |

- 드래그로 이동, 화면 가장자리 12px 안에서 스냅. 위치는 설정에 저장
- 우클릭과 트레이 아이콘에서 같은 메뉴: 새로고침, 설정 파일 열기, 유령 모드, 시작 시 실행, 종료
- 전체 화면 앱이 앞에 있으면 숨김 (AppBar 알림 사용, 폴링 없음)
- Windows 라이트/다크 테마를 따라감

#### 1차 범위에서 미루는 것

세로 레일, 슬림 모드, 안쪽 5시간 링의 세부 표현, 위성 점, 토스트 알림, 설정 창(1차는 설정 파일 편집), 배경 블러, 요금 가중치.

## 여러 PC

- 설정과 상태는 기기마다 따로 둔다. 그 PC에서 발견된 로그인만 타일이 된다
- 배포는 GitHub Actions가 태그마다 `burndeck.exe`를 릴리스에 올리고, 각 PC에서 `gh release download`로 받는다
- 사용량 자체는 계정 단위로 서버에 있으므로 PC 간 동기화 없이도 값이 맞는다. 다만 Claude 공식 경로는 그 PC에서 해당 계정을 쓸 때만 갱신된다

## 빌드 환경

- `rustup`의 `stable-x86_64-pc-windows-gnu` 툴체인만 있으면 빌드된다. Visual Studio C++ 빌드 도구가 필요 없다
- `windows` 크레이트는 **0.58로 고정**한다. 이후 버전은 raw-dylib 링크를 써서 GNU 툴체인에서 `dlltool`과 어셈블러를 요구하는데, rustup이 주는 자체 포함 MinGW에는 어셈블러가 없어 빌드가 실패한다. 0.58은 미리 만들어진 임포트 라이브러리를 써서 그대로 빌드된다.
- 같은 이유로 `windows-link`나 raw-dylib에 의존하는 크레이트를 추가하지 않는다. 의존성을 추가할 때 `cargo tree`로 확인한다

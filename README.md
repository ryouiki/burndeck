# burndeck

여러 AI 구독 계정의 **한도 대비 사용량**을 한눈에 보여 주고, 리셋 전에 남은 한도를 가장 효율적으로 소진하도록 "지금 쓸 계정"을 알려 주는 데스크톱 액세서리.

> 상태: 설계 확정, 데이터 소스 실측 중. 아직 실행 가능한 앱은 없습니다.

## 무엇을 보여 주나

- 계정별 주간(또는 월간) 한도 사용률, 리셋까지 남은 시간, 5시간 창 상태
- **지금 쓸 계정 순위**: `남은 % ÷ 리셋까지 남은 시간`이 큰 순서. 5시간 창이 잠긴 계정은 건너뛰고, 오래된 값은 감점
- 값의 신뢰도: 최신 / 오래됨 / 로그인 필요 / 미확인

일반적인 사용량 미터와 색 의미가 반대입니다. 리셋이 가까운데 한도가 남아 있으면 경고(주황), 다 쓴 계정은 성공입니다.

## 대상 계정

| 계정 | 기본(공식) 경로 | 선택(비공식) 경로 |
|---|---|---|
| Claude ×3 | 계정별 `CLAUDE_CONFIG_DIR` + Claude Code statusline의 `rate_limits` | `api/oauth/usage` 읽기 전용 조회 |
| Codex ×1 | `codex app-server`의 `account/rateLimits/read` | 세션 rollout 파일의 마지막 `rate_limits` |
| Gemini 개인 (Antigravity) | `agy usage --json` | Antigravity 로컬 언어 서버 |
| Gemini 엔터프라이즈 | 회사 PC에서 로그인된 경우에만 표시 (선택 기능) | — |
| Grok ×1 | `grok usage --json` | CLI 과금 엔드포인트 읽기 전용 조회 |

기본값은 항상 공식 경로이고, 비공식 경로는 설정에서 계정별로 켜야 동작합니다.

## 원칙

- **읽기 전용**: 앱은 어떤 CLI의 토큰도 갱신하거나 자격 증명 파일에 쓰지 않습니다. 갱신은 각 CLI가 합니다.
- **토큰 비저장**: 토큰 값을 로그, 설정, 스냅샷에 남기지 않습니다.
- **저빈도 조회**: 계정당 5~10분 간격에 지터를 둡니다.
- **기기별 구성**: 여러 PC에서 쓰며, 그 PC에 로그인된 계정만 표시합니다.

## 디자인

시안 B(가장자리 레일)를 채택했습니다. 항상 위에 떠 있는 얇은 레일에 계정별 페이스 링이 놓이고, 마우스를 올리면 상세 카드가, 클릭하면 "지금 태울 순서" 패널이 열립니다.

- [docs/design/mockup-b-edge-rail.html](docs/design/mockup-b-edge-rail.html): 채택안
- [docs/design/mockup-a-tray-flyout.html](docs/design/mockup-a-tray-flyout.html), [docs/design/mockup-c-burn-board.html](docs/design/mockup-c-burn-board.html): 검토한 다른 안

시안 파일은 채팅 위젯용 HTML 조각이라 단독으로 열면 색 변수가 비어 보일 수 있습니다. 구조와 문구의 참고 자료입니다.

## 폴더

- `docs/`: 결정 사항, 디자인 시안, 데이터 소스 정리
- `probes/`: 각 데이터 소스를 실제로 호출해 본 스크립트와 가린(redacted) 응답 예시

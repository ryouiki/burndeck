# Grok

`probe.mjs`는 `grok usage --json`과 ACP `_x.ai/billing`을 이용합니다. CLI 버전과 인증 방식에 따라 지원하는 경로가 다릅니다. 에이전트를 실행하면 CLI가 설정과 로그를 갱신할 수 있습니다.

- `currentPeriod`의 시작과 종료 시각으로 창 길이를 판정합니다. 사용량 0은 `creditUsagePercent` 생략으로 나타날 수 있습니다.
- `probe-unofficial-log.mjs`는 로컬 로그에서 유효한 최신 항목을 읽습니다. 이미 종료된 기간의 사용률은 새 기간에 재사용하지 않습니다.
- `probe-unofficial-http.mjs`는 별도 HTTP 요청을 전송합니다.
- `node probes/grok/selftest.mjs`는 합성 응답과 가짜 인증 파일을 사용합니다. 실제 CLI나 네트워크가 필요하지 않습니다.

# Antigravity

`probe.mjs`는 `agy usage --json` 응답을 모델 그룹별로 정리합니다. `--log-file NUL` 옵션을 사용해 CLI가 로그 파일에 응답을 남기지 않도록 합니다. 로그인 상태 검사에는 네트워크 요청이 발생할 수 있습니다.

- 그룹별로 주간 및 5시간 버킷을 분리합니다. `remaining_fraction`은 남은 비율입니다.
- 미사용 버킷은 실제 리셋 시각이 없거나 조회 시점에 따라 이동하는 시각을 반환할 수 있습니다.
- JSON 모드에서도 오류가 표준 오류 스트림의 일반 문자열로 돌아올 수 있습니다. `sample.errors.redacted.txt`는 이 분기를 시험합니다.
- `statusline-sink.mjs`는 상태줄에서 받은 입력을 정리하는 별도 도구입니다.

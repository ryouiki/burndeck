# Claude 비공식 경로

`probe.mjs`는 CLI의 OAuth 자격 증명을 사용해 사용량을 조회하는 선택적 도구입니다. 공급자가 응답 구조나 접근 조건을 변경할 수 있습니다.

- 만료 또는 잘못된 인증 정보로 인한 401 오류를 구별합니다.
- `fixture.cli-cache-shape.redacted.json`은 CLI 사용량 캐시의 합성 예시입니다. 캐시 측정 시각은 요청 시각과 다를 수 있습니다.
- `fixture.synthetic-200.json`은 성공 응답을 가정한 파서 검사용 데이터입니다. 실제 계정의 정상 응답을 보장하지 않습니다.

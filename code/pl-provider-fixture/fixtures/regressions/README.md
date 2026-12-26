# Provider fault regression fixtures

The fixtures replay minimized synthetic responses from existing regressions. They
contain no traffic captures or account data. The production model client and Thread tests
load them via `fault::Scenario::from_json` and run the resulting steps on the
same loopback `FixtureServer` used by other scenarios.

To run a case independently, use `--case-file` and read the client endpoint
from the ready file.

```sh
cargo run --locked -p pl-provider-fixture -- \
  --case-file code/pl-provider-fixture/fixtures/regressions/responses-route-rate-limit.json \
  --ready-file /tmp/provider-replay-ready.json
```

| Case | Source and behavior |
| --- | --- |
| [Responses route rate limit](responses-route-rate-limit.json) | [#954](https://github.com/ZR233/anywork/pull/954) preserved the distinction between route rate limiting and quota exhaustion. The case returns the original reproduction payload and retry header, then accepts the same request and completes. |
| [Expired Responses continuation](responses-expired-continuation.json) | Commit `35d43998c` introduced the regression for a continuation rejected after response metadata. The rejecting frames are retained from that test. The production client must retry with full native history. |
| [Interrupted and malformed Chat SSE](chat-stream-broken-and-malformed.json) | [#593](https://github.com/ZR233/anywork/pull/593) separated retryable HTTP body failures from permanent failures in decoded SSE. This case ends one stream mid-transfer and returns the earlier reproduction's malformed JSON as a complete SSE event on the retry. |

Each file declares a required, ordered `steps` array. An inference step
matches either the current user prompt (`"match": "prompt"`, `text`) or
the complete JSON request (`"match": "exact"`, `body`). Use the
`responses_http` or `chat` transport with an HTTP `reply`, or
`responses_websocket` with ordered `frames`. A `websocket_handshake` step
takes a 4xx or 5xx HTTP `status` and rejects the upgrade before receiving a frame.

- HTTP replies declare a numeric `status` from 200 through 599, an optional list of header
  `name` and `value` pairs, and optional ordered `chunks`. Each chunk has
  exactly one `text` (UTF-8) or `hex` (bytes) field. The final `end` may
  be `complete` (the default), `disconnect` (abort the HTTP body), or
  `hang` (hold the response open until shutdown or client disconnect). Use a
  complete, empty body for status 204, 205, or 304.
- WebSocket frames use `kind: "text"` with a literal `text` field. The
  script can end with `"close"` (including a server close `code` and a
  `reason` of at most 123 UTF-8 bytes), `"disconnect"`, or `"hang"`.

The fixture sends the supplied body and text-frame payloads verbatim, including
SSE separators and malformed JSON. Axum owns HTTP framing and WebSocket frame
headers. The fixture adds no SSE completion marker to a raw response.

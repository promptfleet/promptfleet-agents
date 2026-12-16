# AI Changelogs

## 2026-12-16 — Scope operation names and resolve capability guides

- Hosts can build a compact ordered catalog from effective access decisions and select only callable releases. Assignment pins cover required guidance, optional keyed references and complete schemas. Hosts can resolve an optional reference only against the exact active pin.
- Scoped model aliases retain the original server and operation for dispatch. Changed or truncated names include a stable digest. Duplicate servers and colliding tools fail before registration, including collisions with an existing registry.
- Core and SDK library tests passed 16 and 284 cases respectively with the LLM engine and MCP client enabled. The same features passed the WASI Preview 1 check.

## 2026-12-16 — Resolve capability access and preserve productive turns

- Hosts use one decision for an application feature, an assigned deployment operation or a published Teammate operation. Account restrictions, personal opt-outs, consent and connection readiness still apply.
- An external funding owner can receive invocation receipts without imposing a second allowance. The shared policy conversion passes through optional limits on repeated observations and consecutive failures. Trimming retains the current user request and its tool exchanges.
- The combined core, SDK and client run passed 507 tests with six opt-in cases skipped. Reduced native and WASI checks passed.

## 2026-12-16 — Recover interrupted native MCP initialization

- HTTP initialization retries transient connection errors and gateway failures within a 12-second budget. Authentication and protocol failures exit immediately. The retry loop covers the handshake only.
- An interrupted first connection reproduced the missing tools before the fix. Loopback tests now cover recovery, one attempt on denial and the existing session recovery path. The combined core, SDK and client run passed 502 tests with six opt-in cases skipped. Reduced native and WASI checks passed.

## 2026-12-16 — Scope capability guides to each model request

- The registry carries each guide with its operations. Withdrawing one required operation withdraws the release. A smaller request for a checkpoint receives the previous answer and the base policy without the earlier capability guide.
- The engine accounts for guides before copying retained history. Registry merges reject duplicate releases and runtime registration rejects a collision with a built-in tool.
- The Responses reader collects nested assistant text in order and keeps calls separate. The combined core, SDK and client run passed 500 tests. Six opt-in provider tests were skipped. Reduced native and WASI checks passed.

## 2026-12-16 — Activate a versioned guide and its tools together

- Hosts can inspect a capability descriptor, check the operation grant and activate the selected instructions and tool schemas in one step. A retry can supply the previous binding digest. Activation never invokes handlers.
- Tool registries now list operations in name order and can narrow a selection while retaining execution gates.
- All 351 selected core and SDK tests passed, including denial, collision, replay, gate preservation and a skill with no tools. The reduced native build and WASI check passed.

## 2026-12-15 — Select a specific tool on Responses

- The OpenAI client now serializes a required function name at the top level of the Responses tool choice. Chat Completions and portable request serialization keep their nested function object.
- All 142 LLM client library tests passed. The tool regression compares both protocol shapes, and the WASI library check passed.

## 2026-12-15 — Preserve checkpoint tool semantics

- The agent SDK sends an explicit provider strictness setting for both regular and final turns. The checkpoint envelope allows optional branches and arbitrary event metadata. Structured results still pass through the SDK payload validator.
- All 244 SDK library tests passed with the LLM engine enabled, including the checkpoint regression. The WASI library check passed.

## 2026-12-15 — Refresh stream authorization after rate limiting

- The native streaming client now asks its auth provider for fresh headers on every HTTP 429 retry. If authorization fails, the client stops before sending another request. Retry limits and delays stay the same.
- Both loopback regression tests passed. The full client suite passed 148 checks with six live tests skipped, and the WASI check passed.

## 2026-12-15 — Route GPT-6 Luna through Responses

- Added Luna capabilities and automatic Responses selection. Hosted search uses the verified direct model, standard service tier and a single bounded web search. The previous GPT-5.4 mini snapshot no longer qualifies for this capability.
- The client suite passed 147 checks and the WASI build. A live streamed search returned a citation and a matching supplier search count.

## 2026-12-13 — Keep units and effective dates in hosted search

- Ask for concise primary-source evidence in original units. Distinguish current, future and past terms, preserve discrepancies and avoid guessed conversions.
- The instructions remain fixed across topics. URL citations still come from provider annotations. Passed 147 client checks and the WASI build. Account-dependent live checks stay opt-in.

## 2026-12-13 — Isolate public retrieval and bound independent native reads

- `llm_client::hosted_search::WebSearch` accepts a permitted provider, model and wire format. The tested route is direct OpenAI Responses on GPT-5.4 mini (2026-03-17). It uses one hosted call per separately authorized public topic. The encoder has no chat context. The decoder preserves partial evidence, reported requests, source URLs and inline citation ranges.
- `agent_sdk::agent::read_batch` checks resource conflicts before dispatch, limits concurrency and returns results in caller order. It drops running and queued reads on interruption, including Stop raised by a synchronous completion. Callers own authorization, remote settlement and the final commit.
- Verified 147 client and 335 selected SDK checks plus both WASI builds. The native scheduler is limited to the native LLM engine. Live provider tests remain opt-in.

## 2026-12-13 — Preserve text and token counts on streamed Responses

- Exposed `openai_stream_payload` and `stream::parse_stream_chunk` to transports that own authentication and accounting. Native and WASI clients use the same encoder. Only Chat Completions adds `stream_options.include_usage`.
- Responses counters accept `input_tokens` and `output_tokens`. Preserve provider usage on incomplete output. Host invocation IDs remain local.
- The parser decodes complete lines so splitting multibyte text at any byte preserves it. Both read methods now consume the same event queue. A reader that needs the event name should use `next_typed_event` and keep that payload. This removes an unbounded second copy of every consumed event.
- Verified 141 client and 330 selected SDK checks plus both WASI builds. The opt-in provider tests were excluded from this library run.

## 2026-12-12 — Carry bounded model calls and usage receipts through the engine

### Summary

- Added a host-only invocation ID to `LlmRequest`. It is skipped on input and output serialization. A provider adapter can correlate its own records without appending metadata to messages.
- Added per-dispatch receipts and an idempotent invocation log. Completion and suspension report the checked aggregate across all turns. An absent, conflicting or overflowing total stays unresolved. Observations from a failed stream are retained.
- Added a per-execution model allowance with a host-supplied upper bound. Native deadlines interrupt pending calls and tools. Forced checkpoint requests share the same execution limits and dispatch gate. No commercial rating occurs in the SDK.
- Breaking changes affect the turn invoker, configuration and request struct literals. Configure a new model budget and private receipt sink for each bounded assignment.

### Files modified

- `crates/llm/llm_client/src/types.rs`
- `crates/agent_sdk/src/agent/engine/{control,core_loop,invokers,meter,mod,tests,types}.rs`
- `crates/agent_sdk/src/agent/{finalization,llm_invoker,llm_orchestrator}.rs`
- `crates/agent_sdk/tests/invocation_receipts.rs`

### Tests

- 330 selected SDK tests and 135 model client library tests passed. Includes 25 + 50 tokens, replay and conflicting receipts, missing usage, interrupted inference, a late stream error, distinct retries and forced checkpoint limits.
- Reduced native SDK build and WASI checks for the model client and both SDK configurations passed.

## 2026-12-12 — Scope each direct-stream transcript and memory lookup

### Summary

- Added `Agent::run_scoped_stream` for host-resolved thread identity, explicitly permitted private data and reviewed team facts. Empty and omitted transcripts take the same checked path. Revoke active reads with the run's Stop flag.
- Breaking change to `LongTermMemory` and `HistoryManager`. Every entry, read, correction and deletion requires an exact partition. The host authorizes mutations. Conversation summaries remain in their originating continuation. Retrieved notes do not enter system instructions.

### Files modified

- `crates/llm_context_core/src/{memory,history,lib}.rs`
- `crates/agent_sdk/src/agent/{core,history_policy,llm_orchestrator,engine/control,engine/mod}.rs`
- `crates/agent_sdk/tests/scoped_history.rs`

### Tests

- `cargo test --locked -p pf_llm_context_core` passed 27 tests. Clippy passed for its targets.
- Selected SDK library and integration suite passed 324 tests including five outgoing-request checks for missing grants, subject separation, correction and deletion on resume, untrusted results and interrupted lookup.
- WASI checks passed for the context library, default SDK and reduced SDK with context, tools, structured I/O and observability.

## 2026-12-12 — Typed input suspension and single-use replies

### Summary

The first human question or confirmation closes the turn, discards pending
proposals and returns a typed suspension. A2A carries InputRequired. The AG-UI
driver snapshots only the effective calls and emits one interrupt. Resuming
requires a matching continuation and explicit, current answer. One pending
instance accepts at most one resolution. The host owns authentication,
durable consumption, task identity and authorization of any subsequent tool.

### Files modified

- `crates/agent_core/src/task.rs` and `crates/agent_sdk/src/conversions.rs`
- `crates/agent_sdk/src/interaction.rs`, `src/agent/` engine, registry, trace, context and runtime
- `crates/agent_sdk/src/streaming/{driver,mapper}.rs`
- `crates/agent_sdk/tests/{interaction_wait,dispatch_policy,support/scripted}.rs`

### Tests

- The two original interruption probes ran two and one unauthorized counters respectively. Both now stay at zero.
- `cargo test --locked -p pf_agent_core` passed 10 tests.
- `cargo test --locked --no-fail-fast -p pf_agent_sdk --features llm-engine,context-window,structured-io,interactive-tools,mcp-client,sub-agents,agui-stream,test-support --lib --tests` passed 319 tests. Clippy completed with existing warnings.
- WASI checks passed for both crates and the reduced engine feature set.

## 2026-12-12 — Policy composition and cancellation at tool dispatch

### Summary

The stream checks every registered tool against the full runtime and request
policies. Registry merge rejects collisions atomically and returns a Result.
The first gate can normalize arguments. Subsequent gates must authorize that
same payload. Turn invokers now receive the tool names whose events must wait
for authorization, including client-executed tools. A rejected gate terminates
the turn. Stop propagates during model calls, policy checks and tool execution.
Completing a stream normally leaves the caller's flag unchanged.

### Files modified

- `crates/agent_sdk/src/agent/{tools,tool_context,core,trace,llm_orchestrator}.rs`
- `crates/agent_sdk/src/agent/engine/{control,core_loop,invokers,mod,tests,types}.rs`
- `crates/agent_sdk/src/agent/history_policy.rs` aligns the WASI async policy with the local memory futures.
- `crates/agent_sdk/tests/dispatch_policy.rs`

### Tests

- The initial dispatch suite reproduced six failures. All ten dispatch cases now pass.
- `cargo test --locked --no-fail-fast -p pf_agent_sdk --features llm-engine,context-window,structured-io,interactive-tools,mcp-client,sub-agents,agui-stream,test-support --lib --tests` passed 312 tests.
- `cargo check --locked --target wasm32-wasip1 -p pf_agent_sdk` passed with defaults and with `--no-default-features --features llm-engine,context-window,structured-io,interactive-tools,agent-observability`.
- SDK Clippy completed with existing warnings.

## 2026-12-12 — SDK delegation tests and tool gate feature boundaries

### Summary

The delegation test executor now fails explicitly if asked to run a frontend
tool. Both variants of the gate future require the same engine feature as
their output type, restoring builds without the engine.

### Files modified

- `crates/agent_sdk/tests/sub_agent_delegation.rs`
- `crates/agent_sdk/src/agent/tools.rs`

### Tests

- `cargo test --locked --no-fail-fast -p pf_agent_sdk --features llm-engine,context-window,structured-io,interactive-tools,mcp-client,sub-agents,agui-stream,test-support --lib --tests` passed all 302 tests, including all 12 delegation tests.
- `cargo check --locked -p pf_agent_sdk` passed on native and with `--target wasm32-wasip1`.

## 2026-07-19 — A2A streaming server observability lifecycle

### Summary

Extended the native A2A server request span across `SendStreamingMessage` SSE
execution. Streaming now propagates the server trace context while the agent
stream is polled, records terminal success/error/cancellation status, emits the
standard A2A request metrics, flushes the completed span, and closes abandoned
client streams as cancelled instead of omitting the run entirely.

### Files modified

- `crates/a2a_http_server/src/native_server.rs` — shared request telemetry
  lifecycle for JSON-RPC and streaming A2A execution.
- `crates/a2a_http_server/tests/streaming_integration.rs` — regression coverage
  proving the A2A server trace context remains active during SSE stream polling.

### Tests

- `cargo test -p a2a_http_server --features 'event-stream observability' --test streaming_integration`: **passed** (4 tests).
- `cargo check --target wasm32-wasip1 -p a2a_http_server --features 'event-stream observability'`: **passed**.

## 2026-07-18 — Standard AG-UI interrupts, frontend tools, and async auth adapters

### Summary

Completed the standard AG-UI application contract: canonical tool messages and
correlation, request-declared frontend tools, state/message snapshots, and
`RUN_FINISHED.outcome` interrupt/resume semantics. Added composable
resource-bound authentication adapters for Node 20 and Python 3.11, including
async KMS signing and single-flight token refresh. Interrupt snapshots now
retain assistant tool calls and correlated pending tool results, and canonical
resume entries replace the pending result before the resumed LLM turn.

### Files modified

- `crates/agent_core` and `crates/agent_sdk` — tool roles/parts, frontend tool
  registration and collision rejection, canonical request context/state/resume,
  official interrupt outcomes, replay-complete stream snapshots, and resolved
  interaction results in resumed model history.
- `sdks/typescript` — authenticated fetch composition for standard clients and
  Node 20 support.
- `sdks/python` — Python 3.11 support plus async signer, transport, token cache,
  and authorization-header APIs.

### Tests

- `cargo test -p pf_agent_sdk --all-features --lib`: **passed** (273 tests).
- `cargo test -p pf_agent_sdk --features event-stream`: **passed** (227 unit,
  1 A2A integration, and 5 streaming seam tests).
- `cargo check --target wasm32-wasip1 -p pf_agent_core`: **passed**.
- `cargo check --target wasm32-wasip1 -p pf_agent_sdk --no-default-features --features agui-agent,wasm-optimized`: **passed**.
- `npm test` in `sdks/typescript`: **passed** (3 tests).
- Python 3.11 isolated environment, `pytest -q` in `sdks/python`: **passed** (4 tests).

## 2026-07-11 — Inline document and image inputs for agent runs

### Summary

Added a provider-neutral inline file content part, exact OpenAI Responses `input_file` mapping, and an AG-UI path that carries malware-scanned current-turn attachment bytes into LLM requests without retaining file bytes in conversation history. Centralized pre-serialization validation now applies the same MIME, detail, strict Base64, decoded-size, aggregate-size, and part-count safety contract to OpenAI, Anthropic, and Google requests.

### Files modified

- `crates/llm/llm_client/src/types.rs` — added `ChatContentPart::FileBase64` and its constructor.
- `crates/llm/llm_client/src/multimodal.rs` and `src/lib.rs` — added the allocation-free shared validator for canonical file/image MIME types, detail values, strict RFC 4648 Base64, 50 MB decoded part/aggregate limits, and five file inputs plus five image inputs per request.
- `crates/llm/llm_client/src/providers/openai.rs` — mapped image/PDF/DOCX inputs and applied shared validation to Chat Completions and Responses request paths while retaining Responses-only PDF detail.
- `crates/llm/llm_client/src/providers/anthropic.rs` and `providers/google.rs` — kept file mapping exhaustive using native document/inline-data shapes and applied shared validation before serialization.
- `crates/agent_sdk/src/agui.rs` — decoded bounded AG-UI file parts and removed file bytes from retained history.
- `crates/agent_sdk/src/agent/llm_orchestrator.rs` — mapped current-user image and document bytes to multimodal LLM content while continuing to omit historical files.
- Workspace and `pf_agent_sdk` manifests — added the WASM-compatible `base64` dependency.

### Tests

- `cargo test -p pf_llm_client`: **passed** (134 unit tests, 2 integration tests, 2 doctests; 6 live tests ignored).
- `cargo test -p pf_agent_sdk --features agui-agent file_input_tests`: **passed** (2 focused AG-UI-to-LLM seam tests).
- `cargo check --target wasm32-wasip1 -p pf_llm_client`: **passed**.
- `cargo check --target wasm32-wasip1 -p pf_agent_sdk --features llm-engine`: **passed**.

### Notes

- The broader `pf_agent_sdk --features agui-agent` run passed all 221 unit tests and all attachment-relevant tests, but still has one unrelated pre-existing `streaming_seam_harness::test_driver_with_test_pipeline` event-sequence expectation mismatch.

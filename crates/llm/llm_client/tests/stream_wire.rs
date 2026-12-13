use llm_client::{
    openai_stream_payload, stream::{parse_stream_chunk, StreamWireFormat},
    ChatMessage, LlmRequest, SseParser, StreamEvent, Usage,
};
use serde_json::json;

#[test]
fn test_stream_payload_uses_protocol_specific_usage_flags_and_preserves_input() {
    let request = LlmRequest {
        invocation_id: Some("local-only".into()),
        model: "test".into(),
        max_tokens: Some(64),
        messages: vec![ChatMessage {
            role: "user".into(), content: Some("Short reply".into()), ..Default::default()
        }],
        ..Default::default()
    };
    let chat = openai_stream_payload(&request, StreamWireFormat::ChatCompletions).unwrap();
    let responses = openai_stream_payload(&request, StreamWireFormat::Responses).unwrap();
    for payload in [&chat, &responses] {
        assert_eq!(payload["stream"], true);
        assert!(!payload.to_string().contains("local-only"));
    }
    assert_eq!(chat["stream_options"], json!({ "include_usage": true }));
    assert!(responses.get("stream_options").is_none());
    assert_eq!(responses["max_output_tokens"], 64);
    assert_eq!(chat["messages"][0]["content"], "Short reply");
    assert_eq!(responses["input"][0]["content"], "Short reply");
}

#[test]
fn test_responses_stream_handles_unicode_byte_splits_and_partial_usage_without_retaining_a_copy() {
    let mut parser = SseParser::new();
    let stream = concat!(
        "data: {\"type\":\"response.output_text.delta\",\"delta\":\"£60 — 🏡\"}\r\n\r\n",
        "event: response.incomplete\n",
        "data: {\"type\":\"response.incomplete\",\"response\":{\"usage\":{\"input_tokens\":8,",
        "\"output_tokens\":17,\"total_tokens\":25}}}\n\n",
    );
    for byte in stream.as_bytes() { parser.feed(&[*byte]); }
    let decode = |payload: String| parse_stream_chunk(StreamWireFormat::Responses, &payload).unwrap();
    assert_eq!(decode(parser.next_event().unwrap()), vec![
        StreamEvent::ContentDelta { delta: "£60 — 🏡".into() }
    ]);
    let (kind, data) = parser.next_typed_event().unwrap();
    assert_eq!(kind.as_deref(), Some("response.incomplete"));
    assert_eq!(decode(data), vec![StreamEvent::Done {
        finish_reason: Some("incomplete".into()),
        usage: Some(Usage { prompt_tokens: Some(8), completion_tokens: Some(17), total_tokens: Some(25) }),
    }]);
    assert!(parser.next_event().is_none() && parser.next_typed_event().is_none());
    assert_eq!(parser.pending_bytes(), 0);
}

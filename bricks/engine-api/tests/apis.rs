//! Each API's stream and its own form of tool results, against a stand-in on this computer.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::{Router, body::Body, extract::State, http::StatusCode, response::{IntoResponse, Response}};
use engine_api::{ApiDriver, ApiEngine, ApiKind, Patience};
use engine_port::{EngineDriver, EngineFailure, EngineMessage, EngineOutcome, EngineToolCall, EngineTurn, FailureKind, TurnLinks};
use serde_json::{Value, json};
use tokio::sync::watch;
use turn_port::{DenyAll, ToolDef, TurnEvent, TurnObserver};
use uuid::Uuid;

#[derive(Default)]
struct Watch(Mutex<Vec<TurnEvent>>);
impl TurnObserver for Watch {
    fn on_event(&self, event: TurnEvent) {
        self.0.lock().unwrap().push(event);
    }
}
impl Watch {
    fn text(&self) -> String {
        self.0.lock().unwrap().iter().filter_map(|e| if let TurnEvent::Text { delta } = e { Some(delta.as_str()) } else { None }).collect()
    }
    fn has(&self, want: impl Fn(&TurnEvent) -> bool) -> bool {
        self.0.lock().unwrap().iter().any(want)
    }
}

/// Answers each request with the next of `answers` (status, body), and keeps what was asked.
#[derive(Clone, Default)]
struct Api {
    answers: Arc<Mutex<Vec<(u16, String)>>>,
    asked: Arc<Mutex<Vec<Value>>>,
}
async fn answer(State(api): State<Api>, body: String) -> Response {
    api.asked.lock().unwrap().push(serde_json::from_str(&body).unwrap_or(Value::Null));
    let (status, text) = api.answers.lock().unwrap().remove(0);
    (StatusCode::from_u16(status).unwrap(), Body::from(text)).into_response()
}
async fn serve(answers: Vec<(u16, String)>) -> (Api, String) {
    let api = Api { answers: Arc::new(Mutex::new(answers)), ..Api::default() };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(answer).with_state(api.clone());
    tokio::spawn(async move { axum::serve(listener, router).await });
    (api, url)
}
fn sse(events: &[Value]) -> String {
    events.iter().map(|e| format!("data: {e}\n\n")).collect()
}
fn driver(kind: ApiKind, url: &str) -> ApiDriver {
    let local = kind == ApiKind::Ollama;
    ApiDriver::new(ApiEngine { id: "test".into(), name: "Test API".into(), kind, url: url.into(), key: Some("sk-secret-key".into()), local, patience: Patience { quiet: None, tries: Some(0), ..Patience::default() } })
}
fn turn() -> EngineTurn {
    let mut turn = EngineTurn::new(Uuid::new_v4(), "bot", "/tmp");
    turn.model = "m1".into();
    turn.instructions = "Be kind.".into();
    turn.messages = vec![EngineMessage::user("What is in a.md?")];
    turn.tools = vec![ToolDef { name: "read_file".into(), description: "Reads".into(), parameters: json!({ "type": "object" }) }];
    turn
}
async fn run(driver: &ApiDriver, turn: EngineTurn) -> (Result<EngineOutcome, EngineFailure>, Arc<Watch>) {
    let watch_ = Arc::new(Watch::default());
    let (_tx, cancel) = watch::channel(false);
    (driver.run_turn(turn, TurnLinks::new(watch_.clone(), Arc::new(DenyAll), cancel)).await, watch_)
}
/// The chat after one tool call was run.
fn with_result(mut turn: EngineTurn, done: &EngineOutcome) -> EngineTurn {
    turn.messages.push(EngineMessage::Assistant { text: done.text.clone(), tool_calls: done.tool_calls.clone() });
    let call = &done.tool_calls[0];
    turn.messages.push(EngineMessage::ToolResult { call_id: call.id.clone(), name: call.name.clone(), ok: true, text: "hello".into() });
    turn
}

#[tokio::test]
async fn openai_streams_words_and_puts_a_tool_call_together() {
    let first = sse(&[
        json!({ "choices": [{ "delta": { "reasoning_content": "hmm" } }] }),
        json!({ "choices": [{ "delta": { "content": "Let me " } }] }),
        json!({ "choices": [{ "delta": { "content": "look." } }] }),
        json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "read_file", "arguments": "{\"pa" } }] } }] }),
        json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "function": { "arguments": "th\":\"a.md\"}" } }] }, "finish_reason": "tool_calls" }] }),
        json!({ "choices": [], "usage": { "prompt_tokens": 100, "completion_tokens": 7, "prompt_tokens_details": { "cached_tokens": 60 } } }),
    ]) + "data: [DONE]\n\n";
    let second = sse(&[json!({ "choices": [{ "delta": { "content": "It says hello." }, "finish_reason": "stop" }] })]) + "data: [DONE]\n\n";
    let (api, url) = serve(vec![(200, first), (200, second)]).await;
    let api_driver = driver(ApiKind::OpenAi, &url);
    let (done, seen) = run(&api_driver, turn()).await;
    let done = done.unwrap();
    assert_eq!((done.text.as_str(), seen.text().as_str()), ("Let me look.", "Let me look."));
    assert_eq!(done.tool_calls, [EngineToolCall { id: "c1".into(), name: "read_file".into(), arguments: json!({ "path": "a.md" }) }]);
    assert_eq!((done.usage.prompt_tokens, done.usage.cached_prompt_tokens, done.usage.completion_tokens), (100, 60, 7));
    assert!(seen.has(|e| matches!(e, TurnEvent::Thinking { delta } if delta == "hmm")));

    let (again, _) = run(&api_driver, with_result(turn(), &done)).await;
    assert_eq!(again.unwrap().text, "It says hello.");
    let asked = api.asked.lock().unwrap()[1].clone();
    assert_eq!(asked["messages"][2]["tool_calls"][0]["function"]["arguments"], "{\"path\":\"a.md\"}");
    assert_eq!(asked["messages"][3], json!({ "role": "tool", "tool_call_id": "c1", "content": "hello" }));
}

#[tokio::test]
async fn anthropic_streams_and_takes_results_as_blocks() {
    let first = sse(&[
        json!({ "type": "message_start", "message": { "usage": { "input_tokens": 10, "cache_read_input_tokens": 90, "output_tokens": 1 } } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": "Looking." } }),
        json!({ "type": "content_block_start", "index": 1, "content_block": { "type": "tool_use", "id": "t1", "name": "read_file", "input": {} } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "{\"path\":" } }),
        json!({ "type": "content_block_delta", "index": 1, "delta": { "type": "input_json_delta", "partial_json": "\"a.md\"}" } }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "tool_use" }, "usage": { "output_tokens": 20 } }),
        json!({ "type": "message_stop" }),
    ]);
    let overloaded = sse(&[json!({ "type": "error", "error": { "type": "overloaded_error", "message": "Overloaded" } })]);
    let (api, url) = serve(vec![(200, first), (200, overloaded)]).await;
    let api_driver = driver(ApiKind::Anthropic, &url);
    let (done, _) = run(&api_driver, turn()).await;
    let done = done.unwrap();
    assert_eq!(done.tool_calls[0].arguments, json!({ "path": "a.md" }));
    assert_eq!((done.usage.prompt_tokens, done.usage.cached_prompt_tokens, done.usage.completion_tokens), (100, 90, 20));

    let (failed, _) = run(&api_driver, with_result(turn(), &done)).await;
    assert_eq!(failed.unwrap_err().kind, FailureKind::Unavailable);
    let asked = api.asked.lock().unwrap()[1].clone();
    assert_eq!(asked["system"], "Be kind.");
    assert_eq!(asked["messages"][1]["content"][1], json!({ "type": "tool_use", "id": "t1", "name": "read_file", "input": { "path": "a.md" } }));
    assert_eq!(asked["messages"][2], json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": "t1", "content": "hello", "is_error": false }] }));
}

#[tokio::test]
async fn ollama_streams_lines_and_gets_its_context_size() {
    let first = [
        json!({ "message": { "thinking": "hmm" }, "done": false }),
        json!({ "message": { "content": "Looking.", "tool_calls": [{ "function": { "name": "read_file", "arguments": { "path": "a.md" } } }] }, "done": false }),
        json!({ "message": { "content": "" }, "done": true, "done_reason": "stop", "prompt_eval_count": 50, "eval_count": 5 }),
    ]
    .map(|l| format!("{l}\n"))
    .concat();
    let second = format!("{}\n", json!({ "message": { "content": "It says hello." }, "done": true }));
    let (api, url) = serve(vec![(200, first), (200, second)]).await;
    let mut asks = turn();
    (asks.max_context, asks.effort) = (Some(32_768), Some("off".into()));
    let api_driver = driver(ApiKind::Ollama, &format!("{url}/v1"));
    let (done, _) = run(&api_driver, asks.clone()).await;
    let done = done.unwrap();
    assert_eq!((done.tool_calls[0].name.as_str(), done.usage.prompt_tokens, done.context.limit_tokens), ("read_file", 50, Some(32_768)));
    let (again, _) = run(&api_driver, with_result(asks, &done)).await;
    assert_eq!(again.unwrap().text, "It says hello.");
    let asked = api.asked.lock().unwrap().clone();
    assert_eq!((asked[0]["options"]["num_ctx"].as_u64(), asked[0]["think"].as_bool()), (Some(32_768), Some(false)));
    assert_eq!(asked[1]["messages"][3], json!({ "role": "tool", "tool_name": "read_file", "content": "hello" }));
}

#[tokio::test]
async fn a_cut_answer_is_carried_on_and_a_dead_stream_fails_plainly() {
    let cut = sse(&[json!({ "choices": [{ "delta": { "content": "The cat sat on" } }] })]);
    let rest = sse(&[json!({ "choices": [{ "delta": { "content": " the mat." }, "finish_reason": "stop" }] })]);
    let (api, url) = serve(vec![(200, cut), (200, rest), (200, String::new()), (200, String::new()), (200, String::new())]).await;
    let api_driver = driver(ApiKind::OpenAi, &url);
    let (done, seen) = run(&api_driver, turn()).await;
    assert_eq!((done.unwrap().text.as_str(), seen.text().as_str()), ("The cat sat on the mat.", "The cat sat on the mat."));
    assert_eq!(api.asked.lock().unwrap()[1]["messages"][2]["content"], "The cat sat on");
    let (failed, _) = run(&api_driver, turn()).await;
    let failed = failed.unwrap_err();
    assert_eq!(failed.kind, FailureKind::Broken);
    assert!(failed.message.contains("stopped answering partway"), "{failed}");
}

#[tokio::test]
async fn a_refusal_is_the_right_kind_and_never_shows_the_key() {
    let said = |words: &str| json!({ "error": { "message": words } }).to_string();
    let (_, url) = serve(vec![(401, said("bad key sk-secret-key")), (429, said("slow down")), (400, said("maximum context length is 8192 tokens, more than that was sent"))]).await;
    let api_driver = driver(ApiKind::OpenAi, &url);
    let key = run(&api_driver, turn()).await.0.unwrap_err();
    assert_eq!(key.kind, FailureKind::NotSignedIn);
    assert!(!key.message.contains("sk-secret-key"), "{key}");
    assert_eq!(run(&api_driver, turn()).await.0.unwrap_err().kind, FailureKind::Limit);
    let long = run(&api_driver, turn()).await.0.unwrap_err();
    assert_eq!((long.kind, long.holds_tokens), (FailureKind::TooLong, Some(8192)));
}

#[tokio::test]
async fn what_a_model_cant_do_is_left_out_and_a_broken_call_goes_back() {
    let bad_call = sse(&[json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "read_file", "arguments": "{oops" } }] }, "finish_reason": "tool_calls" }] })]);
    let good = sse(&[json!({ "choices": [{ "delta": { "content": "Done." }, "finish_reason": "stop" }] })]);
    let no_tools = json!({ "error": "m1 does not support tools" }).to_string();
    let (api, url) = serve(vec![(200, bad_call), (200, good.clone()), (400, no_tools), (200, good)]).await;
    let api_driver = driver(ApiKind::OpenAi, &url);
    assert_eq!(run(&api_driver, turn()).await.0.unwrap().text, "Done.");
    assert!(api.asked.lock().unwrap()[1]["messages"][3]["content"].as_str().unwrap().contains("weren't valid JSON"));
    let (done, seen) = run(&api_driver, turn()).await;
    assert_eq!(done.unwrap().text, "Done.");
    assert!(seen.has(|e| matches!(e, TurnEvent::Notice { text } if text.contains("can't use tools"))));
    assert!(api.asked.lock().unwrap()[3]["tools"].is_null());
}

#[tokio::test]
async fn a_stop_ends_a_silent_answer_at_once() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api_driver = driver(ApiKind::OpenAi, &format!("http://{}", listener.local_addr().unwrap()));
    let (stop, cancel) = watch::channel(false);
    let running = tokio::spawn(async move { api_driver.run_turn(turn(), TurnLinks::quiet(cancel)).await });
    let _held = listener.accept().await.unwrap();
    stop.send(true).unwrap();
    let ended = tokio::time::timeout(std::time::Duration::from_secs(5), running).await.unwrap().unwrap();
    assert_eq!(ended.unwrap_err().kind, FailureKind::Cancelled);
}

#[tokio::test]
async fn a_model_that_stops_mid_task_is_told_to_go_on() {
    let stops = sse(&[json!({ "choices": [{ "delta": { "content": "Now I'll read the file." }, "finish_reason": "stop" }] })]);
    let goes_on = sse(&[json!({ "choices": [{ "delta": { "tool_calls": [{ "index": 0, "id": "c1", "function": { "name": "read_file", "arguments": "{}" } }] }, "finish_reason": "tool_calls" }] })]);
    let (_, url) = serve(vec![(200, stops.clone()), (200, goes_on), (200, stops.clone()), (200, stops.clone()), (200, stops.clone()), (200, stops), (200, sse(&[json!({ "choices": [{ "delta": {}, "finish_reason": "length" }] })]))]).await;
    let api_driver = driver(ApiKind::OpenAi, &url);
    let (done, seen) = run(&api_driver, turn()).await;
    assert_eq!(done.unwrap().tool_calls.len(), 1);
    assert!(seen.has(|e| matches!(e, TurnEvent::Notice { text } if text.contains("told it to carry on"))));
    assert_eq!(run(&api_driver, turn()).await.0.unwrap().stop_reason.as_deref(), Some("stalled"), "three times at most");
    let mut plain = turn();
    plain.tools.clear();
    assert!(run(&api_driver, plain).await.0.unwrap_err().message.contains("answered with nothing"));
}

/// A server that answers every request the same way, and counts them.
async fn always(body: &'static str) -> (Arc<std::sync::atomic::AtomicUsize>, String) {
    let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = asked.clone();
    let app = Router::new().fallback(move || {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        async move { body }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (asked, url)
}

/// A model on this computer that answers badly for ever is asked less and less often.
#[tokio::test]
async fn a_local_model_that_never_answers_well_makes_no_tight_loop() {
    for bad in [
        // An answer that ends without saying so; the same with nothing in it; an empty one; only a promise.
        "{\"message\":{\"content\":\"A fine name\"}}\n",
        "{\"message\":{\"content\":\"\"}}\n",
        "{\"message\":{\"content\":\"\"},\"done\":true}\n",
        "{\"message\":{\"content\":\"Let me check.\"},\"done\":true}\n",
        "{\"message\":{\"content\":\"more \"},\"done\":true,\"done_reason\":\"length\"}\n",
        "not json at all",
    ] {
        let (asked, url) = always(bad).await;
        let patience = Patience { first_wait: Duration::from_millis(100), ..Patience::default() };
        let driver = ApiDriver::new(ApiEngine { id: "test".into(), name: "Local".into(), kind: ApiKind::Ollama, url, key: None, local: true, patience });
        let (stop, cancel) = watch::channel(false);
        let mut turn = turn();
        turn.tools = vec![ToolDef { name: "look".into(), description: String::new(), parameters: json!({}) }];
        let watch = Arc::new(Watch::default());
        let links = TurnLinks::new(watch.clone(), Arc::new(DenyAll), cancel);
        let running = tokio::spawn(async move { driver.run_turn(turn, links).await });
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert!(!running.is_finished(), "{bad}: it goes on until Stop");
        // 100, 200, 400, 800 ms: four waits at most, and three asks that are free.
        let asks = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert!((2..=8).contains(&asks), "{bad}: asked {asks} times");
        stop.send(true).unwrap();
        assert_eq!(running.await.unwrap().unwrap_err().kind, FailureKind::Cancelled);
    }
}

/// A stream that never ends is let go, and the answer so far is kept.
#[tokio::test]
async fn an_answer_that_never_ends_is_stopped() {
    let app = Router::new().fallback(|| async {
        let line = format!("{}\n", json!({ "message": { "content": "la ".repeat(1000) } }));
        axum::body::Body::from_stream(futures_util::stream::repeat_with(move || Ok::<_, std::io::Error>(line.clone())))
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    let driver = ApiDriver::new(ApiEngine { id: "test".into(), name: "Local".into(), kind: ApiKind::Ollama, url, key: None, local: true, patience: Patience::default() });
    let (done, _) = tokio::time::timeout(Duration::from_secs(20), run(&driver, turn())).await.expect("it is let go");
    let done = done.unwrap();
    assert_eq!(done.stop_reason.as_deref(), Some("length"));
    assert!(done.text.len() < 600_000, "{}", done.text.len());
}

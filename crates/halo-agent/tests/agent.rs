//! End-to-end runs against a fake Gemini server: no network, no tokens spent. Each test scripts
//! Gemini's replies, runs the real agent with the real tools, and checks what was sent back.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use halo_agent::{Agent, AgentOptions, Settings};
use halo_gemini::{UsageMetadata, cost_usd, price_for};
use halo_protocol::{Event, RunOutcome};
use halo_tools::{AskMode, Registry, ToolCx};
use serde_json::{Value, json};
use tokio::sync::mpsc;

enum Reply {
    Sse(Vec<Value>),
    Error(u16, Value),
}

#[derive(Default)]
struct Fake {
    replies: VecDeque<Reply>,
    requests: Vec<Value>,
}

type Shared = Arc<Mutex<Fake>>;

async fn gemini(State(fake): State<Shared>, headers: HeaderMap, body: String) -> Response {
    let mut fake = fake.lock().unwrap();
    assert_eq!(headers["x-goog-api-key"], "test-key");
    fake.requests.push(serde_json::from_str(&body).expect("requests are JSON"));
    match fake.replies.pop_front() {
        Some(Reply::Sse(chunks)) => {
            let body: String = chunks.iter().map(|c| format!("data: {c}\r\n\r\n")).collect();
            ([(header::CONTENT_TYPE, "text/event-stream")], body).into_response()
        }
        Some(Reply::Error(status, body)) => (StatusCode::from_u16(status).unwrap(), body.to_string()).into_response(),
        None => (StatusCode::BAD_REQUEST, r#"{"error":{"code":400,"message":"no scripted reply"}}"#).into_response(),
    }
}

struct Harness {
    agent: Arc<Agent>,
    events: mpsc::UnboundedReceiver<Event>,
    fake: Shared,
    home: tempfile::TempDir,
    data: tempfile::TempDir,
}

const MODEL: &str = "gemini-3.8-flash";

fn settings() -> Settings {
    Settings {
        model: MODEL.into(),
        thinking_level: "low".into(),
        max_steps: 10,
        max_cost_per_run_usd: 1.0,
        max_cost_per_day_usd: 5.0,
        ask: AskMode::Never,
    }
}

async fn harness(replies: Vec<Reply>, key: Option<&'static str>) -> Harness {
    let fake: Shared = Arc::new(Mutex::new(Fake { replies: replies.into(), requests: Vec::new() }));
    let app = Router::new().route("/v1beta/models/{call}", post(gemini)).with_state(fake.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join("Downloads")).unwrap();
    std::fs::write(home.path().join("Downloads/big.bin"), vec![1u8; 5_000]).unwrap();
    std::fs::write(home.path().join("Downloads/small.txt"), "hi").unwrap();
    let data = tempfile::tempdir().unwrap();

    let (tx, events) = mpsc::unbounded_channel();
    let agent = Agent::new(AgentOptions {
        gemini_base_url: format!("http://{address}"),
        data_dir: data.path().to_path_buf(),
        tools: Registry::builtin(),
        tool_cx: ToolCx::new(home.path().to_path_buf(), data.path().to_path_buf()),
        key: Arc::new(move || Ok(key.map(String::from))),
        events: Arc::new(move |event| {
            let _ = tx.send(event);
        }),
    })
    .unwrap();
    Harness { agent, events, fake, home, data }
}

impl Harness {
    /// Collects this run's events up to and including `run_finished`.
    async fn finish(&mut self, run_id: &str) -> Vec<Event> {
        let mut seen = Vec::new();
        loop {
            let event = tokio::time::timeout(Duration::from_secs(15), self.events.recv())
                .await
                .expect("the run should finish")
                .expect("events keep coming");
            if event.run_id() != Some(run_id) {
                continue;
            }
            let done = matches!(event, Event::RunFinished { .. });
            seen.push(event);
            if done {
                return seen;
            }
        }
    }

    /// Waits for the next approval request and returns its id.
    async fn approval(&mut self) -> String {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(15), self.events.recv()).await.unwrap().unwrap();
            if let Event::ApprovalRequested { approval_id, .. } = event {
                return approval_id;
            }
        }
    }

    fn requests(&self) -> Vec<Value> {
        self.fake.lock().unwrap().requests.clone()
    }
}

fn finished(events: &[Event]) -> (RunOutcome, Option<String>, u32, Option<f64>) {
    match events.last() {
        Some(Event::RunFinished { outcome, message, steps, cost_usd, .. }) => {
            (*outcome, message.clone(), *steps, *cost_usd)
        }
        other => panic!("expected run_finished, got {other:?}"),
    }
}

fn text_of(events: &[Event]) -> String {
    events
        .iter()
        .filter_map(|e| match e {
            Event::TextDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn text_reply(text: &str) -> Reply {
    Reply::Sse(vec![json!({
        "candidates": [{"content": {"role": "model", "parts": [{"text": text}]}, "finishReason": "STOP"}],
        "usageMetadata": {"promptTokenCount": 50, "candidatesTokenCount": 5}
    })])
}

#[tokio::test]
async fn finds_the_biggest_file_with_signatures_kept_and_costs_counted() {
    let usage1 = json!({"promptTokenCount": 1000, "candidatesTokenCount": 100, "thoughtsTokenCount": 50});
    let usage2 = json!({"promptTokenCount": 2000, "cachedContentTokenCount": 1000, "candidatesTokenCount": 20});
    let mut h = harness(
        vec![
            Reply::Sse(vec![
                json!({"candidates": [{"content": {"role": "model", "parts": [{"text": "Vou "}]}}]}),
                json!({
                    "candidates": [{"content": {"role": "model", "parts": [
                        {"text": "procurar."},
                        {"functionCall": {"name": "find_files", "args": {"root": "Downloads", "limit": 1}, "id": "c1"},
                         "thoughtSignature": "sig-1"}
                    ]}, "finishReason": "STOP"}],
                    "usageMetadata": usage1
                }),
            ]),
            Reply::Sse(vec![json!({
                "candidates": [{"content": {"role": "model", "parts": [{"text": "O maior é big.bin."}]}, "finishReason": "STOP"}],
                "usageMetadata": usage2
            })]),
            text_reply("De nada!"),
        ],
        Some("test-key"),
    )
    .await;

    let (session_id, run_id) = h.agent.send(None, "liste o maior arquivo de Downloads", settings()).unwrap();
    let events = h.finish(&run_id).await;
    let (outcome, message, steps, cost) = finished(&events);
    assert_eq!(outcome, RunOutcome::Done, "{message:?}");
    assert_eq!(steps, 2);
    assert_eq!(text_of(&events), "Vou procurar.O maior é big.bin.");
    assert!(
        events.iter().any(
            |e| matches!(e, Event::ToolCallStarted { tool, call_id, .. } if tool == "find_files" && call_id == "c1")
        )
    );
    assert!(events.iter().any(|e| matches!(e, Event::ToolCallFinished { ok: true, .. })));

    // Cost = both answers at today's price.
    let price = price_for(MODEL, SystemTime::now()).unwrap();
    let expected = cost_usd(price, &serde_json::from_value::<UsageMetadata>(usage1).unwrap())
        + cost_usd(price, &serde_json::from_value::<UsageMetadata>(usage2).unwrap());
    assert!((cost.unwrap() - expected).abs() < 1e-12);

    let requests = h.requests();
    assert_eq!(requests.len(), 2);
    let first = &requests[0];
    assert!(first["systemInstruction"]["parts"][0]["text"].as_str().unwrap().contains("You are Halo"));
    let names: Vec<&str> = first["tools"][0]["functionDeclarations"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, Registry::builtin().names(), "every tool, sorted by name");
    assert_eq!(first["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW");
    assert_eq!(first["toolConfig"]["functionCallingConfig"]["mode"], "AUTO");

    // The model turn goes back exactly as received (text joined, signature on its part)…
    let second = &requests[1]["contents"];
    assert_eq!(
        second[1],
        json!({"role": "model", "parts": [
            {"text": "Vou procurar."},
            {"functionCall": {"name": "find_files", "args": {"root": "Downloads", "limit": 1}, "id": "c1"},
             "thoughtSignature": "sig-1"}
        ]})
    );
    // …followed by the tool result, matched by id.
    let response = &second[2]["parts"][0]["functionResponse"];
    assert_eq!(second[2]["role"], "user");
    assert_eq!(response["id"], "c1");
    assert_eq!(response["name"], "find_files");
    assert!(response["response"]["output"]["files"][0]["path"].as_str().unwrap().ends_with("big.bin"));

    // Same conversation: the whole history is sent again.
    let (same, run2) = h.agent.send(Some(session_id.clone()), "obrigado", settings()).unwrap();
    assert_eq!(same, session_id);
    let events = h.finish(&run2).await;
    assert_eq!(finished(&events).0, RunOutcome::Done);
    let third = &h.requests()[2]["contents"];
    let roles: Vec<&str> = third.as_array().unwrap().iter().map(|c| c["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "model", "user", "model", "user"]);

    // Everything is in the session log and the day's ledger.
    let log = std::fs::read_to_string(h.data.path().join("sessions").join(format!("{session_id}.jsonl"))).unwrap();
    assert!(log.lines().any(|l| l.contains(r#""kind":"tool""#) && l.contains("find_files")));
    assert_eq!(log.lines().filter(|l| l.contains(r#""kind":"run""#)).count(), 2);
    assert_eq!(h.agent.cost_summary(&settings()).today_runs, 2);
}

#[tokio::test]
async fn risky_tools_wait_for_approval_and_a_no_is_respected() {
    let mut h = harness(
        vec![
            Reply::Sse(vec![json!({
                "candidates": [{"content": {"role": "model", "parts": [
                    {"functionCall": {"name": "run_shell", "args": {"command": "New-Item -ItemType File marker.txt"}, "id": "c9"}}
                ]}, "finishReason": "STOP"}]
            })]),
            text_reply("Ok, não executei."),
        ],
        Some("test-key"),
    )
    .await;

    let risky = Settings { ask: AskMode::Risky, ..settings() };
    let (_, run_id) = h.agent.send(None, "crie um arquivo", risky).unwrap();
    let approval_id = h.approval().await;
    assert!(h.agent.respond_approval(&approval_id, false));
    assert!(!h.agent.respond_approval(&approval_id, true), "an approval is answered once");
    let events = h.finish(&run_id).await;

    assert_eq!(finished(&events).0, RunOutcome::Done);
    assert!(events.iter().any(|e| matches!(e, Event::ApprovalResolved { approved: false, .. })));
    assert!(events.iter().any(|e| matches!(e, Event::ToolCallFinished { ok: false, .. })));
    assert!(!h.home.path().join("marker.txt").exists(), "a declined command must not run");
    let response = &h.requests()[1]["contents"][2]["parts"][0]["functionResponse"];
    assert_eq!(response["id"], "c9");
    assert!(response["response"]["error"].as_str().unwrap().contains("declined"));
}

#[tokio::test]
async fn rate_limits_are_waited_out() {
    let mut h = harness(
        vec![
            Reply::Error(
                429,
                json!({"error": {"code": 429, "message": "slow down", "status": "RESOURCE_EXHAUSTED",
                    "details": [{"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "0.05s"}]}}),
            ),
            text_reply("oi"),
        ],
        Some("test-key"),
    )
    .await;

    let (_, run_id) = h.agent.send(None, "oi", settings()).unwrap();
    let events = h.finish(&run_id).await;
    assert_eq!(finished(&events).0, RunOutcome::Done);
    assert!(events.iter().any(|e| matches!(e, Event::GeminiWaiting { attempt: 1, delay_ms: 50, .. })));
    assert_eq!(text_of(&events), "oi");
    assert_eq!(h.requests().len(), 2);
}

#[tokio::test]
async fn a_daily_quota_stops_at_once() {
    let mut h = harness(
        vec![Reply::Error(
            429,
            json!({"error": {"code": 429, "message": "Quota exceeded", "status": "RESOURCE_EXHAUSTED",
                "details": [{"@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "50400s"}]}}),
        )],
        Some("test-key"),
    )
    .await;

    let (_, run_id) = h.agent.send(None, "oi", settings()).unwrap();
    let events = h.finish(&run_id).await;
    let (outcome, message, _, _) = finished(&events);
    assert_eq!(outcome, RunOutcome::Failed);
    let message = message.unwrap();
    assert!(message.contains("again in 14 h"), "{message}");
    assert!(!events.iter().any(|e| matches!(e, Event::GeminiWaiting { .. })), "no point waiting 14 hours");
    assert_eq!(h.requests().len(), 1);
}

#[tokio::test]
async fn no_key_fails_clearly_without_calling_gemini() {
    let mut h = harness(vec![], None).await;
    let (_, run_id) = h.agent.send(None, "oi", settings()).unwrap();
    let events = h.finish(&run_id).await;
    let (outcome, message, steps, _) = finished(&events);
    assert_eq!(outcome, RunOutcome::Failed);
    assert!(message.unwrap().contains("halo key set"));
    assert_eq!(steps, 0);
    assert!(h.requests().is_empty());
    assert_eq!(h.agent.cost_summary(&settings()).today_runs, 0, "a run that never reached Gemini is not counted");
}

#[tokio::test]
async fn cancel_during_an_approval_leaves_a_valid_history() {
    let mut h = harness(
        vec![
            Reply::Sse(vec![json!({
                "candidates": [{"content": {"role": "model", "parts": [
                    {"functionCall": {"name": "run_shell", "args": {"command": "Get-Date"}, "id": "c1"}}
                ]}, "finishReason": "STOP"}]
            })]),
            text_reply("ok"),
        ],
        Some("test-key"),
    )
    .await;

    let risky = Settings { ask: AskMode::Risky, ..settings() };
    let (session_id, run_id) = h.agent.send(None, "que horas são?", risky).unwrap();
    h.approval().await;
    assert!(h.agent.cancel(&run_id));
    let events = h.finish(&run_id).await;
    assert_eq!(finished(&events).0, RunOutcome::Cancelled);

    let (_, run2) = h.agent.send(Some(session_id), "deixa pra lá", settings()).unwrap();
    assert_eq!(finished(&h.finish(&run2).await).0, RunOutcome::Done);
    let contents = &h.requests()[1]["contents"];
    let roles: Vec<&str> = contents.as_array().unwrap().iter().map(|c| c["role"].as_str().unwrap()).collect();
    assert_eq!(roles, ["user", "model", "user", "model", "user"]);
    assert_eq!(contents[2]["parts"][0]["functionResponse"]["id"], "c1");
}

#[tokio::test]
async fn limits_stop_runs() {
    let call = || {
        Reply::Sse(vec![json!({
            "candidates": [{"content": {"role": "model", "parts": [
                {"functionCall": {"name": "list_dir", "args": {"path": "Downloads"}}}
            ]}, "finishReason": "STOP"}]
        })])
    };
    let mut h = harness(vec![call(), call(), call()], Some("test-key")).await;
    let tight = Settings { max_steps: 2, ..settings() };
    let (session_id, run_id) = h.agent.send(None, "liste sem parar", tight).unwrap();
    let events = h.finish(&run_id).await;
    let (outcome, message, steps, _) = finished(&events);
    assert_eq!(outcome, RunOutcome::Limit);
    assert!(message.unwrap().contains("max_steps"));
    assert_eq!(steps, 2);

    // A conversation can't take two messages at once, and the day's budget is enforced.
    let broke = Settings { max_cost_per_day_usd: 0.0, ..settings() };
    let err = h.agent.send(Some(session_id), "mais", broke).unwrap_err();
    assert!(err.to_string().contains("budget"), "{err}");
}

//! End-to-end tests: a real gateway on a random port, real WebSocket clients.

use std::time::Duration;

use aureola_client::{Client, ClientError, read_gateway_info};
use aureola_core::{ConfigStore, Paths};
use aureola_daemon::{Daemon, Shutdown};
use aureola_protocol::methods::OkResult;
use aureola_protocol::rpc::codes;
use aureola_protocol::{Event, ServerMessage};
use futures_util::{SinkExt, StreamExt};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::{self, Message};

struct TestDaemon {
    _dir: tempfile::TempDir,
    paths: Paths,
    daemon: Daemon,
    shutdown: Shutdown,
}

async fn start() -> TestDaemon {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    paths.ensure().unwrap();
    let (config, _) = ConfigStore::open(paths.config_file()).unwrap();
    let shutdown = Shutdown::new();
    let daemon = aureola_daemon::start(paths.clone(), config, shutdown.clone()).await.unwrap();
    TestDaemon { _dir: dir, paths, daemon, shutdown }
}

#[tokio::test]
async fn ping_info_and_config() {
    let t = start().await;
    let client = Client::connect_discovered(&t.paths, "test").await.unwrap();
    assert_eq!(client.auth().protocol, aureola_protocol::PROTOCOL_VERSION);

    client.ping().await.unwrap();
    let info = client.info().await.unwrap();
    assert_eq!(info.pid, std::process::id());
    assert_eq!(info.clients, 1);
    assert_eq!(info.config_file, t.paths.config_file());

    let config = client.config().await.unwrap();
    assert_eq!(config["gemini"]["model"], aureola_core::config::DEFAULT_GEMINI_MODEL);
    assert_eq!(read_gateway_info(&t.paths).unwrap().port, t.daemon.port());
}

#[tokio::test]
async fn wrong_token_is_rejected() {
    let t = start().await;
    let mut info = read_gateway_info(&t.paths).unwrap();
    info.token = "0".repeat(64);
    match Client::connect(&info, "intruder").await {
        Err(ClientError::Rpc(e)) => assert_eq!(e.code, codes::UNAUTHORIZED),
        Err(other) => panic!("expected an RPC error, got {other}"),
        Ok(_) => panic!("a wrong token was accepted"),
    }
}

#[tokio::test]
async fn calls_before_auth_are_refused() {
    let t = start().await;
    let info = read_gateway_info(&t.paths).unwrap();
    let (mut ws, _) = tokio_tungstenite::connect_async(info.ws_url()).await.unwrap();
    ws.send(Message::text(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#)).await.unwrap();

    let Some(Ok(Message::Text(text))) = ws.next().await else { panic!("no reply") };
    let ServerMessage::Response(response) = serde_json::from_str(text.as_str()).unwrap() else {
        panic!("expected a response")
    };
    assert_eq!(response.into_result().unwrap_err().code, codes::UNAUTHORIZED);
}

#[tokio::test]
async fn foreign_origin_is_forbidden() {
    let t = start().await;
    let info = read_gateway_info(&t.paths).unwrap();
    let mut request = info.ws_url().into_client_request().unwrap();
    request.headers_mut().insert("Origin", "https://evil.example".parse().unwrap());

    match tokio_tungstenite::connect_async(request).await {
        Err(tungstenite::Error::Http(response)) => assert_eq!(response.status(), 403),
        Err(other) => panic!("expected HTTP 403, got {other}"),
        Ok(_) => panic!("a foreign origin was accepted"),
    }
}

#[tokio::test]
async fn subscribers_see_other_clients_come_and_go() {
    let t = start().await;
    let watcher = Client::connect_discovered(&t.paths, "watcher").await.unwrap();
    let (_, mut events) = watcher.subscribe().await.unwrap();

    let other = Client::connect_discovered(&t.paths, "second").await.unwrap();
    let id = other.auth().client_id;
    let connected = next_event(&mut events).await;
    assert_eq!(connected, Event::ClientConnected { client_id: id, client: "second".into() });

    drop(other);
    let disconnected = next_event(&mut events).await;
    assert_eq!(disconnected, Event::ClientDisconnected { client_id: id, client: "second".into() });
}

#[tokio::test]
async fn shutdown_over_rpc_stops_the_daemon_and_cleans_up() {
    let t = start().await;
    let client = Client::connect_discovered(&t.paths, "test").await.unwrap();
    let (_, mut events) = client.subscribe().await.unwrap();

    assert!(client.shutdown().await.unwrap().ok);
    assert_eq!(next_event(&mut events).await, Event::ShuttingDown);
    assert!(t.shutdown.is_triggered());

    let mut watcher_events = events;
    tokio::time::timeout(Duration::from_secs(5), t.daemon.stopped()).await.expect("daemon stopped");
    // `stopped` waited for the session to close, so the connection is gone by now.
    let closed =
        tokio::time::timeout(Duration::from_millis(500), async { while watcher_events.recv().await.is_some() {} })
            .await;
    assert!(closed.is_ok(), "the client connection should be closed after stopped()");
    assert!(!t.paths.gateway_file().exists(), "gateway.json should be removed");
    assert!(matches!(Client::connect_discovered(&t.paths, "late").await, Err(ClientError::NotRunning)));
}

#[tokio::test]
async fn agent_answers_through_the_gateway() {
    use aureola_protocol::RunOutcome;
    use aureola_protocol::methods::{self, CostSummary, SendParams, SendResult};

    // A fake Gemini that always says "Olá!".
    let fake = axum::Router::new().route(
        "/v1beta/models/{call}",
        axum::routing::post(|| async {
            let chunk = serde_json::json!({
                "candidates": [{"content": {"role": "model", "parts": [{"text": "Olá!"}]}, "finishReason": "STOP"}],
                "usageMetadata": {"promptTokenCount": 10, "candidatesTokenCount": 2}
            });
            ([("content-type", "text/event-stream")], format!("data: {chunk}\r\n\r\n"))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, fake).await.unwrap() });

    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::under(dir.path());
    paths.ensure().unwrap();
    let (config, _) = ConfigStore::open(paths.config_file()).unwrap();
    let shutdown = Shutdown::new();
    let options = aureola_daemon::DaemonOptions {
        gemini_base_url: format!("http://{address}"),
        gemini_key: std::sync::Arc::new(|| Ok(Some("test-key".into()))),
        extra_tools: Vec::new(),
        workbench: None,
        memory: false,
        waker: None,
    };
    let daemon = aureola_daemon::start_with(paths.clone(), config, shutdown.clone(), options).await.unwrap();

    let client = Client::connect_discovered(&paths, "test").await.unwrap();
    let (_, mut events) = client.subscribe().await.unwrap();
    let sent: SendResult = client
        .call(
            methods::SESSION_SEND,
            SendParams { session_id: None, text: "oi".into(), spoken: false, attachments: Vec::new() },
        )
        .await
        .unwrap();

    let mut text = String::new();
    loop {
        match next_event(&mut events).await {
            Event::TextDelta { text: delta, .. } => text.push_str(&delta),
            Event::RunFinished { run_id, outcome, cost_usd, .. } if run_id == sent.run_id => {
                assert_eq!(outcome, RunOutcome::Done);
                assert!(cost_usd.unwrap() > 0.0);
                break;
            }
            _ => {}
        }
    }
    assert_eq!(text, "Olá!");

    let summary: CostSummary = client.call(methods::COST_SUMMARY, ()).await.unwrap();
    assert_eq!(summary.today_runs, 1);
    assert_eq!(summary.model, aureola_core::config::DEFAULT_GEMINI_MODEL);

    let bad = client.call::<_, SendResult>(methods::SESSION_SEND, serde_json::json!({"txt": "x"})).await;
    assert!(matches!(bad, Err(ClientError::Rpc(e)) if e.code == codes::INVALID_PARAMS));
    let stale = client
        .call::<_, OkResult>(methods::APPROVAL_RESPOND, serde_json::json!({"approval_id": "a-x", "approve": true}))
        .await;
    assert!(matches!(stale, Err(ClientError::Rpc(e)) if e.code == codes::REFUSED));

    shutdown.trigger();
    tokio::time::timeout(Duration::from_secs(5), daemon.stopped()).await.expect("daemon stopped");
}

async fn next_event(events: &mut tokio::sync::mpsc::UnboundedReceiver<aureola_protocol::EventEnvelope>) -> Event {
    tokio::time::timeout(Duration::from_secs(3), events.recv())
        .await
        .expect("event within 3 s")
        .expect("event channel open")
        .event
}

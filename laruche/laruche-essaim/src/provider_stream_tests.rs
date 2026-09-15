//! Regression tests against the actual HTTP/SSE adapter, using a loopback-only fixture.
use futures_util::StreamExt;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn read_fixture(body: String, incomplete_http: bool) -> Vec<crate::streaming::OllamaChunk> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 8192];
        loop {
            let n = socket.read(&mut chunk).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&chunk[..n]);
            if let Some(end) = request.windows(4).position(|w| w == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]);
                let len = headers
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if request.len() >= end + 4 + len {
                    break;
                }
            }
        }
        let claimed_length = body.len() + if incomplete_http { 100 } else { 0 };
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {claimed_length}\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    });
    let messages = vec![serde_json::json!({"role":"user", "content":"fixture"})];
    let stream = crate::providers::provider_chat_stream(
        "openai",
        "audit-fixture",
        &messages,
        0.0,
        16,
        "",
        Some(&base),
        "",
        None,
    )
    .await
    .unwrap();
    let chunks = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        stream.collect::<Vec<_>>(),
    )
    .await
    .unwrap();
    server.await.unwrap();
    chunks
}

#[tokio::test]
async fn done_preserves_explicit_length() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Super, l'app est\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let chunks = read_fixture(body.into(), false).await;
    let reasons: Vec<_> = chunks
        .iter()
        .filter_map(|c| c.finish_reason.as_deref())
        .collect();
    assert_eq!(reasons, ["length", "length"]);
    // FournisseurPont keeps the most recent non-None finish_reason.
    assert_eq!(reasons.last(), Some(&"length"));
}

#[tokio::test]
async fn reasoning_only_never_becomes_answer() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"I need to make a move, let me think\"},\"finish_reason\":null}]}\n\n",
        "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let chunks = read_fixture(body.into(), false).await;
    assert!(chunks.iter().all(|c| c.text.is_empty()));
    assert!(chunks.iter().any(|c| c.reasoning.is_some()));
    assert_eq!(
        chunks
            .iter()
            .filter_map(|c| c.finish_reason.as_deref())
            .next_back(),
        Some("length")
    );
}

#[tokio::test]
async fn http_disconnect_is_an_explicit_stream_error() {
    let body =
        "data: {\"choices\":[{\"delta\":{\"content\":\"unfinished\"},\"finish_reason\":null}]}\n\n";
    let chunks = read_fixture(body.into(), true).await;
    assert!(chunks.iter().any(|c| c.text == "unfinished"));
    assert_eq!(
        chunks.last().unwrap().finish_reason.as_deref(),
        Some("stream_error")
    );
}

#[tokio::test]
async fn usage_does_not_overwrite_terminal_reason() {
    for reason in ["stop", "length", "tool_calls"] {
        let body = format!("data: {{\"choices\":[{{\"delta\":{{}},\"finish_reason\":\"{reason}\"}}]}}\n\ndata: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":10,\"completion_tokens\":5}}}}\n\ndata: [DONE]\n\n");
        let chunks = read_fixture(body, false).await;
        assert!(chunks
            .iter()
            .filter_map(|c| c.finish_reason.as_deref())
            .all(|r| r == reason));
        assert!(chunks
            .iter()
            .any(|c| c.eval_count == Some(5) && c.prompt_eval_count == Some(10)));
    }
}

#[tokio::test]
async fn eof_without_terminal_is_not_a_success() {
    let body =
        "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"},\"finish_reason\":null}]}\n\n";
    let chunks = read_fixture(body.into(), false).await;
    assert_eq!(
        chunks.last().unwrap().finish_reason.as_deref(),
        Some("stream_error")
    );
}

#[tokio::test]
async fn unfinished_tool_call_at_done_is_not_executable() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"write\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n"
    );
    let chunks = read_fixture(body.into(), false).await;
    assert!(chunks.iter().all(|c| c.tool_calls.is_none()));
    assert_eq!(
        chunks.last().unwrap().finish_reason.as_deref(),
        Some("stream_error")
    );
}

/// The "LaRuche local" provider: the essaim asks the resolver where the model
/// is served, then streams from that address through the OpenAI adapter like
/// any other provider. Simulated engine: a loopback fixture answering SSE.
#[tokio::test]
async fn laruche_local_resolves_then_streams_like_openai() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 65536];
        let n = socket.read(&mut buf).await.unwrap();
        let req = String::from_utf8_lossy(&buf[..n]).to_string();
        // The alias the resolver gave is the model the request names.
        assert!(req.contains("\"model\":\"alias-fixture\""), "{req}");
        let body = "data: {\"choices\":[{\"delta\":{\"content\":\"Bon\"}}]}\n\n\
                    data: {\"choices\":[{\"delta\":{\"content\":\"jour\"},\"finish_reason\":\"stop\"}]}\n\n\
                    data: [DONE]\n\n";
        socket.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes()).await.unwrap();
        socket.write_all(body.as_bytes()).await.unwrap();
        socket.shutdown().await.unwrap();
    });
    let base_pour_resolveur = base.clone();
    crate::providers::set_resolveur_local(std::sync::Arc::new(move |d: crate::providers::DemandeLocale| {
        let base = base_pour_resolveur.clone();
        Box::pin(async move {
            if d.modele == "inconnu" {
                return Err(crate::providers::RefusLocal { status: 422, message: "unknown model".into() });
            }
            if d.avec_images {
                return Err(crate::providers::RefusLocal { status: 400, message: "no vision projector".into() });
            }
            Ok(crate::providers::ServeurLocal { base, alias: "alias-fixture".into() })
        })
    }));
    let messages = vec![serde_json::json!({"role":"user", "content":"salut"})];
    let stream = crate::providers::provider_chat_stream(
        crate::providers::PROVIDER_LARUCHE_LOCAL, "mon-modele", &messages, 0.0, 16, "", None, "", None,
    )
    .await
    .unwrap();
    let chunks = tokio::time::timeout(std::time::Duration::from_secs(5), stream.collect::<Vec<_>>()).await.unwrap();
    server.await.unwrap();
    let texte: String = chunks.iter().map(|c| c.text.clone()).collect();
    assert_eq!(texte, "Bonjour");
    assert!(chunks.last().map(|c| c.done).unwrap_or(false));
    // A model the resolver does not know: a 422 the loop treats as final.
    let err = crate::providers::provider_chat_stream(
        crate::providers::PROVIDER_LARUCHE_LOCAL, "inconnu", &messages, 0.0, 16, "", None, "", None,
    )
    .await
    .err()
    .expect("refused");
    let pe = err.downcast_ref::<crate::providers::ProviderError>().expect("typed");
    assert_eq!(pe.status, 422);
    // An image for a model without vision: a 400 the weather reads as an image refusal.
    let avec_image = vec![serde_json::json!({"role":"user", "content":"vois", "attachments":[{"kind":"image","mime_type":"image/png","data":"AAAA"}]})];
    let err = crate::providers::provider_chat_stream(
        crate::providers::PROVIDER_LARUCHE_LOCAL, "mon-modele", &avec_image, 0.0, 16, "", None, "", None,
    )
    .await
    .err()
    .expect("refused");
    let pe = err.downcast_ref::<crate::providers::ProviderError>().expect("typed");
    assert_eq!(pe.status, 400);
    assert!(pe.body.contains("no vision projector"));
}

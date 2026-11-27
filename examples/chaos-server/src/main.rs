use axum::{Router, extract::State, http::StatusCode, routing::get};
use future_chaos::{
    BlockingFutureBuilder, DelayedFutureBuilder, ExtraYields, MergedPolicy, MergedPolicyBuilder,
    NeverFinish, Strategy, chaos,
};
use reqwest::Client;
use std::{error::Error, io, time::Duration};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> io::Result<()> {
    let app = Router::new()
        .route("/health", get(|| async { "ok\n" }))
        .route("/work", get(work))
        .route("/never-finish", get(never_finish))
        .with_state(Client::new());

    let listener = TcpListener::bind("127.0.0.1:3000").await?;
    eprintln!("Listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app).await
}

#[chaos(policy = ExtraYields::default())]
async fn work() -> Result<&'static str, StatusCode> {
    load_message().await
}

// This boundary stands in for an async database or downstream service call.
#[chaos(policy = DelayedFutureBuilder::default()
    .delay(Duration::from_millis(10)..Duration::from_millis(100))
    .build()
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?)]
async fn load_message() -> Result<&'static str, StatusCode> {
    tokio::time::sleep(Duration::from_millis(20)).await;
    Ok("work complete\n")
}

async fn never_finish(State(client): State<Client>) -> Result<String, StatusCode> {
    // Keep the timeout outside the chaos future so it can progress even when
    // NeverFinish prevents the client call from being polled.
    match tokio::time::timeout(Duration::from_secs(1), call_backend(&client)).await {
        Ok(Ok(message)) => Ok(message),
        Ok(Err(error)) => {
            eprintln!("Backend request failed: {error}");
            Err(StatusCode::BAD_GATEWAY)
        }
        Err(_) => Err(StatusCode::GATEWAY_TIMEOUT),
    }
}

fn backend_policy() -> Result<MergedPolicy, Box<dyn Error + Send + Sync>> {
    let blocking = BlockingFutureBuilder::default()
        .block(Duration::from_millis(1)..Duration::from_millis(10))
        .build()?;
    let delay = DelayedFutureBuilder::default()
        .delay(Duration::from_millis(10)..Duration::from_millis(100))
        .build()?;

    Ok(MergedPolicyBuilder::default()
        .policies(vec![
            Box::new(NeverFinish),
            Box::new(blocking),
            Box::new(delay),
        ])
        .strategy(Strategy::SelectRandom)
        .build()?)
}

#[chaos(policy = backend_policy()?)]
async fn call_backend(client: &Client) -> Result<String, Box<dyn Error + Send + Sync>> {
    Ok(client
        .get("http://127.0.0.1:3000/health")
        .send()
        .await?
        .error_for_status()?
        .text()
        .await?)
}

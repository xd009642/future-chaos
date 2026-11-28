use axum::{Router, extract::State, http::StatusCode, routing::get};
use future_chaos::{
    BlockingFutureBuilder, DelayedFutureBuilder, ExtraYields, MergedPolicy, MergedPolicyBuilder,
    NeverFinish, Strategy, chaos,
};
use reqwest::Client;
use std::{
    error::Error,
    io,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::net::TcpListener;
use tokio::time::Instant;

const PUBLICATION_CAPACITY: usize = 8;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Default)]
struct AppState {
    client: Client,
    publications_in_flight: AtomicUsize,
}

#[tokio::main]
async fn main() -> io::Result<()> {
    let app = Router::new()
        .route("/health", get(|| async { "ok\n" }))
        .route("/work", get(work))
        .route("/never-finish", get(never_finish))
        .route("/leaky-work", get(leaky_work))
        .route("/capacity", get(capacity))
        .with_state(Arc::new(AppState::default()));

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

async fn never_finish(State(state): State<Arc<AppState>>) -> Result<String, StatusCode> {
    // Keep the timeout outside the chaos future so it can progress even when
    // NeverFinish prevents the client call from being polled.
    match tokio::time::timeout(REQUEST_TIMEOUT, call_backend(&state.client)).await {
        Ok(Ok(message)) => Ok(message),
        Ok(Err(error)) => {
            eprintln!("Backend request failed: {error}");
            Err(StatusCode::BAD_GATEWAY)
        }
        Err(_) => Err(StatusCode::GATEWAY_TIMEOUT),
    }
}

async fn capacity(State(state): State<Arc<AppState>>) -> String {
    format!(
        "publication slots in use: {}/{}\n",
        state.publications_in_flight.load(Ordering::Relaxed),
        PUBLICATION_CAPACITY,
    )
}

async fn leaky_work(State(state): State<Arc<AppState>>) -> Result<String, StatusCode> {
    let deadline = Instant::now() + REQUEST_TIMEOUT;
    let request = async {
        let message = call_backend(&state.client).await.map_err(|error| {
            eprintln!("Backend request failed: {error}");
            StatusCode::BAD_GATEWAY
        })?;

        publish_message(&state, message, deadline).await
    };

    tokio::time::timeout_at(deadline, request)
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
}

async fn publish_message(
    state: &AppState,
    message: String,
    deadline: Instant,
) -> Result<String, StatusCode> {
    // Timeout polls the request before its timer. Do not reserve capacity for
    // publication if the backend only completes on an already-expired poll.
    if Instant::now() >= deadline {
        return Err(StatusCode::GATEWAY_TIMEOUT);
    }

    state
        .publications_in_flight
        .try_update(Ordering::Relaxed, Ordering::Relaxed, |in_flight| {
            (in_flight < PUBLICATION_CAPACITY).then_some(in_flight + 1)
        })
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;

    // Deliberate bug: dropping this future during publication skips the manual
    // release. Reserving only after the backend call keeps this window narrow.
    let message = finish_publication(message).await;
    state.publications_in_flight.fetch_sub(1, Ordering::Relaxed);
    Ok(message)
}

#[chaos(policy = ExtraYields::default())]
async fn finish_publication(message: String) -> String {
    tokio::time::sleep(Duration::from_millis(1)).await;
    message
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::{future::Future, task::Context};

    /// Successful publication releases its slot, allowing later requests through.
    #[tokio::test]
    async fn completed_publications_release_capacity() {
        let state = AppState::default();

        for _ in 0..=PUBLICATION_CAPACITY {
            assert_eq!(
                publish_message(&state, "ok".into(), Instant::now() + REQUEST_TIMEOUT).await,
                Ok("ok".into()),
            );
            assert_eq!(state.publications_in_flight.load(Ordering::Relaxed), 0);
        }
    }

    /// Deliberately reproduce the example's bug without depending on random timing.
    #[tokio::test]
    async fn cancellation_during_publication_leaks_capacity() {
        let state = AppState::default();
        let mut cx = Context::from_waker(std::task::Waker::noop());

        for expected_in_flight in 1..=PUBLICATION_CAPACITY {
            let mut publication = Box::pin(publish_message(
                &state,
                "ok".into(),
                Instant::now() + REQUEST_TIMEOUT,
            ));
            assert!(publication.as_mut().poll(&mut cx).is_pending());
            drop(publication);

            assert_eq!(
                state.publications_in_flight.load(Ordering::Relaxed),
                expected_in_flight,
            );
        }

        assert_eq!(
            publish_message(&state, "ok".into(), Instant::now() + REQUEST_TIMEOUT).await,
            Err(StatusCode::SERVICE_UNAVAILABLE),
        );
    }

    /// Backend completion after the deadline must not reserve a publication slot.
    #[tokio::test]
    async fn expired_requests_do_not_reserve_capacity() {
        let state = AppState::default();

        assert_eq!(
            publish_message(&state, "ok".into(), Instant::now()).await,
            Err(StatusCode::GATEWAY_TIMEOUT),
        );
        assert_eq!(state.publications_in_flight.load(Ordering::Relaxed), 0);
    }
}

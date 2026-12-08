use std::{process::ExitCode, sync::Arc, time::Duration};
use tokio::{
    sync::{Mutex, oneshot},
    task::{JoinHandle, yield_now},
    time::timeout,
};

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let lock = Arc::new(Mutex::new(()));
    let background = start_background_task(lock.clone()).await;
    let outcome = timeout(Duration::from_millis(500), do_stuff(lock.clone())).await;
    let released_before_watchdog = background.is_finished();
    background.await.expect("background task panicked");

    match outcome {
        Err(_) if released_before_watchdog => {
            assert!(lock.try_lock().is_ok(), "cancelling op1 must free the lock");
            println!(
                "Futurelock reproduced: op2 was still waiting after the background task released the lock."
            );
            ExitCode::SUCCESS
        }
        Ok(()) if !cfg!(feature = "future-chaos") => ExitCode::SUCCESS,
        outcome => {
            eprintln!("Unexpected result from do_stuff: {outcome:?}");
            ExitCode::FAILURE
        }
    }
}

async fn start_background_task(lock: Arc<Mutex<()>>) -> JoinHandle<()> {
    let (acquired, ready) = oneshot::channel();
    let task = tokio::spawn(async move {
        let _guard = lock.lock().await;
        acquired.send(()).expect("main is waiting for the lock");
        hold_lock().await;
        println!("background task: releasing lock");
    });
    ready.await.expect("background task must acquire the lock");
    task
}

#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::DelayedFutureBuilder::default()
        .delay(Duration::from_millis(20)..Duration::from_millis(30))
        .build()
        .expect("delay range supplied"))
)]
async fn hold_lock() {
    yield_now().await;
}

async fn do_stuff(lock: Arc<Mutex<()>>) {
    let mut future1 = Box::pin(do_async_thing("op1", lock.clone()));
    tokio::select! {
        _ = &mut future1 => println!("do_stuff: op1 finished"),
        _ = yield_now() => {
            // Borrowing future1 above leaves op1 in the mutex queue ahead of
            // op2. Dropping future1 here would cancel its reservation.
            do_async_thing("op2", lock).await;
        }
    }
    println!("do_stuff: all done");
}

async fn do_async_thing(label: &str, lock: Arc<Mutex<()>>) {
    println!("{label}: waiting for lock");
    let _guard = lock.lock().await;
    println!("{label}: acquired lock");
}

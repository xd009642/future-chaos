use std::{process::ExitCode, time::Duration};
use tokio::{sync::Mutex, time::timeout};

#[derive(Debug, PartialEq, Eq)]
enum Completed {
    Primary,
    Fallback,
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    let lock = Mutex::new(());
    // The watchdog belongs outside the stuck task's operation so it keeps being
    // polled even after select! commits to the fallback.
    let outcome = timeout(Duration::from_millis(100), run(&lock)).await;
    match outcome {
        Err(_) if cfg!(feature = "future-chaos") => {
            // timeout owns and drops run(), including its abandoned primary.
            assert!(lock.try_lock().is_ok(), "watchdog must release the mutex");
            println!("Futurelock reproduced: fallback could not acquire the mutex.");
            println!("The watchdog cancelled the operation and released the mutex.");
            ExitCode::SUCCESS
        }
        Ok(Completed::Primary) if !cfg!(feature = "future-chaos") => {
            println!("Without chaos, primary completes before fallback starts.");
            ExitCode::SUCCESS
        }
        outcome => {
            eprintln!("Unexpected outcome: {outcome:?}");
            ExitCode::FAILURE
        }
    }
}

async fn run(lock: &Mutex<()>) -> Completed {
    let mut primary = Box::pin(operation(lock));
    tokio::select! {
        // Poll primary first. Fallback yields once so the instrumented primary
        // can get past the mutex acquisition's injected yield and take the lock.
        biased;
        _ = &mut primary => Completed::Primary,
        _ = tokio::task::yield_now() => {
            // Deliberate bug in chaos mode: primary still owns the mutex, but
            // select! no longer polls it while this handler waits for that mutex.
            // Fix: insert `drop(primary);` here to cancel it and release its guard
            // before awaiting the fallback. This assumes cancellation is acceptable;
            // otherwise run the primary in a separate task so it keeps progressing.
            operation(lock).await;
            Completed::Fallback
        }
    }
}

#[cfg_attr(
    feature = "future-chaos",
    future_chaos::chaos(policy = future_chaos::ExtraYields::default())
)]
async fn operation(lock: &Mutex<()>) {
    let _guard = lock.lock().await;
    do_work().await;
}

async fn do_work() {}

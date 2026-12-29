//! Integration harness only. Invoked by the loopback fixture, never the app.
use atm_infrastructure::pi_rpc::{PiSession, PromptResult, ShutdownProof};
use std::{path::PathBuf, time::Duration};
use tokio::{process::Command, sync::watch, time::sleep};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let mut command = Command::new(args.next().ok_or("fixture executable required")?);
    command.args(args);
    let marker =
        PathBuf::from(std::env::var_os("ATM_SLOW_MARKER").ok_or("fixture marker missing")?);
    let mut session = PiSession::spawn_trusted(command)?;
    let outcome = async {
        session
            .handshake("atm-fixture", "atm-fixture", Duration::from_secs(30))
            .await?;
        let result = session
            .prompt("fixture-probe", Duration::from_secs(30))
            .await?;
        if result != PromptResult::Completed("ATM_FINAL_OK".into()) {
            return Err("unexpected fixture result".into());
        }
        let (cancel, rx) = watch::channel(false);
        let cancellation = tokio::spawn(async move {
            for _ in 0..500 {
                if marker.is_file() {
                    let _ = cancel.send(true);
                    return true;
                }
                sleep(Duration::from_millis(20)).await;
            }
            false
        });
        let result = session
            .prompt_cancellable("fixture-abort", Duration::from_secs(30), rx)
            .await;
        if !cancellation.await? || result? != PromptResult::Cancelled {
            return Err("in-flight abort not confirmed".into());
        }
        Ok::<_, Box<dyn std::error::Error>>(())
    }
    .await;
    if session.shutdown(Duration::from_secs(5)).await != ShutdownProof::Stopped {
        return Err("Pi process group stop not confirmed".into());
    }
    outcome?;
    println!(
        "PASS: production transport against pinned Pi, actual synthetic provider and tool, in-flight abort and group exit"
    );
    Ok(())
}

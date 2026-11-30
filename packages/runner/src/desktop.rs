use std::io::{BufRead, Read};
use tokamaq_worker::runner::{REMOTE_COMMAND_BYTES, RemoteCommand};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub(super) fn access(
    commands: watch::Sender<RemoteCommand>,
    stop: CancellationToken,
) -> anyhow::Result<String> {
    let mut frame = [0; 65];
    std::io::stdin().read_exact(&mut frame)?;
    anyhow::ensure!(frame[64] == b'\n', "Invalid desktop handshake");
    std::thread::Builder::new()
        .name("desktop-control".into())
        .spawn(move || {
            let mut stdin = std::io::stdin().lock();
            let mut line = Vec::new();
            loop {
                line.clear();
                let mut input = (&mut stdin).take(REMOTE_COMMAND_BYTES as u64);
                if !matches!(input.read_until(b'\n', &mut line), Ok(1..))
                    || line.last() != Some(&b'\n')
                {
                    break;
                }
                let Ok(command) = serde_json::from_slice(&line) else {
                    break;
                };
                commands.send_replace(command);
            }
            // EOF requests graceful shutdown; the process guardian covers a crash.
            stop.cancel();
        })?;
    Ok(String::from_utf8(frame[..64].to_vec())?)
}

#[cfg(any(windows, target_os = "macos", target_os = "linux"))]
pub(super) async fn follow(
    local: crate::local::Local,
    mut commands: watch::Receiver<RemoteCommand>,
    stop: CancellationToken,
) {
    use tokamaq_worker::runner::{REMOTE_PENDING, REMOTE_READY};

    while !stop.is_cancelled() {
        let RemoteCommand { revision, remote } = commands.borrow_and_update().clone();
        if let Some(target) = remote {
            let link = stop.child_token();
            let connect = crate::remote::desktop(&local, target, link.clone(), move |registered| {
                let prefix = if registered {
                    REMOTE_READY
                } else {
                    REMOTE_PENDING
                };
                println!("{prefix}{revision}");
            });
            tokio::pin!(connect);
            tokio::select! {
                biased;
                change = commands.changed() => {
                    link.cancel();
                    let _ = connect.await;
                    if change.is_err() {
                        break;
                    }
                    continue;
                }
                result = &mut connect => {
                    if let Err(error) = result {
                        eprintln!("Desktop Runner connection stopped: {error}");
                    }
                }
            }
        }
        tokio::select! {
            () = stop.cancelled() => break,
            change = commands.changed() => if change.is_err() { break },
        }
    }
}

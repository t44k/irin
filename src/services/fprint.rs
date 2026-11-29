//! Fingerprint unlock through fprintd: while the lock screen shows and a screen is on, the reader
//! listens for an enrolled finger, and a match unlocks.
//!
//! Only root may own fprintd's name on the system bus, and the signals are taken from that name's
//! owner only, so another program can't fake a match.

use std::time::Duration;

use anyhow::Context;
use futures_lite::{FutureExt, StreamExt};
use smithay::reexports::calloop::channel;
use zbus::zvariant::OwnedObjectPath;

use super::ServiceEvent;

const SERVICE: &str = "net.reactivated.Fprint";
const MANAGER: &str = "/net/reactivated/Fprint/Manager";
const DEVICE: &str = "net.reactivated.Fprint.Device";
/// Misses before the reader stops listening (until the screen next comes on).
const MAX_TRIES: u32 = 5;
/// How long to wait before trying a reader another program holds.
const BUSY_RETRY: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FingerprintCmd {
    Start,
    Stop,
}

#[derive(Debug, Clone, PartialEq)]
pub enum FingerprintEvent {
    /// Listening: touch the sensor.
    Listening,
    /// The scan didn't take; what to do about it.
    Retry(&'static str),
    /// Not an enrolled finger.
    NoMatch,
    Matched,
    /// Not listening, and why it matters to the user (`None`: no reader, no enrolled finger,
    /// or stopped).
    Off(Option<String>),
}

enum Outcome {
    Stopped,
    Matched,
    /// Not listening; `again` when it's worth another try in a while (the reader was busy).
    Off { reason: Option<String>, again: bool },
}

fn is_error(err: &zbus::Error, name: &str) -> bool {
    matches!(err, zbus::Error::MethodError(n, _, _) if n.as_str() == name)
}

/// What to tell the user about a scan that didn't take.
fn retry_message(result: &str) -> &'static str {
    match result {
        "verify-swipe-too-short" => "Swipe was too short; try again",
        "verify-finger-not-centered" => "Centre your finger; try again",
        "verify-remove-and-retry" => "Lift your finger and try again",
        _ => "Try again",
    }
}

/// One session with the reader: claim it, verify until a match, a stop, or too many misses.
async fn listen(
    system: &zbus::Connection,
    events: &channel::Sender<ServiceEvent>,
    requests: &async_channel::Receiver<FingerprintCmd>,
) -> anyhow::Result<Outcome> {
    let send = |event| events.send(ServiceEvent::Fingerprint(event)).context("lebedia is gone");
    let manager = zbus::Proxy::new(system, SERVICE, MANAGER, "net.reactivated.Fprint.Manager").await?;
    let path: OwnedObjectPath = match manager.call("GetDefaultDevice", &()).await {
        Ok(path) => path,
        Err(err) if is_error(&err, "net.reactivated.Fprint.Error.NoSuchDevice") => return Ok(Outcome::Off { reason: None, again: false }),
        Err(err) => return Err(err.into()),
    };
    let device = zbus::Proxy::new(system, SERVICE, path, DEVICE).await?;
    // An empty name is the caller's user.
    let fingers: Vec<String> = match device.call("ListEnrolledFingers", &("",)).await {
        Ok(fingers) => fingers,
        Err(err) if is_error(&err, "net.reactivated.Fprint.Error.NoEnrolledPrints") => Vec::new(),
        Err(err) => return Err(err.into()),
    };
    if fingers.is_empty() {
        return Ok(Outcome::Off { reason: None, again: false });
    }
    match device.call_method("Claim", &("",)).await {
        Ok(_) => {}
        Err(err) if is_error(&err, "net.reactivated.Fprint.Error.AlreadyInUse") => return Ok(Outcome::Off { reason: None, again: true }),
        Err(err) => return Err(err.into()),
    }
    // Listening before starting, so no answer is missed.
    let mut status = device.receive_signal("VerifyStatus").await?;
    let verified = async {
        let mut misses = 0;
        loop {
            device.call_method("VerifyStart", &("any",)).await?;
            send(FingerprintEvent::Listening)?;
            enum Next {
                Status(Option<zbus::Message>),
                Request(Option<FingerprintCmd>),
            }
            loop {
                let answer = async { Next::Status(status.next().await) };
                let request = async { Next::Request(requests.recv().await.ok()) };
                let message = match answer.or(request).await {
                    Next::Request(Some(FingerprintCmd::Start)) => continue,
                    Next::Request(_) => {
                        let _ = device.call_method("VerifyStop", &()).await;
                        return Ok(Outcome::Stopped);
                    }
                    Next::Status(None) => anyhow::bail!("fprintd went away"),
                    Next::Status(Some(message)) => message,
                };
                let Ok((result, done)) = message.body().deserialize::<(String, bool)>() else { continue };
                match result.as_str() {
                    "verify-match" => {
                        let _ = device.call_method("VerifyStop", &()).await;
                        send(FingerprintEvent::Matched)?;
                        return Ok(Outcome::Matched);
                    }
                    "verify-no-match" => {
                        misses += 1;
                        let _ = device.call_method("VerifyStop", &()).await;
                        if misses >= MAX_TRIES {
                            return Ok(Outcome::Off { reason: Some("Too many tries; type your password".into()), again: false });
                        }
                        send(FingerprintEvent::NoMatch)?;
                        break;
                    }
                    "verify-retry-scan" | "verify-swipe-too-short" | "verify-finger-not-centered" | "verify-remove-and-retry" => {
                        send(FingerprintEvent::Retry(retry_message(&result)))?;
                        if done {
                            let _ = device.call_method("VerifyStop", &()).await;
                            break;
                        }
                    }
                    other => {
                        let _ = device.call_method("VerifyStop", &()).await;
                        anyhow::bail!("the reader said {other}");
                    }
                }
            }
            // A moment before listening again, so a lingering finger doesn't count twice.
            async_io::Timer::after(Duration::from_millis(500)).await;
        }
    }
    .await;
    let _ = device.call_method("Release", &()).await;
    verified
}

pub async fn run(
    system: zbus::Connection,
    events: channel::Sender<ServiceEvent>,
    requests: async_channel::Receiver<FingerprintCmd>,
) -> anyhow::Result<()> {
    let send = |event| events.send(ServiceEvent::Fingerprint(event)).context("lebedia is gone");
    loop {
        match requests.recv().await {
            Ok(FingerprintCmd::Start) => {}
            Ok(FingerprintCmd::Stop) => continue,
            Err(_) => return Ok(()),
        }
        loop {
            let outcome = match listen(&system, &events, &requests).await {
                Ok(outcome) => outcome,
                Err(err) => {
                    tracing::warn!("fingerprint: {err:#}");
                    Outcome::Off { reason: None, again: false }
                }
            };
            let (reason, again) = match outcome {
                Outcome::Matched => break,
                Outcome::Stopped => {
                    send(FingerprintEvent::Off(None))?;
                    break;
                }
                Outcome::Off { reason, again } => (reason, again),
            };
            send(FingerprintEvent::Off(reason))?;
            // Wait for Stop (the screen went dark, or an unlock); a busy reader is tried again.
            let stopped = async {
                loop {
                    match requests.recv().await {
                        Ok(FingerprintCmd::Start) => {}
                        Ok(FingerprintCmd::Stop) | Err(_) => return true,
                    }
                }
            };
            let later = async {
                if !again {
                    return std::future::pending().await;
                }
                async_io::Timer::after(BUSY_RETRY).await;
                false
            };
            if stopped.or(later).await {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn retries_say_what_to_do() {
        assert_eq!(super::retry_message("verify-remove-and-retry"), "Lift your finger and try again");
        assert_eq!(super::retry_message("verify-retry-scan"), "Try again");
    }
}

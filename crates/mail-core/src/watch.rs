//! Push mail: keeps a second IMAP connection in IDLE on the Inbox so new mail
//! shows up within seconds, without polling.
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use async_imap::extensions::idle::IdleResponse;
use async_imap::types::Fetch;
use futures::TryStreamExt;
use tokio::sync::Notify;

use crate::account::Account;
use crate::imap::{Session, connect, mark_attachments, summary_from};
use crate::model::MessageSummary;

/// What the watcher reports.
pub enum WatchEvent {
    /// Something changed in the Inbox (new mail, flags, deletions). Refresh the list.
    Changed,
    /// Messages that arrived since the last check.
    NewMail(Vec<MessageSummary>),
    /// Connected and listening (or reconnected after a drop).
    Connected,
    /// Lost the connection; will retry.
    Disconnected(String),
}

/// Looks at the Inbox now and then instead of keeping a connection open: every `every`, or only
/// when `wake` is signalled if that is None. Runs until the task is aborted.
pub async fn poll_inbox<F>(account: Account, every: Option<Duration>, wake: Arc<Notify>, mut on_event: F)
where
    F: FnMut(WatchEvent) + Send,
{
    let mut last_uid: Option<u32> = None;
    // The window reloads its own list when the user asks for new mail, so only a timed
    // check tells it to.
    let mut timed = false;
    loop {
        let mut wait = every;
        match check(&account, &mut last_uid, &mut on_event).await {
            Ok(()) => {
                if timed {
                    on_event(WatchEvent::Changed);
                }
                on_event(WatchEvent::Connected);
            }
            Err(e) => {
                on_event(WatchEvent::Disconnected(format!("{e:#}")));
                wait = every.map(|d| d.min(Duration::from_secs(120)));
            }
        }
        timed = tokio::select! {
            _ = wake.notified() => false,
            _ = async { match wait { Some(d) => tokio::time::sleep(d).await, None => std::future::pending().await } } => true,
        };
    }
}

async fn check<F>(account: &Account, last_uid: &mut Option<u32>, on_event: &mut F) -> Result<()>
where
    F: FnMut(WatchEvent) + Send,
{
    let mut session = connect(account).await?;
    let mb = session.select("INBOX").await?;
    let newest = mb.uid_next.map(|n| n.saturating_sub(1)).unwrap_or(0);
    match *last_uid {
        None => *last_uid = Some(newest),
        Some(prev) if newest > prev => session = report_new(session, last_uid, on_event).await?,
        _ => {}
    }
    let _ = session.logout().await;
    Ok(())
}

/// Re-issue IDLE well before servers or NAT routers drop a silent connection.
const IDLE_REFRESH: Duration = Duration::from_secs(9 * 60);

/// Runs until the task is aborted. Reconnects with backoff on errors.
pub async fn watch_inbox<F>(account: Account, mut on_event: F)
where
    F: FnMut(WatchEvent) + Send,
{
    let mut last_uid: Option<u32> = None;
    let mut backoff = Duration::from_secs(5);
    loop {
        match run(&account, &mut last_uid, &mut on_event).await {
            Ok(()) => {}
            Err(e) => {
                on_event(WatchEvent::Disconnected(format!("{e:#}")));
                tokio::time::sleep(backoff).await;
                backoff = (backoff * 2).min(Duration::from_secs(300));
                continue;
            }
        }
        backoff = Duration::from_secs(5);
    }
}

async fn run<F>(account: &Account, last_uid: &mut Option<u32>, on_event: &mut F) -> Result<()>
where
    F: FnMut(WatchEvent) + Send,
{
    let mut session = connect(account).await?;
    let mb = session.select("INBOX").await?;
    let newest = mb.uid_next.map(|n| n.saturating_sub(1)).unwrap_or(0);
    match *last_uid {
        // First start: remember where the Inbox is; don't notify about old mail.
        None => *last_uid = Some(newest),
        // Reconnect: report anything that arrived while we were offline.
        Some(prev) if newest > prev => {
            session = report_new(session, last_uid, on_event).await?;
        }
        _ => {}
    }
    on_event(WatchEvent::Connected);

    loop {
        let mut idle = session.idle();
        idle.init().await?;
        let (wait, _stop) = idle.wait_with_timeout(IDLE_REFRESH);
        let resp = wait.await?;
        session = idle.done().await?;
        match resp {
            IdleResponse::NewData(_) => {
                // Give the server a moment so bursts arrive as one update.
                tokio::time::sleep(Duration::from_millis(300)).await;
                session = report_new(session, last_uid, on_event).await?;
                on_event(WatchEvent::Changed);
            }
            IdleResponse::Timeout => {
                // Cheap liveness check, then idle again.
                session.noop().await?;
            }
            IdleResponse::ManualInterrupt => return Err(anyhow!("interrupted")),
        }
    }
}

async fn report_new<F>(mut session: Session, last_uid: &mut Option<u32>, on_event: &mut F) -> Result<Session>
where
    F: FnMut(WatchEvent) + Send,
{
    let since = last_uid.unwrap_or(0) + 1;
    let fetches: Vec<Fetch> = session
        .uid_fetch(format!("{since}:*"), "(UID FLAGS RFC822.SIZE BODY.PEEK[HEADER])")
        .await?
        .try_collect()
        .await?;
    // "N:*" always returns the newest message, even if it is older than N.
    let mut new: Vec<MessageSummary> = fetches
        .iter()
        .filter_map(summary_from)
        .filter(|m| m.uid >= since)
        .collect();
    if let Some(max) = new.iter().map(|m| m.uid).max() {
        *last_uid = Some(max);
    }
    new.retain(|m| !m.seen);
    mark_attachments(&mut session, &mut new).await;
    new.sort_by(|a, b| b.uid.cmp(&a.uid));
    if !new.is_empty() {
        on_event(WatchEvent::NewMail(new));
    }
    Ok(session)
}

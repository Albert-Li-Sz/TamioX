use crate::ssh;
use anyhow::{ensure, Context, Result};
use ssh2::Session;
use std::{
    collections::HashMap,
    io,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, Weak,
    },
};

// A view owns its subscription and samples. Share only the verified SSH
// transport, keeping process and container data out of the metrics cache.
#[derive(Default)]
pub(super) struct Pool(Mutex<HashMap<[u8; 32], Weak<Link>>>);

#[derive(Default)]
struct Link {
    id: String,
    closed: AtomicBool,
    session: Mutex<Option<(Session, String)>>,
}

pub(crate) struct MonitorConnection {
    link: Arc<Link>,
    pub(super) account: String,
}

impl Pool {
    fn acquire(&self, identity: [u8; 32], existing: bool) -> Result<Arc<Link>> {
        let mut links = self.0.lock().unwrap();
        links.retain(|_, weak| weak.strong_count() > 0);
        if let Some(link) = links.get(&identity).and_then(Weak::upgrade) {
            if !link.closed.load(Ordering::Acquire) {
                return Ok(link);
            }
        }
        // A control action must still have a live reviewed transport. Never
        // reconnect to a replacement host or try another automatic account.
        ensure!(!existing, "The server has changed. Refresh the list.");
        let link = Arc::new(Link {
            id: uuid::Uuid::new_v4().to_string(),
            ..Link::default()
        });
        links.insert(identity, Arc::downgrade(&link));
        Ok(link)
    }

    pub(super) fn connection(
        &self,
        login: &ssh::Login,
        required: Option<&str>,
    ) -> Result<MonitorConnection> {
        ensure!(
            login.pin.as_ref().is_some_and(|s| !s.is_empty()),
            "Verify the host key first"
        );
        let link = self.acquire(login.session_identity(), required.is_some())?;
        // Wait for one login per target without holding the global pool lock.
        let mut state = link.session.lock().unwrap();
        ensure!(
            !link.closed.load(Ordering::Acquire),
            "The server has changed. Refresh the list."
        );
        if state.is_none() && required.is_none() {
            *state = Some(login.connect_as(None).inspect_err(|_| {
                link.closed.store(true, Ordering::Release);
            })?);
        }
        let (_, account) = state
            .as_ref()
            .context("The server has changed. Refresh the list.")?;
        ensure!(
            required.is_none_or(|user| !user.trim().is_empty() && user == account),
            "The server has changed. Refresh the list."
        );
        Ok(MonitorConnection {
            link: link.clone(),
            account: account.clone(),
        })
    }
}

impl MonitorConnection {
    pub(super) fn id(&self) -> &str {
        &self.link.id
    }

    pub(crate) fn run<T>(&self, operation: impl FnOnce(&Session) -> Result<T>) -> Result<T> {
        // libssh2 timeouts are session-wide. Do not let slow Docker commands
        // change the next sample's deadline or race another blocking read.
        let state = self.link.session.lock().unwrap();
        if self.link.closed.load(Ordering::Acquire) {
            return Err(io::Error::from(io::ErrorKind::NotConnected).into());
        }
        let (session, _) = state.as_ref().context("Session closed")?;
        let timeout = session.timeout();
        let result = operation(session);
        session.set_timeout(timeout);
        if result.as_ref().is_err_and(ssh::retryable) {
            self.link.closed.store(true, Ordering::Release);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_share_only_a_live_verified_transport_for_the_same_account() {
        let pool = Pool::default();
        let login = super::super::tests::login();
        let key = login.session_identity();
        assert!(pool.connection(&login, Some("test")).is_err());
        let first = pool.acquire(key, false).unwrap();
        *first.session.lock().unwrap() = Some((Session::new().unwrap(), "test".into()));
        let view = pool.connection(&login, None).unwrap();
        let action = pool.connection(&login, Some("test")).unwrap();
        assert!(Arc::ptr_eq(&view.link, &action.link));
        assert_eq!(view.id(), action.id());
        assert!(pool.connection(&login, Some("other")).is_err());
        let mut changed = login.clone();
        changed.pin = Some("different".into());
        assert!(pool.connection(&changed, Some("test")).is_err());
        let original = view.run(|s| Ok(s.timeout())).unwrap();
        action
            .run(|s| {
                s.set_timeout(60_000);
                Ok(())
            })
            .unwrap();
        assert_eq!(view.run(|s| Ok(s.timeout())).unwrap(), original);
        let _: Result<()> = view.run(|_| Err(io::Error::from(io::ErrorKind::BrokenPipe).into()));
        assert!(action.run(|_| Ok(())).is_err());
        assert!(pool.connection(&login, Some("test")).is_err());
        let second = pool.acquire(key, false).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        assert_ne!(view.id(), second.id);
        drop(second);
        assert!(pool.acquire(key, true).is_err());
    }
}

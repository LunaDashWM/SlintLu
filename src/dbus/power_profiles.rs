//! Power profiles (power-profiles-daemon, or tuned-ppd which speaks the same interface): power
//! saver, balanced and performance, as a laptop's power mode switch.
//!
//! The daemon is never started on demand: while it is not running the state is empty and the
//! watcher waits for it to appear.

use std::collections::HashMap;

use futures_util::StreamExt;
use zbus::proxy::CacheProperties;
use zbus::{Connection, MatchRule, MessageStream, OwnedVariant, proxy};

const SERVICE: &str = "org.freedesktop.UPower.PowerProfiles";

#[proxy(
    interface = "org.freedesktop.UPower.PowerProfiles",
    default_service = "org.freedesktop.UPower.PowerProfiles",
    default_path = "/org/freedesktop/UPower/PowerProfiles"
)]
trait Daemon {
    #[zbus(property)]
    fn active_profile(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_active_profile(&self, profile: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn profiles(&self) -> zbus::Result<Vec<HashMap<String, OwnedVariant>>>;
    #[zbus(property)]
    fn performance_degraded(&self) -> zbus::Result<String>;
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PowerProfilesState {
    /// The daemon is running.
    pub available: bool,
    /// "power-saver", "balanced" or "performance".
    pub active: String,
    /// The profiles this machine offers, in the daemon's order.
    pub profiles: Vec<String>,
    /// Why performance is held back ("lap-detected", "high-operating-temperature"), or "".
    pub degraded: String,
}

fn profile_names(profiles: &[HashMap<String, OwnedVariant>]) -> Vec<String> {
    profiles
        .iter()
        .filter_map(|p| p.get("Profile").and_then(|v| String::try_from(&**v).ok()))
        .collect()
}

#[derive(Clone)]
pub struct PowerProfiles {
    connection: Connection,
}

impl PowerProfiles {
    pub fn connect() -> zbus::Result<Self> {
        Ok(Self { connection: zbus::block_on(Connection::system())? })
    }

    async fn daemon(&self) -> zbus::Result<DaemonProxy<'_>> {
        DaemonProxy::builder(&self.connection).cache_properties(CacheProperties::No).build().await
    }

    async fn snapshot(&self) -> zbus::Result<PowerProfilesState> {
        let daemon = self.daemon().await?;
        let Ok(active) = daemon.active_profile().await else {
            return Ok(PowerProfilesState::default());
        };
        Ok(PowerProfilesState {
            available: true,
            active,
            profiles: profile_names(&daemon.profiles().await.unwrap_or_default()),
            degraded: daemon.performance_degraded().await.unwrap_or_default(),
        })
    }

    /// Calls `on_state` with the state now and each time it changes, until the bus closes.
    pub fn watch(&self, mut on_state: impl FnMut(&PowerProfilesState)) -> zbus::Result<()> {
        zbus::block_on(async {
            let changes = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender(SERVICE)
                .build()?;
            let owner = MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender("org.freedesktop.DBus")
                .member("NameOwnerChanged")
                .arg(0, SERVICE)
                .build()?;
            let mut changes =
                MessageStream::for_match_rule(changes, &self.connection, None).await?;
            let mut owner = MessageStream::for_match_rule(owner, &self.connection, None).await?;
            let mut last = self.snapshot().await?;
            on_state(&last);
            loop {
                futures_util::select! {
                    m = changes.next() => if m.is_none() { break },
                    m = owner.next() => if m.is_none() { break },
                }
                let state = self.snapshot().await?;
                if state != last {
                    on_state(&state);
                    last = state;
                }
            }
            Err(zbus::Error::Failure("the system bus closed".into()))
        })
    }

    /// Switches to `profile` ("power-saver", "balanced" or "performance").
    pub fn set(&self, profile: &str) -> zbus::Result<()> {
        zbus::block_on(async { self.daemon().await?.set_active_profile(profile).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profiles_are_named_in_order() {
        let profile = |name: &str| {
            HashMap::from([
                ("Profile".to_owned(), OwnedVariant::from(zbus::Str::from(name.to_owned()))),
                ("Driver".to_owned(), OwnedVariant::from(zbus::Str::from("multiple"))),
            ])
        };
        let profiles = vec![profile("power-saver"), profile("balanced"), HashMap::new()];
        assert_eq!(profile_names(&profiles), ["power-saver", "balanced"]);
    }
}

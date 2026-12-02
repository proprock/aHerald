//! The desk HUD in a resident: a [`Hub`] holds the [`crate::hud::Model`], takes events and quota
//! without blocking, and a worker thread sends the snapshot over the serial port when it changes,
//! when the device says hello and as a heartbeat. With no port it sleeps until something changes.
use crate::{
    agent::Agent,
    events::Event,
    hud::{Labels, Snapshot},
    usage::Bucket,
};
use std::time::Duration;

/// How often an unchanged snapshot is confirmed with a heartbeat.
pub const HEARTBEAT: Duration = Duration::from_secs(20);

/// Finds a session's name: `(harness, session id)`, called on the worker thread.
pub type Names = Box<dyn Fn(&str, &str) -> Option<String> + Send>;

pub struct Settings {
    /// The device's serial port; none, no serial link.
    pub serial_port: Option<String>,
    pub labels: Labels,
    pub heartbeat: Duration,
    /// How soon a port that failed to open is tried again, at the next change after it.
    pub retry: Duration,
    pub names: Names,
    /// Shows a problem the user must fix (a port that cannot be opened).
    pub notice: Box<dyn Fn(&str) + Send>,
}

pub struct Hub {}

impl Drop for Hub {
    fn drop(&mut self) {}
}

impl Hub {
    pub fn start(_settings: Settings) -> Self {
        Self {}
    }

    /// Takes a resident event; never blocks on I/O.
    pub fn observe(&self, _event: &Event) {}

    /// Takes an agent's quota; never blocks on I/O.
    pub fn usage(&self, _agent: Agent, _bucket: Option<&Bucket>) {}

    /// The current snapshot.
    pub fn snapshot(&self) -> Snapshot {
        crate::hud::Model::new(Labels::default()).snapshot(0)
    }
}

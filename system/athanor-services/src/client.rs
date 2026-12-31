//! A model's side of its bus: the commands it is given, and the connection it carries them out
//! on, opened again each time it closes. A model starts over on the new connection, and says
//! meanwhile that its service is absent.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;

use tokio::sync::mpsc;
use zbus::Connection;

use crate::reopen::Reopening;
use crate::runtime::{Bus, Buses};

pub(crate) struct Client<C> {
    buses: Buses,
    bus: Bus,
    commands: mpsc::UnboundedReceiver<C>,
    /// The commands sent before the first attempt ends: its connection carries them out, and
    /// without one they are refused.
    kept: VecDeque<C>,
    /// Whether the first attempt ended.
    started: bool,
    /// The pace of the next attempt; `None` before the first, and while one holds it.
    reopening: Option<Reopening>,
    opening: Option<Opening>,
}

/// One attempt, and the pace of the next one.
type Opening = Pin<Box<dyn Future<Output = (zbus::Result<Connection>, Reopening)> + Send>>;

/// What came while a model has no connection.
pub(crate) enum Next<C> {
    Connection(Connection),
    /// An attempt failed, and the next one waits.
    Away,
    /// A command that has no bus to go to: the model refuses it, and never sends it later, when
    /// it would act on a state the person no longer sees.
    Refused(C),
    /// Every sender of commands is gone, and with them the model's user.
    Ended,
}

impl<C> Client<C> {
    pub(crate) fn new(buses: Buses, bus: Bus, commands: mpsc::UnboundedReceiver<C>) -> Client<C> {
        Client {
            buses,
            bus,
            commands,
            kept: VecDeque::new(),
            started: false,
            reopening: None,
            opening: None,
        }
    }

    /// The buses, for a call to the one the model does not speak on.
    #[cfg(feature = "bluetooth")]
    pub(crate) fn buses(&self) -> &Buses {
        &self.buses
    }

    /// The next command, while a connection is open; `None` once every sender is gone.
    pub(crate) async fn command(&mut self) -> Option<C> {
        match self.kept.pop_front() {
            Some(command) => Some(command),
            None => self.commands.recv().await,
        }
    }

    /// Opens the bus, for the first time or again, and reads the commands meanwhile. Nothing is
    /// lost when the future is dropped: the next call goes on with the same attempt.
    pub(crate) async fn connect(&mut self) -> Next<C> {
        if self.started {
            if let Some(command) = self.kept.pop_front() {
                return Next::Refused(command);
            }
        }
        let opening = self.opening.get_or_insert_with(|| {
            let reopening = self.reopening.take();
            Box::pin(open(self.buses.clone(), self.bus, reopening))
        });
        loop {
            tokio::select! {
                // The commands first: one that waited is never carried out on the new connection.
                biased;
                command = self.commands.recv() => match command {
                    Some(command) if self.started => return Next::Refused(command),
                    Some(command) => self.kept.push_back(command),
                    None => return Next::Ended,
                },
                (connection, reopening) = &mut *opening => {
                    self.opening = None;
                    self.reopening = Some(reopening);
                    self.started = true;
                    return match connection {
                        Ok(connection) => Next::Connection(connection),
                        Err(err) => {
                            tracing::warn!(error = %err, bus = ?self.bus, "the bus cannot be opened; it is tried again");
                            Next::Away
                        }
                    };
                }
            }
        }
    }
}

/// Opens `bus`, after the wait of `reopening` unless this is the first attempt.
async fn open(
    buses: Buses,
    bus: Bus,
    reopening: Option<Reopening>,
) -> (zbus::Result<Connection>, Reopening) {
    let mut pace = match reopening {
        Some(mut pace) => {
            pace.wait().await;
            pace
        }
        None => Reopening::shared(),
    };
    let connection = buses.connection(bus).await;
    if connection.is_ok() {
        pace.opened();
    }
    (connection, pace)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbus::{self, TestBus};

    async fn next(client: &mut Client<u32>) -> Next<u32> {
        tokio::time::timeout(testbus::WAIT, client.connect())
            .await
            .expect("an answer in time")
    }

    #[tokio::test]
    async fn a_command_waits_for_the_first_attempt_alone() {
        let bus = TestBus::start();
        let at = |address| Buses::at(tokio::runtime::Handle::current(), address);
        let (commands, received) = mpsc::unbounded_channel();
        commands.send(1).expect("sent");
        let mut client = Client::new(at(&bus.address), Bus::System, received);
        assert!(matches!(next(&mut client).await, Next::Connection(_)));
        assert_eq!(
            client.command().await,
            Some(1),
            "the first connection has it"
        );

        let (commands, received) = mpsc::unbounded_channel();
        commands.send(1).expect("sent");
        let mut client = Client::new(at("unix:path=/nonexistent"), Bus::System, received);
        assert!(matches!(next(&mut client).await, Next::Away));
        commands.send(2).expect("sent");
        assert!(matches!(next(&mut client).await, Next::Refused(1)));
        assert!(matches!(next(&mut client).await, Next::Refused(2)));
    }
}

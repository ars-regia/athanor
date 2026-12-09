//! The agent's one event source, the one `athanor_sal::run_with` takes, as the lock's
//! (`athanor-lock`'s `unlock.rs#Source`): it wakes the main loop for the `calloop::ping` the bus
//! thread fires after each report, and for the current attempt's helper socket, a `Generic` in
//! level mode. A new attempt hands a duplicate of its descriptor to [`Watch::socket`], and an
//! ended one calls [`Watch::release`]; either fires the ping, and the source swaps its socket in
//! `reregister`. Between two attempts it watches no socket, so a closed one never wakes the loop.
//! The duplicate is only polled: every byte the agent sends goes through `helper::Attempt`. The
//! work is the application's, in `Application::turn`.

use std::cell::RefCell;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::rc::Rc;

use calloop::generic::Generic;
use calloop::ping::{make_ping, Ping, PingSource};
use calloop::{EventSource, Interest, Mode, Poll, PostAction, Readiness, Token, TokenFactory};

/// What the source watches after its next ping.
enum Next {
    Keep,
    Socket(Option<OwnedFd>),
}

/// The main loop's handle on the socket the source watches.
#[derive(Clone)]
pub struct Watch {
    next: Rc<RefCell<Next>>,
    ping: Ping,
}

impl Watch {
    /// Watches the socket of `attempt` in place of any socket before it.
    pub fn socket(&self, attempt: &impl AsFd) -> io::Result<()> {
        let fd = attempt.as_fd().try_clone_to_owned()?;
        *self.next.borrow_mut() = Next::Socket(Some(fd));
        self.ping.ping();
        Ok(())
    }

    /// Watches no socket.
    pub fn release(&self) {
        *self.next.borrow_mut() = Next::Socket(None);
        self.ping.ping();
    }
}

/// The source; see the module.
pub struct Source {
    ping: PingSource,
    socket: Option<Generic<OwnedFd>>,
    next: Rc<RefCell<Next>>,
}

impl Source {
    /// The source, the ping the bus thread fires after each report, and the handle that hands
    /// the source each attempt's socket.
    pub fn new() -> io::Result<(Source, Ping, Watch)> {
        let (ping, source) = make_ping()?;
        let next = Rc::new(RefCell::new(Next::Keep));
        let watch = Watch {
            next: Rc::clone(&next),
            ping: ping.clone(),
        };
        Ok((
            Source {
                ping: source,
                socket: None,
                next,
            },
            ping,
            watch,
        ))
    }
}

impl EventSource for Source {
    type Event = ();
    type Metadata = ();
    type Ret = ();
    type Error = io::Error;

    fn process_events<F>(
        &mut self,
        readiness: Readiness,
        token: Token,
        mut callback: F,
    ) -> io::Result<PostAction>
    where
        F: FnMut((), &mut ()),
    {
        let mut woken = false;
        self.ping
            .process_events(readiness, token, |(), ()| woken = true)
            .map_err(io::Error::other)?;
        if let Some(socket) = &mut self.socket {
            socket.process_events(readiness, token, |_, _| {
                woken = true;
                Ok(PostAction::Continue)
            })?;
        }
        if woken {
            callback((), &mut ());
        }
        Ok(if matches!(*self.next.borrow(), Next::Socket(_)) {
            PostAction::Reregister
        } else {
            PostAction::Continue
        })
    }

    fn register(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.ping.register(poll, factory)?;
        if let Some(socket) = &mut self.socket {
            socket.register(poll, factory)?;
        }
        Ok(())
    }

    fn reregister(&mut self, poll: &mut Poll, factory: &mut TokenFactory) -> calloop::Result<()> {
        self.ping.reregister(poll, factory)?;
        let next = std::mem::replace(&mut *self.next.borrow_mut(), Next::Keep);
        match next {
            Next::Keep => {
                if let Some(socket) = &mut self.socket {
                    socket.reregister(poll, factory)?;
                }
            }
            Next::Socket(fd) => {
                if let Some(mut old) = self.socket.take() {
                    old.unregister(poll)?;
                }
                if let Some(fd) = fd {
                    let mut socket = Generic::new(fd, Interest::READ, Mode::Level);
                    socket.register(poll, factory)?;
                    self.socket = Some(socket);
                }
            }
        }
        Ok(())
    }

    fn unregister(&mut self, poll: &mut Poll) -> calloop::Result<()> {
        self.ping.unregister(poll)?;
        if let Some(socket) = &mut self.socket {
            socket.unregister(poll)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use calloop::EventLoop;

    use super::*;

    fn wakes(event_loop: &mut EventLoop<'static, u32>) -> u32 {
        let mut wakes = 0;
        event_loop
            .dispatch(Some(Duration::from_millis(50)), &mut wakes)
            .expect("dispatch");
        wakes
    }

    #[test]
    fn the_ping_and_the_watched_socket_wake_the_loop_and_a_released_one_does_not() {
        let mut event_loop: EventLoop<'static, u32> = EventLoop::try_new().expect("loop");
        let (source, ping, watch) = Source::new().expect("source");
        event_loop
            .handle()
            .insert_source(source, |(), (), wakes: &mut u32| *wakes += 1)
            .expect("insert");
        assert_eq!(wakes(&mut event_loop), 0, "nothing to wake for");
        ping.ping();
        assert_eq!(wakes(&mut event_loop), 1);

        let (agent, mut helper) = UnixStream::pair().expect("pair");
        watch.socket(&agent).expect("watch");
        // The ping of `socket`, then the reregistration.
        wakes(&mut event_loop);
        assert_eq!(
            wakes(&mut event_loop),
            0,
            "a quiet socket does not wake the loop"
        );
        helper.write_all(b"SUCCESS\n").expect("write");
        assert_eq!(wakes(&mut event_loop), 1, "a readable socket wakes it");

        watch.release();
        wakes(&mut event_loop);
        assert_eq!(
            wakes(&mut event_loop),
            0,
            "a released socket, still readable, wakes it no more"
        );
    }
}

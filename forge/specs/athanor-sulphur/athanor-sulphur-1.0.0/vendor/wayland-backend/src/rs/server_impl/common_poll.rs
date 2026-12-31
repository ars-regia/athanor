use std::{
    os::unix::io::{AsRawFd, BorrowedFd, OwnedFd},
    sync::{Arc, Mutex},
    time::Instant,
};

use super::{
    handle::State, ClientId, Data, GlobalHandler, GlobalId, Handle, InnerClientId, InnerGlobalId,
    InnerHandle, InnerObjectId, ObjectId,
};
use crate::{
    core_interfaces::{WL_DISPLAY_INTERFACE, WL_REGISTRY_INTERFACE},
    protocol::{same_interface, Argument, Message},
    rs::map::Object,
    types::server::InitError,
};

#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
use rustix::event::{epoll, eventfd, EventfdFlags, Timespec};
#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
use std::{collections::VecDeque, time::Duration};

#[cfg(any(
    target_os = "dragonfly",
    target_os = "freebsd",
    target_os = "netbsd",
    target_os = "openbsd",
    target_os = "macos"
))]
use rustix::event::kqueue::*;
use smallvec::SmallVec;

/// How long one pass over the clients serves requests. The request under way then ends, and the
/// others wait for the next pass, after the event loop's other sources.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
const PASS: Duration = Duration::from_millis(4);

/// What epoll reports for `Turns::wake`. No client has this id: its half is an index in a `Vec`.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
const WAKE: u64 = u64::MAX;

/// The clients whose turn the last pass did not reach or did not end.
#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
#[derive(Debug)]
struct Turns {
    waiting: VecDeque<InnerClientId>,
    /// Always readable. epoll reports it only while clients wait, so that the event loop comes
    /// back for the requests already read, for which no socket wakes it.
    wake: OwnedFd,
    reported: bool,
}

#[derive(Debug)]
pub struct InnerBackend<D: 'static> {
    state: Arc<Mutex<State<D>>>,
    #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
    turns: Mutex<Turns>,
}

impl<D> InnerBackend<D> {
    pub fn new() -> Result<Self, InitError> {
        #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
        let poll_fd = epoll::create(epoll::CreateFlags::CLOEXEC)
            .map_err(Into::into)
            .map_err(InitError::Io)?;

        #[cfg(any(
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
            target_os = "macos"
        ))]
        let poll_fd = kqueue().map_err(Into::into).map_err(InitError::Io)?;

        #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
        let turns = {
            let wake =
                eventfd(1, EventfdFlags::CLOEXEC).map_err(Into::into).map_err(InitError::Io)?;
            let data = epoll::EventData::new_u64(WAKE);
            epoll::add(&poll_fd, &wake, data, epoll::EventFlags::empty())
                .map_err(Into::into)
                .map_err(InitError::Io)?;
            Mutex::new(Turns { waiting: VecDeque::new(), wake, reported: false })
        };

        Ok(Self {
            state: Arc::new(Mutex::new(State::new(poll_fd))),
            #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
            turns,
        })
    }

    pub fn flush(&self, client: Option<ClientId>) -> std::io::Result<()> {
        self.state.lock().unwrap().flush(client)
    }

    pub fn handle(&self) -> Handle {
        Handle { handle: InnerHandle { state: self.state.clone() as Arc<_> } }
    }

    pub fn poll_fd(&self) -> BorrowedFd<'_> {
        let raw_fd = self.state.lock().unwrap().poll_fd.as_raw_fd();
        // This allows the lifetime of the BorrowedFd to be tied to &self rather than the lock guard,
        // which is the real safety concern
        unsafe { BorrowedFd::borrow_raw(raw_fd) }
    }

    pub fn dispatch_client(
        &self,
        data: &mut D,
        client_id: InnerClientId,
    ) -> std::io::Result<usize> {
        let ret = self.dispatch_events_for(data, client_id, None);
        let cleanup = self.state.lock().unwrap().cleanup();
        cleanup(&self.handle(), data);
        ret
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
    pub fn dispatch_all_clients(&self, data: &mut D) -> std::io::Result<usize> {
        use std::os::unix::io::AsFd;

        let poll_fd = self.poll_fd();
        let mut dispatched = 0;
        let mut events = Vec::<epoll::Event>::with_capacity(32);
        // One pass, then back to the event loop: the clients still readable wake it again, at
        // the tail of the level-triggered ready list, so that one flooding client neither keeps
        // the loop here nor goes ahead of the others.
        let buffer = rustix::buffer::spare_capacity(&mut events);
        epoll::wait(poll_fd.as_fd(), buffer, Some(&Timespec::default()))?;

        // The clients that wait since the last pass come first, then those epoll reports.
        let deadline = Instant::now() + PASS;
        let mut waiting = std::mem::take(&mut self.turns.lock().unwrap().waiting);
        for event in events.drain(..) {
            let key = event.data.u64();
            let id = InnerClientId::from_u64(key);
            if key != WAKE && !waiting.contains(&id) {
                waiting.push_back(id);
            }
        }
        while let Some(id) = waiting.pop_front() {
            // An error ends the turn: the client has no whole request left, or it is gone.
            let served = self.dispatch_events_for(data, id.clone(), Some(deadline));
            let late = Instant::now() >= deadline;
            if let Ok(count) = served {
                dispatched += count;
                if late {
                    // What it has sent and was not served keeps its place behind the others.
                    waiting.push_back(id);
                }
            }
            if late {
                break;
            }
        }
        let cleanup = self.state.lock().unwrap().cleanup();
        cleanup(&self.handle(), data);

        let mut turns = self.turns.lock().unwrap();
        turns.waiting.append(&mut waiting);
        let report = !turns.waiting.is_empty();
        if report != turns.reported {
            let flags = if report { epoll::EventFlags::IN } else { epoll::EventFlags::empty() };
            epoll::modify(poll_fd, &turns.wake, epoll::EventData::new_u64(WAKE), flags)?;
            turns.reported = report;
        }

        Ok(dispatched)
    }

    #[cfg(any(
        target_os = "dragonfly",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "macos"
    ))]
    pub fn dispatch_all_clients(&self, data: &mut D) -> std::io::Result<usize> {
        use std::time::Duration;

        let poll_fd = self.poll_fd();
        let mut dispatched = 0;
        let mut events = Vec::<Event>::with_capacity(32);
        // One pass, as on Linux above.
        let buffer = rustix::buffer::spare_capacity(&mut events);
        unsafe { kevent(&poll_fd, &[], buffer, Some(Duration::ZERO))? };

        for event in events.drain(..) {
            let id = InnerClientId::from_u64(event.udata() as u64);
            // remove the cb while we call it, to gracefully handle reentrancy
            if let Ok(count) = self.dispatch_events_for(data, id, None) {
                dispatched += count;
            }
        }
        let cleanup = self.state.lock().unwrap().cleanup();
        cleanup(&self.handle(), data);

        Ok(dispatched)
    }

    pub(crate) fn dispatch_events_for(
        &self,
        data: &mut D,
        client_id: InnerClientId,
        deadline: Option<Instant>,
    ) -> std::io::Result<usize> {
        let mut dispatched = 0;
        // The one read from the client's socket this pass allows.
        let mut may_read = true;
        let handle = self.handle();
        let mut state = self.state.lock().unwrap();
        loop {
            // A turn serves one request at least, so that every pass gets further.
            if dispatched > 0 && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                break;
            }
            let action = {
                let state = &mut *state;
                if let Ok(client) = state.clients.get_client_mut(client_id.clone()) {
                    let (message, object) = match client.next_request(&mut may_read) {
                        Ok(v) => v,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            if dispatched > 0 {
                                break;
                            } else {
                                return Err(e);
                            }
                        }
                        Err(e) => {
                            #[cfg(any(
                                target_os = "linux",
                                target_os = "android",
                                target_os = "redox"
                            ))]
                            {
                                epoll::delete(&state.poll_fd, client)?;
                            }

                            #[cfg(any(
                                target_os = "dragonfly",
                                target_os = "freebsd",
                                target_os = "netbsd",
                                target_os = "openbsd",
                                target_os = "macos"
                            ))]
                            {
                                use rustix::event::kqueue::*;
                                use std::os::unix::io::{AsFd, AsRawFd};

                                let evt = Event::new(
                                    EventFilter::Read(client.as_fd().as_raw_fd()),
                                    EventFlags::DELETE,
                                    client_id.as_u64() as *mut _,
                                );

                                let events: &mut [Event] = &mut [];
                                unsafe {
                                    kevent(&state.poll_fd, &[evt], events, None).map(|_| ())?;
                                }
                            }
                            return Err(e);
                        }
                    };
                    dispatched += 1;
                    if same_interface(object.interface, &WL_DISPLAY_INTERFACE) {
                        client.handle_display_request(message, &mut state.registry);
                        continue;
                    } else if same_interface(object.interface, &WL_REGISTRY_INTERFACE) {
                        if let Some((client, global, object, handler)) =
                            client.handle_registry_request(message, &mut state.registry)
                        {
                            DispatchAction::Bind { client, global, object, handler }
                        } else {
                            continue;
                        }
                    } else {
                        let object_id = InnerObjectId {
                            id: message.sender_id,
                            serial: object.data.serial,
                            interface: object.interface,
                            client_id: client.id.clone(),
                        };
                        let opcode = message.opcode;
                        let (arguments, is_destructor, created_id) =
                            match client.process_request(&object, message) {
                                Some(args) => args,
                                None => continue,
                            };
                        // Return the whole set to invoke the callback while handle is not borrower via client
                        DispatchAction::Request {
                            object,
                            object_id,
                            opcode,
                            arguments,
                            is_destructor,
                            created_id,
                        }
                    }
                } else {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "Invalid client ID",
                    ));
                }
            };
            match action {
                DispatchAction::Request {
                    object,
                    object_id,
                    opcode,
                    arguments,
                    is_destructor,
                    created_id,
                } => {
                    // temporarily unlock the state Mutex while this request is dispatched
                    std::mem::drop(state);
                    let ret = object.data.user_data.clone().request(
                        &handle.clone(),
                        data,
                        ClientId { id: client_id.clone() },
                        Message {
                            sender_id: ObjectId { id: object_id.clone() },
                            opcode,
                            args: arguments,
                        },
                    );
                    if is_destructor {
                        object.data.user_data.clone().destroyed(
                            &handle.clone(),
                            data,
                            ClientId { id: client_id.clone() },
                            ObjectId { id: object_id.clone() },
                        );
                    }
                    // acquire the lock again and continue
                    state = self.state.lock().unwrap();
                    if is_destructor {
                        if let Ok(client) = state.clients.get_client_mut(client_id.clone()) {
                            client.send_delete_id(object_id);
                        }
                    }
                    match (created_id, ret) {
                        (Some(child_id), Some(child_data)) => {
                            if let Ok(client) = state.clients.get_client_mut(client_id.clone()) {
                                client
                                    .map
                                    .with(child_id.id, |obj| obj.data.user_data = child_data)
                                    .unwrap();
                            }
                        }
                        (None, None) => {}
                        (Some(child_id), None) => {
                            // Allow the callback to not return any data if the client is already dead (typically
                            // if the callback provoked a protocol error)
                            if let Ok(client) = state.clients.get_client(client_id.clone()) {
                                if !client.killed {
                                    panic!(
                                        "Callback creating object {child_id} did not provide any object data."
                                    );
                                }
                            }
                        }
                        (None, Some(_)) => {
                            panic!("An object data was returned from a callback not creating any object");
                        }
                    }
                    // dropping the object calls destructors from which users could call into wayland-backend again.
                    // so lets release and relock the state again, to avoid a deadlock
                    std::mem::drop(state);
                    std::mem::drop(object);
                    state = self.state.lock().unwrap();
                }
                DispatchAction::Bind { object, client, global, handler } => {
                    // temporarily unlock the state Mutex while this request is dispatched
                    std::mem::drop(state);
                    let child_data = handler.bind(
                        &handle.clone(),
                        data,
                        ClientId { id: client.clone() },
                        GlobalId { id: global },
                        ObjectId { id: object.clone() },
                    );
                    // acquire the lock again and continue
                    state = self.state.lock().unwrap();
                    if let Ok(client) = state.clients.get_client_mut(client.clone()) {
                        client.map.with(object.id, |obj| obj.data.user_data = child_data).unwrap();
                    }
                }
            }
        }
        Ok(dispatched)
    }
}

enum DispatchAction<D: 'static> {
    Request {
        object: Object<Data<D>>,
        object_id: InnerObjectId,
        opcode: u16,
        arguments: SmallVec<[Argument<ObjectId, OwnedFd>; 4]>,
        is_destructor: bool,
        created_id: Option<InnerObjectId>,
    },
    Bind {
        object: InnerObjectId,
        client: InnerClientId,
        global: InnerGlobalId,
        handler: Arc<dyn GlobalHandler<D>>,
    },
}

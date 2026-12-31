# wayland-backend 0.3.17, patched

The published crate `wayland-backend` 0.3.17 (crates.io, `MIT`, sha256
`38a91b4eaddff87b1cd1074985e3713da4af2c49742d1b356b2c01670a67a078`, wayland-rs commit
`72f7fe0d9e99cb720ed57ade0c3077aec533b6ab`, `wayland-backend`), with changes to its pure-Rust
backend. `[patch.crates-io]` in the repository's root `Cargo.toml` puts it in place of the
published crate for every crate of the workspace.

The wire parser of change 1 serves both sides of the pure-Rust backend. On the server it is
Sulphur's. On the client it is that of every workspace crate that reaches `wayland-client`
(the OSD, the launcher, the dock, the bar, the idle daemon, the control center and
`athanor-sulphur-client` among them): those clients now reject an event with a null in a slot
the signature does not admit, or with a new id of 0, with the protocol error "Malformed Wayland
message.", as libwayland's client does.
Only athanor-sal's optional `gpu` feature turns on `client_system`, which links libwayland's
client and does not use this parser.

## 1. A null the signature forbids is a malformed message

### Why

The wire parser read a string of length 0 as a null whatever the signature said, and took an
object or a new id of 0 as it came, so it accepted nulls the signature forbids. libwayland
rejects these nulls when it reads the message, and the patch brings the parser to the same
behaviour.

### The change

`src/rs/wire.rs`, `parse_message`: a null string where the signature says `AllowNull::No`, a
null object where it says `AllowNull::No` and a new id of 0 are `MessageParseError::Malformed`.

```diff
--- a/src/rs/wire.rs
+++ b/src/rs/wire.rs
@@ -4,7 +4,7 @@
 use std::ffi::CStr;
 use std::os::unix::io::{BorrowedFd, OwnedFd, RawFd};
 
-use crate::protocol::{Argument, ArgumentType, Message};
+use crate::protocol::{AllowNull, Argument, ArgumentType, Message};
 
 use smallvec::SmallVec;
 
@@ -204,7 +204,7 @@
                     ArgumentType::Int => Ok(Argument::Int(front as i32)),
                     ArgumentType::Uint => Ok(Argument::Uint(front)),
                     ArgumentType::Fixed => Ok(Argument::Fixed(front as i32)),
-                    ArgumentType::Str(_) => {
+                    ArgumentType::Str(allow_null) => {
                         read_array_from_payload(front as usize, tail).and_then(|(v, rest)| {
                             tail = rest;
                             if !v.is_empty() {
@@ -212,12 +212,19 @@
                                     Ok(s) => Ok(Argument::Str(Some(Box::new(s.into())))),
                                     Err(_) => Err(MessageParseError::Malformed),
                                 }
-                            } else {
+                            } else if allow_null == AllowNull::Yes {
                                 Ok(Argument::Str(None))
+                            } else {
+                                // A null where the signature forbids one, as libwayland rejects it.
+                                Err(MessageParseError::Malformed)
                             }
                         })
                     }
+                    ArgumentType::Object(AllowNull::No) if front == 0 => {
+                        Err(MessageParseError::Malformed)
+                    }
                     ArgumentType::Object(_) => Ok(Argument::Object(front)),
+                    ArgumentType::NewId if front == 0 => Err(MessageParseError::Malformed),
                     ArgumentType::NewId => Ok(Argument::NewId(front)),
                     ArgumentType::Array => {
                         read_array_from_payload(front as usize, tail).map(|(v, rest)| {
```

## 2. A malformed request ends its client with a protocol error

### Why

The server closed the connection of a client whose request it could not parse without telling
it why. libwayland posts `wl_display.error` with `invalid_method` first, and a client's log
then names the error instead of a lost connection.

### The change

`src/rs/server_impl/client.rs`, `Client::next_request`: a malformed request posts
`wl_display.error` (`invalid_method`), which ends the client as any protocol error does.

```diff
--- a/src/rs/server_impl/client.rs
+++ b/src/rs/server_impl/client.rs
@@ -369,7 +369,12 @@
                     continue;
                 }
                 Err(MessageParseError::Malformed) => {
-                    self.kill(DisconnectReason::ConnectionClosed);
+                    // The client learns why, as libwayland tells it: an unknown object or
+                    // opcode, or arguments its signature does not admit.
+                    self.post_display_error(
+                        DisplayError::InvalidMethod,
+                        CString::new("Malformed request.").unwrap(),
+                    );
                     return Err(rustix::io::Errno::PROTO.into());
                 }
             };
```

Sulphur's test `fixture::null_arguments::a_null_the_signature_forbids_ends_only_its_client`
fails without either change.

## 3. The workspace's `unsafe_code` denial stays outside the crate

### Why

Cargo caps the lints of a registry dependency, not those of a path dependency. The workspace
denies `unsafe_code` in the root `Cargo.toml`'s `[workspace.lints]`, which reaches only the
crates that set `lints.workspace = true`, and this copy does not; the attribute keeps the crate
as published should a rustflags `-D unsafe_code` ever reach a path dependency again
(`verify.py build-policy` keeps lint flags out of `.cargo/config.toml`).

### The change

`src/lib.rs` gains `#![allow(unsafe_code)]`, which restores the crate as published.

### Upstream

Changes 1, 2, 4, 5 and 6 are not proposed to wayland-rs; whether and when is the maintainer's decision.

## 4. One read per client per pass, one pass per dispatch

### Why

`dispatch_all_clients` polled its clients again until none had anything to read, and
`dispatch_events_for` read a client's socket until it would block. A client that writes requests
as fast as the compositor handles them never lets either loop end, so the compositor's event
loop never runs again: no other client is served, no frame is drawn, and the lock screen never
appears (wayland-rs#994). libwayland's server returns to its event loop after each client's
read.

### The change

`src/rs/server_impl/client.rs`, `Client::next_request`, takes `may_read` and reads from the
socket only while it is set, clearing it; past that it answers `WouldBlock` once the buffer
holds no whole request. `src/rs/server_impl/common_poll.rs`: `dispatch_events_for` allows one
read per call, and `dispatch_all_clients` makes one pass over the clients that epoll (or kqueue)
reports and returns. A pass handles at most one buffer, 4096 bytes, of each client's requests,
and, unless its time is up (change 6), leaves in the buffer at most part of a request, whose rest
is still on the socket: the
socket stays readable, its level-triggered registration reports it again at the next pass, and
no whole request waits for a read that nothing would wake. A client still readable after its
pass is at the tail of epoll's ready list, so the clients are served in turn.

```diff
--- a/src/rs/server_impl/client.rs
+++ b/src/rs/server_impl/client.rs
@@ -346,6 +346,7 @@ impl<D> Client<D> {
     #[allow(clippy::type_complexity)]
     pub(crate) fn next_request(
         &mut self,
+        may_read: &mut bool,
     ) -> std::io::Result<(Message<u32, OwnedFd>, Object<Data<D>>)> {
         if self.killed {
             return Err(rustix::io::Errno::PIPE.into());
@@ -359,6 +360,11 @@ impl<D> Client<D> {
             }) {
                 Ok(msg) => msg,
                 Err(MessageParseError::MissingData) | Err(MessageParseError::MissingFD) => {
+                    // One read per pass: what the socket still holds waits for the next pass,
+                    // which its readiness brings, once the other clients have had theirs.
+                    if !std::mem::take(may_read) {
+                        return Err(rustix::io::Errno::AGAIN.into());
+                    }
                     // need to read more data
                     if let Err(e) = self.socket.fill_incoming_buffers() {
                         if e.kind() != std::io::ErrorKind::WouldBlock {
--- a/src/rs/server_impl/common_poll.rs
+++ b/src/rs/server_impl/common_poll.rs
@@ -84,24 +84,21 @@ impl<D> InnerBackend<D> {
         let poll_fd = self.poll_fd();
         let mut dispatched = 0;
         let mut events = Vec::<epoll::Event>::with_capacity(32);
-        loop {
-            let buffer = rustix::buffer::spare_capacity(&mut events);
-            epoll::wait(poll_fd.as_fd(), buffer, Some(&Timespec::default()))?;
-
-            if events.is_empty() {
-                break;
-            }
+        // One pass, then back to the event loop: the clients still readable wake it again, at
+        // the tail of the level-triggered ready list, so that one flooding client neither keeps
+        // the loop here nor goes ahead of the others.
+        let buffer = rustix::buffer::spare_capacity(&mut events);
+        epoll::wait(poll_fd.as_fd(), buffer, Some(&Timespec::default()))?;
 
-            for event in events.drain(..) {
-                let id = InnerClientId::from_u64(event.data.u64());
-                // remove the cb while we call it, to gracefully handle reentrancy
-                if let Ok(count) = self.dispatch_events_for(data, id) {
-                    dispatched += count;
-                }
+        for event in events.drain(..) {
+            let id = InnerClientId::from_u64(event.data.u64());
+            // remove the cb while we call it, to gracefully handle reentrancy
+            if let Ok(count) = self.dispatch_events_for(data, id) {
+                dispatched += count;
             }
-            let cleanup = self.state.lock().unwrap().cleanup();
-            cleanup(&self.handle(), data);
         }
+        let cleanup = self.state.lock().unwrap().cleanup();
+        cleanup(&self.handle(), data);
 
         Ok(dispatched)
     }
@@ -119,24 +116,19 @@ impl<D> InnerBackend<D> {
         let poll_fd = self.poll_fd();
         let mut dispatched = 0;
         let mut events = Vec::<Event>::with_capacity(32);
-        loop {
-            let buffer = rustix::buffer::spare_capacity(&mut events);
-            let nevents = unsafe { kevent(&poll_fd, &[], buffer, Some(Duration::ZERO))? };
-
-            if nevents == 0 {
-                break;
-            }
+        // One pass, as on Linux above.
+        let buffer = rustix::buffer::spare_capacity(&mut events);
+        unsafe { kevent(&poll_fd, &[], buffer, Some(Duration::ZERO))? };
 
-            for event in events.drain(..) {
-                let id = InnerClientId::from_u64(event.udata() as u64);
-                // remove the cb while we call it, to gracefully handle reentrancy
-                if let Ok(count) = self.dispatch_events_for(data, id) {
-                    dispatched += count;
-                }
+        for event in events.drain(..) {
+            let id = InnerClientId::from_u64(event.udata() as u64);
+            // remove the cb while we call it, to gracefully handle reentrancy
+            if let Ok(count) = self.dispatch_events_for(data, id) {
+                dispatched += count;
             }
-            let cleanup = self.state.lock().unwrap().cleanup();
-            cleanup(&self.handle(), data);
         }
+        let cleanup = self.state.lock().unwrap().cleanup();
+        cleanup(&self.handle(), data);
 
         Ok(dispatched)
     }
@@ -147,13 +139,15 @@ impl<D> InnerBackend<D> {
         client_id: InnerClientId,
     ) -> std::io::Result<usize> {
         let mut dispatched = 0;
+        // The one read from the client's socket this pass allows.
+        let mut may_read = true;
         let handle = self.handle();
         let mut state = self.state.lock().unwrap();
         loop {
             let action = {
                 let state = &mut *state;
                 if let Ok(client) = state.clients.get_client_mut(client_id.clone()) {
-                    let (message, object) = match client.next_request() {
+                    let (message, object) = match client.next_request(&mut may_read) {
                         Ok(v) => v,
                         Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                             if dispatched > 0 {
```

Sulphur's tests `fixture::flood::a_flooding_client_does_not_starve_the_others`, which fails
without the change, and `fixture::flood::a_burst_longer_than_one_read_is_served_to_its_end`,
which would fail if a pass left whole requests in the buffer.

## 5. At most 1024 received files wait for the message that takes them

### Why

The files sent with a client's bytes wait in a queue until a request whose signature names a
file takes one. Nothing bounded that queue, so files that no request takes stayed open in the
compositor for as long as their client was connected. libwayland's server keeps their numbers in
a buffer of 4096 bytes, unless the compositor asks for more, and ends a connection with more than
the 1024 that fit (`src/connection.c`, `decode_cmsg`).

### The change

`src/rs/socket.rs`, `BufferedSocket::fill_incoming_buffers`: a read that leaves more than 1024
files waiting is logged and is the error `EOVERFLOW`, which ends the connection as any failed
read does. The bound holds on both sides of the pure-Rust backend.

```diff
--- a/src/rs/socket.rs
+++ b/src/rs/socket.rs
@@ -22,6 +22,8 @@
 pub const MAX_FDS_OUT: usize = 28;
 /// Maximum number of bytes that can be sent in a single socket message
 pub const MAX_BYTES_OUT: usize = 4096;
+/// Maximum number of received FD that wait for the message that takes them, as in libwayland
+const MAX_FDS_IN: usize = 1024;
 
 /*
  * Socket
@@ -270,6 +272,11 @@
         }
         // advance the storage
         self.in_data.advance(in_bytes);
+        if self.in_fds.len() > MAX_FDS_IN {
+            // the other end sends FDs that no message takes
+            crate::log_warn!("more than {MAX_FDS_IN} received FDs wait: the connection ends");
+            return Err(rustix::io::Errno::OVERFLOW.into());
+        }
         Ok(())
     }
 
```

Sulphur's test `fixture::received_files::files_no_request_takes_end_only_their_client` fails
without the change; `fixture::received_files::files_ahead_of_their_requests_are_served_up_to_the_bound`
holds the bound from the other side. One client's waiting files fit in the compositor's limit of
open files because Sulphur raises its soft limit to the hard one at start (`src/open_files.rs`):
systemd's default for the hard limit is 524288.

## 6. A pass over the clients serves requests for 4 ms at most

### Why

A pass served every request it had read, however long they took, and only then did the event loop
go on to the other clients, the input and the frames.

### The change

`src/rs/server_impl/common_poll.rs`, on Linux: `dispatch_all_clients` serves requests until 4 ms
have passed since it began and then returns, once the request under way ends. The clients it did
not reach, and the one it was serving, wait in a queue for the next pass, which begins with them:

- **Order and fairness.** A client is in the queue once. The one whose turn the time ended goes
  behind the others, and a turn serves at least one request. The order of a client's own requests
  does not change, and no client is ended for the time its requests take.
- **Waking.** No socket wakes the event loop for requests already read. An eventfd that is always
  readable is registered in the backend's epoll, and epoll reports it only while the queue holds a
  client: the file descriptor the compositor polls then stays readable, and is quiet again when the
  queue is empty.
- **Memory and files.** A client's socket is read only when its buffer holds no whole request, so
  what waits is at most the one buffer of change 4 and the files of change 5.
- **A client that goes.** A client that closes its connection has the requests it sent served, in
  its turns, before the end of its socket is read. One the compositor ends loses its place at its
  next turn; an id names one connection only, never a later one.

A turn that ends as the last request is served gives the client one turn more, which finds nothing
and ends its wait. The 4 ms cover the requests, with the release of the objects they destroy. The
queue is searched for each client epoll reports, at most 32 a pass, which costs little next to one
request. On the systems with kqueue a pass has no bound. How many surfaces and popups a client may
have is the compositor's rule (`CLIENT_SURFACES` and `CLIENT_POPUPS` in its `src/handlers.rs`).

```diff
--- a/src/rs/server_impl/common_poll.rs
+++ b/src/rs/server_impl/common_poll.rs
@@ -1,6 +1,7 @@
 use std::{
     os::unix::io::{AsRawFd, BorrowedFd, OwnedFd},
     sync::{Arc, Mutex},
+    time::Instant,
 };
 
 use super::{
@@ -15,7 +16,9 @@ use crate::{
 };
 
 #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
-use rustix::event::{epoll, Timespec};
+use rustix::event::{epoll, eventfd, EventfdFlags, Timespec};
+#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+use std::{collections::VecDeque, time::Duration};
 
 #[cfg(any(
     target_os = "dragonfly",
@@ -27,9 +30,31 @@ use rustix::event::{epoll, Timespec};
 use rustix::event::kqueue::*;
 use smallvec::SmallVec;
 
+/// How long one pass over the clients serves requests. The request under way then ends, and the
+/// others wait for the next pass, after the event loop's other sources.
+#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+const PASS: Duration = Duration::from_millis(4);
+
+/// What epoll reports for `Turns::wake`. No client has this id: its half is an index in a `Vec`.
+#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+const WAKE: u64 = u64::MAX;
+
+/// The clients whose turn the last pass did not reach or did not end.
+#[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+#[derive(Debug)]
+struct Turns {
+    waiting: VecDeque<InnerClientId>,
+    /// Always readable. epoll reports it only while clients wait, so that the event loop comes
+    /// back for the requests already read, for which no socket wakes it.
+    wake: OwnedFd,
+    reported: bool,
+}
+
 #[derive(Debug)]
 pub struct InnerBackend<D: 'static> {
     state: Arc<Mutex<State<D>>>,
+    #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+    turns: Mutex<Turns>,
 }
 
 impl<D> InnerBackend<D> {
@@ -48,7 +73,22 @@ impl<D> InnerBackend<D> {
         ))]
         let poll_fd = kqueue().map_err(Into::into).map_err(InitError::Io)?;
 
-        Ok(Self { state: Arc::new(Mutex::new(State::new(poll_fd))) })
+        #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+        let turns = {
+            let wake =
+                eventfd(1, EventfdFlags::CLOEXEC).map_err(Into::into).map_err(InitError::Io)?;
+            let data = epoll::EventData::new_u64(WAKE);
+            epoll::add(&poll_fd, &wake, data, epoll::EventFlags::empty())
+                .map_err(Into::into)
+                .map_err(InitError::Io)?;
+            Mutex::new(Turns { waiting: VecDeque::new(), wake, reported: false })
+        };
+
+        Ok(Self {
+            state: Arc::new(Mutex::new(State::new(poll_fd))),
+            #[cfg(any(target_os = "linux", target_os = "android", target_os = "redox"))]
+            turns,
+        })
     }
 
     pub fn flush(&self, client: Option<ClientId>) -> std::io::Result<()> {
@@ -71,7 +111,7 @@ impl<D> InnerBackend<D> {
         data: &mut D,
         client_id: InnerClientId,
     ) -> std::io::Result<usize> {
-        let ret = self.dispatch_events_for(data, client_id);
+        let ret = self.dispatch_events_for(data, client_id, None);
         let cleanup = self.state.lock().unwrap().cleanup();
         cleanup(&self.handle(), data);
         ret
@@ -90,16 +130,43 @@ impl<D> InnerBackend<D> {
         let buffer = rustix::buffer::spare_capacity(&mut events);
         epoll::wait(poll_fd.as_fd(), buffer, Some(&Timespec::default()))?;
 
+        // The clients that wait since the last pass come first, then those epoll reports.
+        let deadline = Instant::now() + PASS;
+        let mut waiting = std::mem::take(&mut self.turns.lock().unwrap().waiting);
         for event in events.drain(..) {
-            let id = InnerClientId::from_u64(event.data.u64());
-            // remove the cb while we call it, to gracefully handle reentrancy
-            if let Ok(count) = self.dispatch_events_for(data, id) {
+            let key = event.data.u64();
+            let id = InnerClientId::from_u64(key);
+            if key != WAKE && !waiting.contains(&id) {
+                waiting.push_back(id);
+            }
+        }
+        while let Some(id) = waiting.pop_front() {
+            // An error ends the turn: the client has no whole request left, or it is gone.
+            let served = self.dispatch_events_for(data, id.clone(), Some(deadline));
+            let late = Instant::now() >= deadline;
+            if let Ok(count) = served {
                 dispatched += count;
+                if late {
+                    // What it has sent and was not served keeps its place behind the others.
+                    waiting.push_back(id);
+                }
+            }
+            if late {
+                break;
             }
         }
         let cleanup = self.state.lock().unwrap().cleanup();
         cleanup(&self.handle(), data);
 
+        let mut turns = self.turns.lock().unwrap();
+        turns.waiting.append(&mut waiting);
+        let report = !turns.waiting.is_empty();
+        if report != turns.reported {
+            let flags = if report { epoll::EventFlags::IN } else { epoll::EventFlags::empty() };
+            epoll::modify(poll_fd, &turns.wake, epoll::EventData::new_u64(WAKE), flags)?;
+            turns.reported = report;
+        }
+
         Ok(dispatched)
     }
 
@@ -123,7 +190,7 @@ impl<D> InnerBackend<D> {
         for event in events.drain(..) {
             let id = InnerClientId::from_u64(event.udata() as u64);
             // remove the cb while we call it, to gracefully handle reentrancy
-            if let Ok(count) = self.dispatch_events_for(data, id) {
+            if let Ok(count) = self.dispatch_events_for(data, id, None) {
                 dispatched += count;
             }
         }
@@ -137,6 +204,7 @@ impl<D> InnerBackend<D> {
         &self,
         data: &mut D,
         client_id: InnerClientId,
+        deadline: Option<Instant>,
     ) -> std::io::Result<usize> {
         let mut dispatched = 0;
         // The one read from the client's socket this pass allows.
@@ -144,6 +212,10 @@ impl<D> InnerBackend<D> {
         let handle = self.handle();
         let mut state = self.state.lock().unwrap();
         loop {
+            // A turn serves one request at least, so that every pass gets further.
+            if dispatched > 0 && deadline.is_some_and(|deadline| Instant::now() >= deadline) {
+                break;
+            }
             let action = {
                 let state = &mut *state;
                 if let Ok(client) = state.clients.get_client_mut(client_id.clone()) {
```

Sulphur's tests `fixture::flood::a_long_burst_leaves_the_others_their_turn`,
`fixture::flood::a_long_burst_is_served_to_its_end_and_the_loop_rests` and
`fixture::flood::a_client_gone_with_requests_waiting_leaves_nothing_behind` fail without the
change; the second also fails when the event loop is not woken for the requests that wait, and the
third when a client that is gone keeps its place.

## When it goes

With the first release of `wayland-backend` whose parser rejects these nulls, whose server
tells a client its request was malformed and returns to its event loop after one read of each
client, which bounds the received files that wait and the time a pass takes: remove this
directory, its `[patch.crates-io]` entry and `exclude` entry in the root `Cargo.toml` and its
line in `VENDORED_CRATES` of `scripts/verify.py`, and update the lockfile with cargo.

# Athanor bus API

Status: **revision 1 (2026-12-20), proposed, to be approved by the maintainer with the pull request that records it (ADR-0074).** Nothing in this document is approved yet. It answers the last item of issue #2079, a specification entry for `athanor-bus-api`, which the maintainer asked for on 2026-12-20. The maintainer took the seven choices of section 4 on 2026-12-20, each as this draft recommended; BA1 to BA9 apply them, and the document as a whole is approved only when the pull request that records it merges.

## 1. Context

- **What the crate is today** (read at `origin/iso-v0` `d511435a4`). `system/athanor-bus-api` holds `lib.rs` and `polkit.rs`: the polkit `Subject` and result types, the proxy of `org.freedesktop.PolicyKit1.Authority`, and the helpers that ask polkit about a caller, such as `check_polkit_auth_zbus` (`system/athanor-bus-api/src/polkit.rs#check_polkit_auth_zbus`). athanor-update and athanor-resolver gate their methods with it, and athanor-polkit-agent reads its `PolkitSubject`. `docs/architecture/components.toml` marks the crate `status = "missing"`.
- **Why it has no specification.** ADR-0073 item 3 kept the crate on three conditions: a specification, a closed PID-reuse window, and nothing that only retired crates use. ADR-0103 D10 deleted the mesh and post-quantum residue, and `verify.py bus-api-residue` keeps it out: its docstring calls the crate "the shared polkit client and nothing else" and lets only `lib.rs` and `polkit.rs` exist under `src/` (`scripts/verify.py#bus_api_residue`). The specification and the PID-reuse window are still open (BA2).
- **The defect of #2079.** Each own D-Bus interface is named by string literals that every caller redeclares. `os.athanor.ControlCenter1` is declared in the control center's `bus.rs`, the bar's `control_center.rs`, athanor-sessiond (`system/athanor-sessiond/src/bus.rs#CONTROL_CENTER`), athanor-sulphur (`forge/specs/athanor-sulphur/athanor-sulphur-1.0.0/src/session_calls.rs#CONTROL_CENTER`) and in athanor-sulphur-client's command strings. `os.athanor.Update1` is declared in athanor-trust-state, in the update service (`forge/specs/athanor-update/athanor-update-1.0.0/src/serve.rs#BUS_NAME`) and in the notifier (`forge/specs/athanor-update/athanor-update-notify-1.0.0/src/main.rs#UPDATE`). No own interface has a typed proxy: every caller builds its call by hand, through zbus or through GLib's gio. A rename or a changed signature on one side still compiles on the other, and fails only at run time.
- **The work already on a branch.** `feat/services-s2` (head `e6e341929`, not merged) adds three modules to the crate, `control_center1`, `osd1` and `notifications1`, each with the constants `NAME`, `PATH` and `INTERFACE` and no proxy or trait; `notifications1` has no `NAME`, because athanor-shelld serves the interface under `org.freedesktop.Notifications`. It adds the Semgrep rule `own-bus-name-outside-bus-api`, which flags a Rust string literal that is exactly one of those three names or paths outside the crate and the serving crates, and widens `verify.py bus-api-residue` to the three new files. This document takes that branch as its first construction step (BA9) and the form of its modules as the form of every module (BA3).
- **What binds this document.** ADR-0074 and ADR-0145 (only an approved revision is implemented); `AGENTS.md` and `system/AGENTS.md` (stop-and-ask: `athanor-bus-api/src/polkit.rs`, polkit and authentication); `.claude/rules/merging.md` (a pull request that touches polkit, authentication, the trust seal or a unit's admission of its callers is heavy); `doc_control_center.md` CC3 (models speak D-Bus through zbus with typed proxies declared once, and gio stays only where the toolkit needs it); ADR-0151 (checks and documentation hygiene are frozen until the first target of 1.0, unless they block a merge, so a check this document names is added in the pull request that fixes its class of defect).

## 2. Decisions (proposed)

**BA1. Purpose and scope.** `athanor-bus-api` is the one place where Athanor's own D-Bus contracts are written down in Rust.

- **What belongs in it.**
  - The polkit client of the daemons: the subject types, the authority proxy and the helpers that build a subject from the caller (`polkit.rs`).
  - One module per own D-Bus interface, as BA3 to BA5 define it. An own interface is one whose name starts with `os.athanor.`: Athanor defines it, serves it and calls it. BA7 lists them.
- **What does not belong in it.**
  - Third-party interfaces: logind, systemd, NetworkManager, BlueZ, UPower, USBGuard, the freedesktop notification and portal interfaces and every other interface Athanor calls but does not define. Their proxies stay with the model that uses them (`doc_control_center.md` CC3, athanor-services) or with their owner (athanor-unit holds logind's `Session` proxy).
  - Implementation logic. A module holds names, the wire shape of each method, property and signal, the error names, and the adaptor that hands a call to its server (BA5). It holds no policy, no state, no I/O beyond the D-Bus call itself, and no admission rule: who may call a method is decided by its server, with `athanor_unit::bus_caller` or polkit.
  - Wayland protocols, which `doc_own_stack.md` OS5 describes in their own files, and application ids such as `os.athanor.Settings`, which name a window, not a bus interface.
- **Dependencies.** zbus and serde, as today. The `zbus` feature (section 4, choice 1) gates everything that needs zbus, so a consumer that only needs the names links no D-Bus library. No dependency that `verify.py bus-api-residue` denies, and no new dependency without an amendment to this entry.

**BA2. The trust boundary it sits on.** The crate is linked by daemons that run as root on the system bus (athanor-update, athanor-resolver) and by every session program that serves or calls an own interface. A change here reaches both sides of every contract at once, which is its purpose and its risk.

- **The polkit subject.** On the system bus the subject is the caller's unique name, `system-bus-name`, which polkit resolves itself. On the session bus, whose names polkit cannot see, the subject is the caller's process as the bus driver reports it (`system/athanor-bus-api/src/polkit.rs#unix_process_subject`). The subject is never built from the daemon's own connection and never short-circuits on uid 0 (`verify.py polkit-subject`). A change that builds the subject from the wrong process makes polkit judge the daemon, or another process, instead of the caller: athanor-update would apply or roll back an image, and athanor-resolver change DNS, for a caller polkit should have refused.
- **The open PID-reuse window.** `unix_process_subject` sends a `unix-process` subject with `start-time` 0, which lets polkit read the process's start time from `/proc` after the lookup; a PID reused in between is judged in place of the caller. ADR-0073 item 3 asks for that window to be closed. The fix is to pass the caller's pidfd from `GetConnectionCredentials` once the image's polkit accepts it. It is a stop-and-ask change of `polkit.rs` and a step of its own (BA9 step 7), tracked in issue #1357. At `d511435a4` no crate outside athanor-bus-api calls `unix_process_subject` or `check_subject`, so the window is not reachable from a shipped daemon today.
- **The names.** The admission checks in the repository compare a caller's systemd unit and executable, not its bus name (`athanor_unit::bus_caller::admit`). A name still decides which peer is checked:
  - a client that sends something sensitive first asks the bus who owns a well-known name and admits that owner, then sends to it: the Bluetooth pairing request goes only to the owner of `os.athanor.Agents1` admitted as `athanor-sessiond.service` (`pair_device` in `system/athanor-services/src/agents.rs`), and athanor-portal sends input only to the owner of `os.athanor.Eis` admitted as the compositor (`system/athanor-portal/src/eis.rs#NAME`);
  - on the system bus, the policy files under `dbus-1/system.d/` let callers reach `os.athanor.Update1` and `os.athanor.Resolver1` by name and interface.
  A wrong name in either place fails closed: nobody owns it, the owner is refused, or the bus policy denies the call. The loosening risk is a policy file widened to match a renamed name, and that file is outside this crate (BA8).
- **The adaptor.** A server's adaptor (BA5) is the code that hands the server each call with the caller's identity, the message header. An adaptor that dropped or replaced it would leave the server unable to admit its callers, and the failure would be open, not closed. This is why the whole crate, not only `polkit.rs`, is a stop-and-ask area (section 4, choice 2).
- **What a change here can break.**
  - In `polkit.rs`: the subject of every polkit check of the system daemons.
  - In a module's names: every caller and the server of that interface, at once, at run time, with each check failing closed.
  - In an adaptor: the caller identity a server admits with.
  - In the manifest: the dependency set of two root daemons, which `verify.py bus-api-residue` bounds.

**BA3. One module per own interface: names and constants.**

- **Naming.** The module is named after the interface, without the `os.athanor.` prefix, in snake case, with its version: `os.athanor.ControlCenter1` is `control_center1`, `os.athanor.PairingPrompt1` is `pairing_prompt1`. A second version is a second module (BA6).
- **The constants.** Each is a `pub const` of type `&str`, with a documentation comment.
  - `NAME`: the well-known bus name the server owns, exactly as it is today. Two interfaces own a name without the version, `os.athanor.Eis` and `os.athanor.Portal`, and keep it: renaming a name is an incompatible change (BA6). A module whose interface is served under a name it does not own (`notifications1`, under `org.freedesktop.Notifications`) or on the server's unique name (`pairing_prompt1`) has no `NAME`; its documentation comment says where the interface is served.
  - `PATH`: the object path.
  - `INTERFACE`: the interface name. When it equals the bus name it is written `pub const INTERFACE: &str = NAME;`.
  - `ERROR_PREFIX` and one constant per error name a caller matches, when the interface defines errors, as athanor-trust-state's `ERROR_PREFIX` does for `os.athanor.Update1` today.
  - `XML`: the introspection data, only while a server or a caller of the interface is on gio (BA4, BA5).
- **The interface name stays a literal in two places,** because zbus 6.2.1's `#[proxy(interface = ...)]` and `#[interface(name = ...)]` take only a string literal (`zbus_utils` reads a `Lit::Str`): the proxy and the adaptor of the module itself. Both sit in the module, next to `INTERFACE`, and the module's test (BA5) checks that the three agree.

**BA4. The client side.**

- **zbus callers** call through the module's proxy, a hand-written `#[zbus::proxy]` trait with `interface`, `default_service` (when the module has a `NAME`) and `default_path` set (section 4, choice 4). A method, property or signal is declared once, with its Rust types, so a changed signature is a compile error in every caller.
- **gio callers** (the bar, Settings, athanor-sulphur-client and the overview's call of `os.athanor.Launcher1`) cannot use a zbus proxy without a second D-Bus stack, and `doc_control_center.md` CC3 already moves their models to zbus one at a time. Until a caller moves, it takes `NAME`, `PATH`, `INTERFACE` and the error names from the module and builds its gio call with them. The method name and the variant format stay strings checked at run time, against the `XML` of the module when the server is on gio, and against the zbus adaptor when it is not.
- **Command strings.** A `busctl` or `gdbus` command line that names an own interface (a keyboard shortcut, a `system_actions` entry of `os13-bindings.toml`) is built from the module's constants where it is built in Rust, and is listed by BA8 where it is data.

**BA5. The server side.**

- **The server trait.** Each module declares a Rust trait with one `async fn` per method and one accessor per property, with the types of the wire, and a last argument that carries the caller: the message header, from which the server reads the sender for its own admission. The server implements the trait on its own type.
- **The adaptor.** The module also holds the one `#[zbus::interface(name = "...")]` of the interface, on a generic wrapper type, `Served<T>`, whose methods only call `T`'s trait methods and return their result. The server serves `Served<its type>` at `PATH` and owns `NAME`. athanor-portal already serves a generic interface type this way (`system/athanor-portal/src/input.rs#Portal1`), so the form is proven with the workspace's zbus. A test fake of the interface in a caller's crate serves `Served<the fake>`, so a fake cannot drift from the server either.
- **What the adaptor cannot carry.** A server that needs a zbus feature the wrapper cannot pass on keeps its own `#[interface(name = ...)]` with a literal, is listed by name in the Semgrep rule's exclusions, and has a test that serves it on a peer-to-peer connection and calls every method through the module's proxy. At `d511435a4` the one known case is athanor-sulphur's `os.athanor.Eis1`, whose `#[interface]` sets `spawn = false`, which a wrapper generic over a trait has yet to be shown to carry.
- **The module's test.** For every module, `cargo test -p athanor-bus-api` serves `Served<a fake>` on a peer-to-peer connection and calls each method, property and signal through the proxy; when the module has an `XML`, the test also compares the adaptor's introspection with it. This is what ties `INTERFACE`, the proxy, the adaptor and the `XML` together.
- **gio servers** (the control center, the launcher, the library and Settings own their names with `gio::bus_own_name` and an introspection string of their own; the control center's is its `XML`, `forge/specs/athanor-control-center/athanor-control-center-1.0.0/src/bus.rs#XML`) stay on gio until each moves as `doc_control_center.md` CC3 says. Until then they register the module's `XML` and take `NAME` and `PATH` from it, and their own literal is deleted. When a server moves to zbus it serves the adaptor and the module's `XML` is deleted, unless a gio caller remains.

**BA6. Versioning.** An own interface changes compatibly in place, and incompatibly only under a new name.

- **Compatible, in `…1`:** a new method, a new property, a new signal, a new error name, a new optional key in a dictionary argument.
- **Incompatible, never in place:** removing or renaming a method, property, signal or error; changing an argument, a return value or a property type; changing what a method does with an existing argument; renaming the bus name, the path or the interface. Such a change is a new interface, `os.athanor.<Name>2`, in a new module `<name>2`, served beside `…1` until every caller in the repository has moved, then `…1` and its module are deleted in one pull request.
- **Why, in an image that updates atomically.** The packages that serve and call an interface are separate RPMs, and the laptop overlay tests and partial rebuilds install some of them out of step. A caller of the old shape then gets `UnknownInterface` or `UnknownMethod`, which it can report, instead of a reply it decodes wrongly.

**BA7. The inventory of own interfaces** (read at `d511435a4`; "zbus" and "gio" name the D-Bus library of the server or the caller; "covered by S2" means `feat/services-s2` adds its constants). Callers named "none" have no Rust caller outside the serving crate; the shell scripts and Python tests that call them are BA8's data.

| Interface | Bus | Name, path | Server | Callers | Names declared today | Covered by S2 |
| --- | --- | --- | --- | --- | --- | --- |
| `os.athanor.ControlCenter1` | session | the interface's name, `/os/athanor/ControlCenter1` | athanor-control-center, gio | the bar (gio), athanor-sessiond (zbus), athanor-sulphur (zbus), athanor-sulphur-client (command string) | control center, bar, athanor-sessiond, athanor-sulphur, athanor-sulphur-client | yes |
| `os.athanor.Osd1` | session | the interface's name, `/os/athanor/Osd1` | athanor-osd, zbus | the bar (gio), Settings (gio), athanor-sulphur (zbus) | athanor-osd, bar, Settings, athanor-sulphur | yes |
| `os.athanor.Notifications1` | session | served under `org.freedesktop.Notifications`, `/os/athanor/Notifications1` | athanor-shelld, zbus | the bar (gio) | athanor-shelld, bar | yes |
| `os.athanor.Update1` | system | the interface's name, `/os/athanor/Update1` | athanor-update, zbus | the bar and Settings (gio), athanor-lock, athanor-greeter-ui and athanor-update-notify (zbus), the greeter's client script | athanor-trust-state (used by the bar, Settings, athanor-lock and athanor-greeter-ui), athanor-update, athanor-update-notify | no |
| `os.athanor.Resolver1` | system | the interface's name, `/os/athanor/Resolver1` | athanor-resolver, zbus | none | athanor-resolver | no |
| `os.athanor.Launcher1` | session | the interface's name, `/os/athanor/Launcher1` | athanor-launcher, gio | athanor-sulphur (zbus), athanor-sulphur-client and the overview (gio), shortcut command strings | athanor-launcher, athanor-sulphur, athanor-sulphur-client, the overview | no |
| `os.athanor.Library1` | session | the interface's name, `/os/athanor/Library1` | athanor-library, gio | athanor-sulphur (zbus), athanor-sulphur-client (gio) | athanor-library, athanor-sulphur, athanor-sulphur-client | no |
| `os.athanor.Switcher1` | session | the interface's name, `/os/athanor/Switcher1` | athanor-switcher, zbus | athanor-sulphur (zbus) | athanor-switcher, athanor-sulphur | no |
| `os.athanor.Overview1` | session | the interface's name, `/os/athanor/Overview1` | athanor-overview, zbus | none | athanor-overview | no |
| `os.athanor.Settings1` | session | the interface's name, `/os/athanor/Settings1` | Settings, gio | none | Settings | no |
| `os.athanor.Agents1` | session | the interface's name, `/os/athanor/Agents1` | athanor-sessiond, zbus | athanor-services, for athanor-controls (zbus) | athanor-services | no |
| `os.athanor.PairingPrompt1` | session | the surface's unique name, `/os/athanor/PairingPrompt1` | each pairing surface, through athanor-services (zbus) | athanor-sessiond (zbus) | athanor-services | no |
| `os.athanor.Idle1` | session | the interface's name, `/os/athanor/Idle1` | athanor-idle, zbus | none | athanor-idle | no |
| `os.athanor.Portal1` | session | `os.athanor.Portal`, `/os/athanor/Portal1` | athanor-portal, zbus | none | athanor-portal | no |
| `os.athanor.Eis1` | session | `os.athanor.Eis`, `/os/athanor/Eis1` | athanor-sulphur, zbus, `spawn = false` | athanor-portal (zbus) | athanor-sulphur, athanor-portal | no |

- `os.athanor.Test1` (athanor-services' `testbus.rs`) is a test interface, compiled only for tests, and gets no module.
- Four interfaces of #2079's first item are owed by it beyond S2: `Update1` in full, and the proxy, server trait and adaptor of `ControlCenter1`, `Osd1` and `Notifications1`, which S2 gives constants only. The other eleven rows are owed by its second item ("every caller and server uses the module").

**BA8. The checks.**

- **The Semgrep rule `own-bus-name-outside-bus-api`** (added by S2). It flags a Rust string literal that is exactly an own name or path outside `system/athanor-bus-api/`. Each construction step adds its interfaces to the rule's alternation, the names without a version (`os.athanor.Eis`, `os.athanor.Portal`) included, and removes the serving crates from its exclusions as they move to the adaptor; the step that ends #2079 leaves only BA5's listed exceptions excluded. The alternation stays an enumeration, not a pattern of every `os.athanor.` string, because application ids such as `os.athanor.Settings` and `os.athanor.Dock` share the prefix (section 4, choice 6).
- **`verify.py bus-api-residue`**: the files allowed under `src/` grow by one per module; the mesh identifiers and the denied dependencies stay denied.
- **The module tests** of BA5, run by `cargo test -p athanor-bus-api`.
- **What remains unchecked.** The Semgrep rule reads Rust only. These name an own interface outside Rust and stay unchecked: the D-Bus activation files (`data/os.athanor.*.service`), the system bus policies (`dbus-1/system.d/os.athanor.*.conf`), `BusName=` in units, the RPM specs that install them, `os13-bindings.toml`, the command strings in data files, and the Python and shell tests of the rig and the acceptance VM. A `verify.py` check that each activation file, policy and `BusName=` names an interface of the crate, and that no policy grants more than the module's interface, is named here for the pull request after the ADR-0151 freeze lifts, as an issue opened with BA9's last step.

**BA9. Construction.** Each step is one pull request and merges on its own.

1. **This document**, with the crate's entry of `components.toml` pointing at it.
2. **`feat/services-s2`**, as it stands: the constants of `ControlCenter1`, `Osd1` and `Notifications1`, the Semgrep rule and the widened `bus-api-residue`.
3. **The form of the crate, on the S2 interfaces.** The `zbus` feature (section 4, choice 1); the proxy, server trait, adaptor and module test of `control_center1`, `osd1` and `notifications1`, and the `XML` of `control_center1`; athanor-osd and athanor-shelld serve the adaptor, the control center registers the module's `XML`, and athanor-sessiond and athanor-sulphur call through the proxies. Stop-and-ask, heavy.
4. **`Update1`.** The module `update1`; athanor-update serves its adaptor; athanor-update-notify, athanor-lock and athanor-greeter-ui call through the proxy; athanor-trust-state, the bar and Settings take its names (section 4, choice 3). It touches the trust seal and the greeter's path: heavy.
5. **The session shell's surfaces:** `launcher1`, `library1`, `switcher1`, `overview1` and `settings1`, with their servers and callers, athanor-sulphur-client included (section 4, choice 5).
6. **The session daemons and the portal:** `agents1`, `pairing_prompt1`, `idle1`, `portal1`, `eis1` and `resolver1`; the constants of athanor-services, athanor-idle and athanor-portal are deleted. The Semgrep rule then covers every row of BA7, and the issue of BA8's unchecked files is opened.
7. **The PID-reuse window** of BA2, in `polkit.rs`, once the image's polkit accepts a pidfd subject, or by deleting the unused helper (issue #1357). Stop-and-ask.

## 3. Changes to other documents

- `docs/architecture/components.toml`: the entry of `system/athanor-bus-api` becomes `status = "specified"`, `spec = "doc_bus_api.md"`, `item = "BA1"`, in this pull request.
- `system/AGENTS.md`: its stop-and-ask line names the whole crate, `athanor-bus-api/`, in place of `athanor-bus-api/src/polkit.rs`, with a pointer to this document (section 4, choice 2), in this pull request.
- No approved document changes. The specifications of each server (`doc_control_center.md` CC9, `doc_osd.md` OD4, `doc_update_trust.md` UT7, `doc_session_daemons.md` SD24 and the others) keep defining their interfaces' methods; this document fixes only where the Rust names and shapes live.

## 4. Choices taken

The maintainer took each choice on 2026-12-20, as this draft recommended; the rejected option follows each decision.

1. **A `zbus` feature, off by default** *(maintainer decision, 2026-12-20)*. The feature gates `polkit`, every proxy and every adaptor; the names, error names and `XML` are always built, so a consumer that needs only names links no D-Bus library. It settles choices 3 and 5: athanor-trust-state (serde, serde_json and libc today) and athanor-sulphur-client (gio, no zbus) take the names without zbus. Rejected: zbus unconditional, as today.
2. **The whole crate is stop-and-ask** *(maintainer decision, 2026-12-20)*, and the construction steps of BA9 count as asked once this document is approved. BA5's adaptors carry the caller identity every server admits with, and an interface changes rarely once its module exists. Rejected: only `polkit.rs`, as `system/AGENTS.md` said before this document.
3. **`Update1`'s names move to `update1`** *(maintainer decision, 2026-12-20)*. athanor-trust-state is part of the trust seal: it parses the state and checks that the reply comes from root (`state_reply`). The names (`NAME`, `PATH`, `INTERFACE`, `STATE_METHOD`, `ERROR_PREFIX`) move to `update1`, and athanor-trust-state takes them from there through choice 1, keeping `state_reply` and its rule; the fuzz workspace's lock gains the crate. `Update1` has five declarations today, the most of any interface. Rejected: the names stay in athanor-trust-state, excluded by the Semgrep rule, which would leave the update service and the notifier with copies of their own.
4. **Hand-written proxies** *(maintainer decision, 2026-12-20)*: `#[proxy]` traits written in each module and tested against its adaptor (BA5). The Rust adaptor is the source of an own interface; there is no upstream XML to generate from, and a generated file would be a second copy to keep in step. Rejected: proxies generated with `zbus-xmlgen` from introspection data, as `doc_disks.md` does once for udisks.
5. **athanor-sulphur-client takes the names without zbus** *(maintainer decision, 2026-12-20)*, through choice 1. It names `os.athanor.Library1` and `os.athanor.Launcher1` (`system/athanor-sulphur-client/src/launch.rs#ATHANOR_LAUNCHER`) and builds command strings for `ControlCenter1` and `Launcher1`. Rejected: the crate with zbus, and literals kept with an exclusion in the Semgrep rule.
6. **The Semgrep rule enumerates the names** *(maintainer decision, 2026-12-20)*, widened at each step (BA8). Rejected: any `"os.athanor.<Capital>…"` literal with exceptions, which flags the application ids and the polkit action ids that share the prefix and needs a growing exception list.
7. **No introspection XML ships in 1.0** *(maintainer decision, 2026-12-20)*: no file under `/usr/share/dbus-1/interfaces/`, and the `XML` constants exist only while a gio side needs them. These interfaces are private to the image: every caller is built from this repository, none is a public API, and a shipped file is one more copy each package must install and keep in step. Rejected: every module's introspection, generated from its adaptor at build time, shipped in `/usr/share/dbus-1/interfaces/`; it becomes the rule the day an interface is declared public.

## 5. Acceptance

1. **CI** `python3 scripts/verify.py bus-api-residue` passes, and the files under `system/athanor-bus-api/src/` are `lib.rs`, `polkit.rs` and one module per row of BA7.
2. **CI** `semgrep --test .semgrep/rules/` passes and `semgrep --error --config .semgrep/rules/own-bus-name-outside-bus-api.yaml system forge/specs` reports nothing, with the rule naming every name and path of BA7 and excluding only BA5's listed exceptions.
3. **CI** `cargo test -p athanor-bus-api --features zbus` runs, for every module, a test that serves the adaptor on a peer-to-peer connection and calls each method, property and signal through the proxy, and compares the introspection with the module's `XML` where it has one.
4. **CI** Outside `system/athanor-bus-api/` and BA5's listed exceptions, no Rust file holds `#[interface(name = "os.athanor.` or `#[zbus::interface(name = "os.athanor.` (a search with `rg` finds nothing).
5. **CI** `cargo tree -p athanor-sulphur-client -e normal` and `cargo tree -p athanor-trust-state -e normal` list no `zbus`.
6. **CI** `python3 scripts/verify.py coverage` reports `system/athanor-bus-api` as specified by `doc_bus_api.md`.

## 6. Decisions taken

- **D1. A specification of its own** (maintainer, 2026-12-20, issue #2079): the crate gets this document.
- **D2. The seven choices of section 4** (maintainer decisions, 2026-12-20): each taken as this draft recommended. Sections 2 and 3 apply them and stay proposed until the pull request that records this document merges.

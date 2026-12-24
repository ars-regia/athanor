# Athanor notification center

Status: **revision 2, approved by the maintainer on 2026-10-09.** Revision 1 was approved by the maintainer on 2026-10-04, with the decisions taken in conversation that day: the center is a second panel of the control center's program (NC1), `athanor-shelld` holds every notification fact (NC2), the history survives a reboot for a period the user chooses, seven days by default (NC3), automatic do not disturb by schedule, fullscreen and screen sharing (NC6), per-application settings including sound and timeout (NC5), sound on for every application by default (NC7), markup, progress and inline reply (NC9, NC10), a month calendar without events (NC11), and the classification of every register entry (section 3). It is the specification `doc_shell_standard.md`, section 4, step 6 requires for notifications and the calendar. Revision 2 takes in the changes later approved specifications made to it (the session lock's default and admission, `doc_lock_and_prompts.md` LP7 and ADR-0003 D4; Settings' unit, `doc_settings.md` SE4; the screen-sharing signal, `doc_portal.md` PT10; the assertive announcement, `doc_accessibility.md` AX6), hands the low-battery notice to `athanor-sessiond` (NC13, ADR-0100), gives Athanor's own session services a proven group (NC4), and applies section 4 to the documents it amends. It merges into the product branch with this approval (ADR-0077, point 3). Revision 2 was amended on 2026-11-04 by a name-only revision under ADR-0134, approved by the maintainer with #970, which renames the compositor's client crate to `athanor-sulphur-client`. Only identifiers are renamed; the specified behaviour does not change. Revision 2 was amended on 2026-11-22 (maintainer decision, 2026-11-22): in the history's storage, a write grant through a link in a directory that root alone does not write is refused, and `athanor-shelld` exits; the amendment approved by the maintainer with the pull request that records it. An amendment of 2026-12-17, proposed and to be approved by the maintainer with the pull request that records it (maintainer decision, 2026-12-17, #1941), completes what the daemon needs to serve Settings' Notifications page: the configuration directory in NC3's confinement, the identity of a confined sender in NC4, the format of the files and the schedule's keys in NC5, the manual state on disk in NC6, the signatures and the audience of the signals in NC8, and the order of NC16's first step. A further amendment of the same day, proposed and to be approved in the same way (#1941), records in NC6 the line format of `do-not-disturb-held-off` and how a held off ends with the schedule's window, also when the schedule is edited during the hold. An amendment of 2026-12-17, proposed and to be approved by the maintainer with the pull request that records it (maintainer decision, 2026-12-17), records that behind the filtered bus of `doc_session_daemons.md` SD9 NC8 cannot admit a confined Settings by unit, a gap owed with SD8 and SD9 (NC8; `doc_session_daemons.md` SD24). An amendment of 2026-12-22, proposed and to be approved by the maintainer with the pull request that records it (#1941), gives the history's file its version and its read bound (NC3; maintainer decision, 2026-12-22) and says what an entry holds, records that equal times of the schedule are refused (NC6), moves `History`, `ClearAll`, `ClearGroup` and `MarkRead` to the step that brings their first caller (NC8; maintainer decision, 2026-12-22), and changes the pull requests of NC16's first step (maintainer decision, 2026-12-22). A second amendment of 2026-12-22, proposed and to be approved by the maintainer with the pull request that records it (maintainer decision, 2026-12-22, #1941), records that `athanor-sulphur` sends the fullscreen state and that the bar reports it (section 1, NC6, NC16). An amendment of 2026-12-23, proposed and to be approved by the maintainer with the pull request that records it (#1941), keeps a held off of the fullscreen source from when a bar leaves until the next bar's first report (NC6). A second amendment of 2026-12-23, proposed and to be approved by the maintainer with the pull request that records it (#1602), ties the end-to-end checks in the dev VM to updates of `athanor-sulphur`. An amendment of 2026-12-23, proposed and to be approved by the maintainer with the pull request that records it (#1602), binds open doubt N6 to `athanor-sulphur`.

## 1. Context

- **What binds this document.**
  - `doc_shell_standard.md`: the gate (ST2), the register (ST3), the thresholds of ST5 (a first complete frame within 100 ms, the memory budgets, the soak, recovery within 1 s with the history kept), scenarios (ST6), accessibility and languages (ST7), the aesthetic signature (ST8).
  - `doc_bar.md`: `athanor-shelld` and its private interface admitted by unit (BR1), modules that hide when their service is absent (BR3), notifications (BR4), one popover at a time (BR6).
  - `doc_control_center.md`: the program `athanor-control-center` and its interface `os.athanor.ControlCenter1` (CC2), the models of `athanor-services` on `zbus` (CC3), the do-not-disturb state this document completes (CC7), opening and closing (CC9), Super+N kept for this surface (CC9).
  - `doc_shell.md`: GTK4, one process per surface, logic in crates with no GTK type (SH4).
  - Approved after revision 1: `doc_lock_and_prompts.md` (LP7, the lock's use of `lock_screen`), `doc_settings.md` (SE4 and SE17, Settings' unit and page), `doc_portal.md` (PT10, `CaptureSessions`), `doc_session_daemons.md` (SD14, the battery notices) and `doc_accessibility.md` (AX6, assertive announcements).
- **The register** (`shell-features.md`, Notifications and calendar) has 44 entries, F-notif-01 to F-notif-44, and F-bar-08 is the bar's unread indicator. Section 3 classifies each.
- **Facts verified on 2026-10-04** in `forge/specs/athanor-shelld/athanor-shelld-1.0.0`:
  - `athanor-shelld` advertises `actions`, `body`, `icon-static` and `persistence` (`src/notifications.rs#CAPABILITIES`), keeps at most 100 notifications in memory (`src/store.rs#CAPACITY`), and admits calls on `os.athanor.Notifications1` only from `athanor-bar.service` (`src/sender.rs`, checked in `src/notifications.rs`). *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it, #1941):* it now admits `athanor-settings.service` too, method by method (NC8).
  - Nothing is written to disk but the do-not-disturb switch (`src/dnd.rs`); the crash file of ST5 is specified and not built. *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it, #1941):* the history of NC3 is now written (`src/history.rs`).
  - The unit sets `MemoryHigh=48M` and `MemoryMax=192M` around a budget of 16 MB PSS at rest (`data/athanor-shelld.service`, after `doc_bar.md`, section 5, item 17).
  - The bar's clock opens the toolkit's calendar in a popover (`forge/specs/athanor-bar/athanor-bar-1.0.0/src/ui/modules/clock.rs#open`).
  - `athanor-sulphur-client` binds `zcosmic_toplevel_info_v1` (`system/athanor-sulphur-client/src/windows.rs#watch_windows`), which reports each window's fullscreen and activated states. Spike P4 found that cosmic-comp 1.8 withholds privileged globals only from clients inside a Wayland security context; a session service on the main socket receives them all. *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it, #1941):* this holds for cosmic-comp alone: `athanor-sulphur` serves `athanor_toplevel_state_v1` in its place, whose version 1 has no fullscreen state (NC16). *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-22, #1941):* its version 2 has one (`doc_own_stack.md` decision 32), and `athanor-sulphur-client` binds it.

## 2. Decisions

**NC1. A second panel of the control center's program.** The notification center is a panel of `athanor-control-center` (CC2), beside the control center's own. The two share the process, the resident hidden window, Landlock, the opening rules of CC9 and the accessibility plumbing; at most one of the two is open.

- **Opening.** `os.athanor.ControlCenter1` gains `ToggleNotifications()`. The bar's notifications button, a click on the bar's clock and Super+N call it. Super+N is written once per user at the first start with the custom-binding writer CC9 adds for Super+C, and never again.
- **`Open`** (CC2, CC9) is true while either panel is open, so the bar keeps its popups hidden in both cases.
- **The bar loses its notification list and its calendar popover;** both now live in this panel (NC11, NC12).
- **Building the list inside the bar was rejected,** because it keeps the list under the bar's 64 MB and BR6's one popover, and **a combined column with the control center was rejected,** because it redraws the panel CC4 approved.

**NC2. `athanor-shelld` holds every fact; the panels only show.** The history, the per-application rules, the do-not-disturb state and the sound live in the daemon. The bar, the center and Settings read them and request changes through the private interface (NC8). Notifications therefore keep arriving, being filtered, sounding and being saved while a panel is closed or has crashed.

- **Rejected:** history and rules in the center's process, because the daemon needs the rules anyway to decide popup, sound and do not disturb, which would leave two copies to drift; a separate history daemon, because it adds a process, a unit and an interface for nothing the daemon cannot do.

**NC3. The history.**

- **Where.** `$XDG_STATE_HOME/athanor/shelld/notifications.json`, mode 0600, beneath the one state directory the daemon's Landlock policy lets it write, written to a temporary file and renamed. Writes are coalesced to at most one every 2 seconds, plus one when the daemon stops. "Clear all" and the clearing of a group write at once. *Amended on 2026-11-22 (maintainer decision, 2026-11-22), #1061:* a write grant whose path passes through a link in a directory that root alone does not write, such as a `~/.local` or `~/.local/state` that links into a dotfiles tree, is refused, and the refusal names the link and its target; following the link would let the grant be redirected to any directory the user can write. `athanor-shelld` then logs the refusal and exits, as `athanor-update-notify` does (`doc_update_trust.md`, UT11). Every other confined session service refuses such a grant in the same way. *Amended on 2026-11-25 (maintainer decision, 2026-11-25), #1490:* `/` itself counts as a directory root alone writes when it has no group or other write and is not the user's, recognised by its device and inode rather than its owner. Every sandboxed unit of the user's manager runs in a user namespace that maps the user's uid alone, where root's directories read as the overflow id; whoever owns `/` already decides every path, so following `/home`, a link to `var/home`, there moves a grant nowhere. Every other link keeps the rule. *Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):* the daemon's Landlock policy grants every access beneath two directories: `$XDG_STATE_HOME/athanor/shelld` (this section) and `$XDG_CONFIG_HOME/athanor/notifications` (NC5). Each is held as `athanor_unit::dirs::owned_dir` checks it, so the link rule above holds for both. Reads stay beneath `/usr` and `/etc`. The unit adds `ConfigurationDirectory=athanor/notifications` and `UMask=0077`, so that every file the daemon writes in either directory is mode 0600; it writes each through a temporary file and a rename (NC5, NC6), so a `do-not-disturb` that today's daemon left at mode 0644 becomes 0600 at its first write. This amendment makes nothing else writable; the seed of `doc_languages.md` LN9, which writes the preference store's `keyboard.toml`, brings a grant of its own with its step. *Amended on 2026-12-20 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-19, #1828):* that step is made: the daemon's Landlock policy also grants every access beneath the preference store's keyboard directory, `$XDG_CONFIG_HOME/athanor/sulphur/keyboard` (ADR-0150 point 2), which the unit's `ConfigurationDirectory=` makes; a link to the store's root in a dotfiles tree is resolved first, and the keyboard's directory beneath it must be a directory of the user's own, never root's, and never a link, held as `athanor_unit::dirs::own_dir` checks it. No other file of the store is writable, `bindings.toml` included (TM3). The seed is optional: a store the daemon cannot use so, such as a dangling link, a `keyboard` that is a file or a link, another user's directory or a read-only home, leaves the seed out with one warning, both of its grants included, and the daemon confines and serves without it. *Amended on 2026-12-20 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-20, #1828; the grant narrowed to reading and listing by the audit of that pull request):* the policy also lets the daemon read files and list directories beneath the store's root, `$XDG_CONFIG_HOME/athanor/sulphur`, where the seed reads the import's record, `import.toml`, which a write grant on the keyboard's directory alone does not reach, and nothing else there: no file there is run, and nothing is written, made, renamed or removed. The grant is held as `athanor_unit::dirs::owned_dir` checks the root. Once the retired settings daemon leaves (#1600), the fallback session gets no layout seeded from localed, and starts on the default layout, until #1602 retires that session: accepted by the maintainer on 2026-12-20.
- **What is kept.** Every notification except those with the `transient` hint, which a non-zero integer sets as well as a true boolean *(amended on 2026-12-22, proposed, to be approved by the maintainer with the pull request that records it, #1941)*. Each entry has:
  - its id;
  - its application identity (NC4);
  - its summary and body as received;
  - its actions;
  - its urgency;
  - its time;
  - its read state;
  - the unique bus name of its sender.

  An `image-data` image is never written; after a restart the row shows the application's icon. An `image-path` is kept only when it is an icon name. A reply typed by the user (NC9) is never kept.

- **How long.** Seven days and at most 500 entries by default; the oldest leaves first. The user chooses one day, seven days, thirty days or until cleared in Settings. The limit of 500 always holds.
- **Across a reboot.** The file is read whatever the boot, which replaces ST5's same-boot rule (section 4). New ids continue above the highest restored one. An action reaches its sender only while that sender's bus name is connected. After a restart the sender's name has gone, so the row shows its actions as unavailable, and a click on the row opens the application through its desktop entry when its identity was proven (NC4).
- **Failures.**
  - A file that does not parse is renamed `notifications.json.corrupt`, replacing any earlier one, and the daemon starts empty with one journal line at warning.
  - A failed write keeps the history in memory and retries at the next write, with one journal line until a write succeeds.
- **The file's format.** *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-22, #1941):*
  - The file is `{"version":1,"entries":[…]}`, oldest entry first. At most 8 MiB of it are read, which 500 entries of the largest content stay below. A file that is larger, that holds another version, more than 500 entries or more than 8 actions in one, or that is a link or not a regular file is handled as one that does not parse; the entries and the actions are counted while they are read, so that a crafted file cannot take the daemon past its memory limit at each start. A daemon rolled back past a change of version therefore starts empty, once.
- **What an entry holds.** *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it, #1941):*
  - The summary, the body and the labels are kept as the daemon holds them, cleaned and bounded, not as the bytes received. Reading the file cleans and bounds them again, and drops an entry whose id or application identity is none the daemon gives.
  - An entry of an unproven sender also keeps the name the sender declared, which NC4 shows with it.
  - A notification of an application whose rule is `allowed=false` is not kept (NC5). Those kept before the application was muted stay until the retention drops them *(maintainer decision, 2026-12-22)*.
  - A replaced notification is kept once, as its newest form. A transient one that replaces a kept one removes it.
  - A temporary file that a killed writer of the history left is removed at the next start, so that no notification stays on disk outside the retention.
  - A shorter retention applies at once. While nothing arrives, an entry leaves the file at most an hour after its time.

**NC4. Who sent it.** `athanor-shelld` takes the sender's application identity from its cgroup, which the sender cannot forge:

- the unit or scope name defined by systemd's desktop-environment convention, `app-[<launcher>-]<application id>[@<random>].service` or `app-[<launcher>-]<application id>-<random>.scope`;
- Flatpak's `app-flatpak-<application id>-<number>.scope`;
- Athanor's own session services, a fixed list of units each with its own executable: today only `athanor-sessiond.service` running the `athanor-sessiond` its package installs under `/usr` (`doc_session_daemons.md` SD14). Unit and executable are both checked, the identity rule of LP13 and ADR-0041; a unit name alone, or a pattern such as `athanor-*`, would admit any `systemd-run --user --unit=athanor-x notify-send`. A new member is an amendment of this section. These services form one group, "System", so a notice such as the battery's (NC13) is told apart from an application that calls itself "System" in `app_name`. A process running as the user outside confinement can still stop the unit and impersonate it; it is the user (`doc_threat_model.md` TM1), as LP13 says of the agent.

The `desktop-entry` hint and `app_name` are declared by the sender and may lie. A notification whose identity is proven is grouped, iconed and ruled by that identity. A notification without a proven identity goes to the group "Other applications", named by its `app_name` as plain text, and follows the shared rule of that group. A rule that grants a privilege (`bypass_dnd`) never applies to it.

*Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):* the identity is the unit systemd names for the sender's pidfd, checked by steps 1, 2, 3 and 5 of `athanor_unit::bus_caller::admit` and never read under `/proc`: the bus's `GetConnectionCredentials` give the user's uid and a pidfd; the owner of `org.freedesktop.systemd1` is a user manager that the system manager places in `user@<uid>.service`; that manager, asked by its unique name through `GetUnitByPIDFD`, names the unit of the sender's pidfd; and after those reads both pidfds still refer to running processes. Step 4, which matches one service of the image, does not apply: an application's unit is none. An answer from a manager that is not vouched for proves nothing, since `bypass_dnd` is a privilege. The lookup is bounded at 2 s, and a timeout or any error leaves the identity unproven for that notification and never fails `Notify`. An answer, proven or not, is kept for the sender's unique bus name until that name leaves the bus; a timeout or an error is not kept, so the next notification from that name asks again. A unit name whose application id falls outside the rule of NC5 leaves the sender unproven. "Which the sender cannot forge" holds for a confined sender only, that is a Flatpak application within the limits of `doc_threat_model.md` TM4, and an application of the broker's `confined` class once `doc_session_daemons.md` SD8 and SD9 are built: an unconfined process of the user can run `systemd-run --user --scope --unit=app-<id>-1.scope` and be proven as `<id>`. That process is the user (`doc_threat_model.md` TM1), as this section already says of the group "System".

**NC5. Per-application rules.** One file per application, `$XDG_CONFIG_HOME/athanor/notifications/apps/<application id>.conf`, plus `$XDG_CONFIG_HOME/athanor/notifications/other.conf` for the shared group (applications without a proven identity) and `system.conf` for the group "System" (NC4), so that an application whose id is `other` or `system` cannot take their place. In `Rules(app)` and `SetRule(app, …)` (NC8) the two groups are `:other` and `:system`, values no desktop-entry id can take. The files are in the `key=value` lines of `dnd.rs`'s file, so no new format. *Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):* `dnd.rs`'s file holds no `key=value` lines; it is present when the switch is on. The files of this section are UTF-8 text of one `key=value` per line, with `#` comments and blank lines skipped, at most 16 KiB each; a larger file is ignored whole with one journal line at warning. The daemon, their one writer, replaces a file whole through a temporary file and a rename, keeps every line whose key it does not know, and never writes a file past 16 KiB: a change that would is refused with `IOError`, and nothing is written. It removes a rule file only when every key it knows holds its default and no other line remains. An application id is the desktop entry's id without its `.desktop` suffix, as NC4 takes it from a unit name, such as `org.example.App`. One that names a file is 1 to 200 bytes of ASCII letters, digits, `.`, `_` and `-`, not beginning with `.` or `-`, so that the file name and the writer's temporary name beside it fit within the 255 bytes of `NAME_MAX`; any other is `InvalidArgs` at the interface, and a sender whose unit gives such an id is unproven (NC4). `retention` is `1`, `7` or `30` days or `cleared`, `7` by default. A timeout given in seconds, in `timeout`, `timeout_low` or `timeout_normal`, is 1 to 120 seconds. The schedule and triggers of NC6 are `dnd_schedule`, `dnd_from`, `dnd_to`, `dnd_days`, `dnd_fullscreen` and `dnd_screen_sharing`. The directory is read-only for confined applications, a Flatpak application's within the limits of `doc_threat_model.md` TM4, and for Settings' unit (`doc_threat_model.md` TM3, `doc_session_daemons.md` SD8), so the daemon stays the files' one writer and `bypass_dnd` a privilege no application grants itself; Settings changes them only through `SetRule` and `SetSetting` (NC8, `doc_settings.md` SE17), and an unconfined process of the user can still write them, being the user (`doc_threat_model.md` TM1).

| Key           | Values                                           | Default |
| ------------- | ------------------------------------------------ | ------- |
| `allowed`     | `true`, `false`                                  | `true`  |
| `popups`      | `true` (shown and listed), `false` (listed only) | `true`  |
| `bypass_dnd`  | `true`, `false`                                  | `false` |
| `lock_screen` | `all`, `name` (application name only), `none`    | `none`  |
| `sound`       | `true`, `false`                                  | `true`  |
| `timeout`     | seconds, or `app` (the application's own)        | `app`   |

- **Global settings** live in `$XDG_CONFIG_HOME/athanor/notifications/notifications.conf`, in the same format:
  - `retention`: NC3;
  - `sound`: the global switch;
  - `popup_corner`: one of four corners, `bar` by default;
  - `private_popups`: popups show only the application's name;
  - `timeout_low` and `timeout_normal`: by urgency, 5 s by default;
  - the schedule and triggers of NC6.
- **Malformed files.** An unknown key is ignored with a journal line at warning. A value that does not parse takes that key's default. The other keys still apply.
- **`lock_screen`** is stored and served here, and the session lock applies it (`doc_lock_and_prompts.md` LP7): `none` counts the notification in a single line without name or icon; `name` and `all` show more only for applications the user set. The default `none` is ADR-0003, D4.
- **Writers.** The daemon writes these files when an admitted client asks (NC8): the center's "Mute this application", and Settings' Notifications page (`doc_settings.md` SE17). The daemon re-reads a file that changes on disk.

**NC6. Do not disturb.** The state CC7 introduced, `{ on, until, schedule }`, is completed here. Do not disturb is in effect when any of these holds, and the daemon publishes the state together with its reason:

1. **manual:** the switch, until `until` when one is set (one hour, until 08:00, CC7);
2. **schedule:** a daily window in local time, which may cross midnight, on the chosen days of the week (every day by default);
3. **fullscreen:** a window that is fullscreen and activated on any output, observed by the bar, which already holds `athanor-sulphur-client`, and reported to the daemon through `ReportFullscreen` (NC8); the headless daemon does not link that client, which connects through a `gdk::Display` (SH4). While no bar is connected the trigger is unavailable;
4. **screen sharing:** a capture session open in the portal backend, that is a non-empty `CaptureSessions` property of `os.athanor.Portal1`, which admits `athanor-shelld.service` to read it (`doc_portal.md` PT10).

Rules of the state:

- **Each trigger can be turned off** in Settings.
- **A trigger the session cannot observe is published as unavailable,** with one journal line, and Settings shows it so. This covers fullscreen when cosmic-comp withholds the protocol or no bar is connected, and screen sharing while the portal backend is absent or does not answer. It never appears active while doing nothing. *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-22, #1941):* a bar whose compositor does not tell it which windows are fullscreen, `athanor-sulphur` at version 1 of `athanor_toplevel_state_v1` included, reports that it cannot observe the state, `ReportFullscreen(false, false)`, and the trigger is published as `not-reported`; `no-bar` is kept for a session whose bar has not reported.
- **A manual action wins until the next automatic change.** A manual "on", with or without `until`, holds until `until` or until the switch is turned off; automatic changes do not end it, or a fullscreen video ending would cancel "one hour". A manual "off" while an automatic source is active holds until the set of active automatic sources changes. Turned off at 23:00 inside a 22:00–07:00 window, do not disturb stays off until 07:00. Turned off during a fullscreen video, it stays off until the video ends.
- **The end of do not disturb** shows one summary popup, "N notifications while do not disturb was on", which opens the center with `Show("notifications")` (NC12, F-notif-19). It never replays the missed popups.
- **The clock.**
  - The state is evaluated again when the wall clock is set: a `timerfd` with `TFD_TIMER_CANCEL_ON_SET`.
  - It is evaluated again on resume from suspend: logind's `PrepareForSleep(false)`.
  - It is evaluated again when the time zone changes: timedated's `Timezone` property.
  - So `until` and the window hold across a journey or a night with the lid closed.
- **Keys and state on disk.** *Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):*
  - **The schedule and the triggers,** in `notifications.conf` (NC5): `dnd_schedule`, `true` or `false`, `false` by default; `dnd_from` and `dnd_to`, `HH:MM` in local time, 22:00 and 07:00 by default, never equal; `dnd_days`, a comma-separated list of `mon`, `tue`, `wed`, `thu`, `fri`, `sat` and `sun` in any order, all seven by default and never empty, a window belonging to the day on which it starts; `dnd_fullscreen` and `dnd_screen_sharing`, `true` or `false`, `true` by default. Screen sharing is published as unavailable, for the reason `no-portal`, until step 4 of NC16.
  - **`until`** is a time in UTC seconds, at most 25 hours ahead, so that CC7's "until 08:00" fits on the day a change from summer time adds an hour; a later one is `InvalidArgs` (NC8).
  - **The manual state** lives in the state directory of NC3 and is on-disk state that CC7 migrates. The file `do-not-disturb` holding `on` is manual on with no end, as today's file is read. Holding `until=<UTC seconds>`, it is manual on until then; today's daemon reads it as plain on after a rollback, an accepted degradation. The daemon removes the file when its `until` passes, and at start when it has already passed, so that a rollback never finds an expired `until` to read as on. A file holding anything else, an `until` that does not parse, or one more than 25 hours ahead when the file is read at start (a clock set back, a hand edit), is read as manual on with no end, as today's daemon reads it, with one journal line at warning. The bound applies to that read only: a clock set back while the daemon runs leaves the stored `until` as it is. The daemon writes the file through a temporary file and a rename.
  - **A manual off held against active automatic sources** is the separate file `do-not-disturb-held-off`, which lists those sources: today's daemon reads any file named `do-not-disturb` as on, so a held off never turns into on after a rollback. Until the bar's first `ReportFullscreen` after a start, the fullscreen source counts as unchanged, so a held off that lists `fullscreen` does not end only because the bar has not reported yet. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it, #1941):* the same holds from when a bar leaves the bus, or another takes its place, until the next bar's first `ReportFullscreen`, so a bar that restarts during a fullscreen video does not turn do not disturb on again. *Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):* the file holds one line per source, `<source>` or `<source> until=<UTC seconds>`, where the source is `schedule`, `fullscreen` or `screen-sharing`. The daemon writes `until` on the schedule's line alone: the end of the window the off was held in. The hold ends then, even when another window is active by the time the state is evaluated again, after a restart or a long suspend, so that a held off never reaches into the next window. A line without `until`, the form written before this amendment, is read as a source held with no end of its own. A line that does not parse is skipped with one journal line at warning. A change of `dnd_from`, `dnd_to` or `dnd_days` that leaves the schedule active leaves the set of active sources unchanged, so the hold stays, and its end is computed again from the new schedule and written to the file; one that ends the window changes the set and ends the hold.
  - **Equal times.** *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it, #1941):* `SetSetting` refuses with `InvalidArgs` a `dnd_from` equal to `dnd_to`, or the reverse, and writes nothing.

**NC7. Sound.** `athanor-shelld` plays the sound; it is on for every application by default and can be turned off per application (NC5) and globally.

- **Theme names, no files.** Names resolve through the freedesktop Sound Theme specification: `message-new-instant` for normal and low urgency, `dialog-warning` for critical. A `sound-name` hint is honoured when the theme resolves it. A `sound-file` hint is ignored, so a sandboxed application cannot make the daemon open a file of its choosing. `suppress-sound` is honoured.
- **Do not disturb** silences every sound except those of critical notifications and of proven applications with `bypass_dnd`. A critical notification still respects its application's `sound=false`.
- **Playback** goes to PipeWire as the user. How it plays is spike N1 (section 5). A failed playback is logged once and never delays the notification.
- **Capability.** The daemon advertises `sound` (NC9).

**NC8. The private interface grows.** `os.athanor.Notifications1` keeps BR1's admission by unit and its unicast signals, and admits per method:

| Methods                                                                        | `athanor-bar` |     `athanor-control-center`      |  `athanor-lock`   | Settings |
| ------------------------------------------------------------------------------ | :-----------: | :-------------------------------: | :---------------: | :------: |
| `List`, `Close`, `InvokeAction`, `Reply`, `MarkRead`                           |      yes      |                yes                |   `List` only     |    no    |
| `ClearAll`, `ClearGroup`, `History`                                            |      no       |                yes                |        no         |    no    |
| `DoNotDisturb`, `SetDoNotDisturb`, `SetDoNotDisturbUntil`                      |      yes      |                yes                |        no         |   yes    |
| `ReportFullscreen(b available, b active)`                                      |      yes      |                no                 |        no         |    no    |
| `Rules(app)`, `SetRule(app, key, value)`, `Settings`, `SetSetting(key, value)` |      no       | yes (`allowed` and `popups` only) | `Rules(app)` only |   yes    |

- **Signals.** `added`, `replaced`, `closed`, `read`, `DoNotDisturbChanged(on, reason, until)` and `RulesChanged(app)` go to each admitted unit connected; `athanor-lock` receives only `added`, `closed` and `RulesChanged` (`doc_lock_and_prompts.md` LP7). `ReportFullscreen` is a method, admitted for `athanor-bar` only: the bar reports whether it can observe the fullscreen state and whether a window is fullscreen and activated.
- **`List` and `History`.** `List` returns the unread notifications (the bar's popups and its count); `History` returns all of them.
- **Settings** is the unit `athanor-settings.service` (`doc_settings.md` SE4), and its Notifications page is SE17. *Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17):* behind the filtered bus of `doc_session_daemons.md` SD9 the bus sees the proxy, not Settings' unit, so this admission of a confined Settings by unit is owed with SD8 and SD9 (`doc_session_daemons.md` SD24).

*Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):* the signatures are these. The values of `Settings`, `SetSetting`, `Rules` and `SetRule` are strings, the values the files of NC5 hold.

| Method or signal | Signature | Semantics |
|---|---|---|
| `DoNotDisturb` | `()`, returning `(b on, s reason, t until, a{ss} unavailable)` | `reason` is empty, `manual`, `schedule`, `fullscreen` or `screen-sharing`; when several hold, the first in that order. `until` is UTC seconds, 0 for none. `unavailable` maps a trigger to the reason it is unavailable, `fullscreen` to `no-bar` or `not-reported` and `screen-sharing` to `no-portal`, which Settings translates. |
| `DoNotDisturbChanged` | signal `(b on, s reason, t until, a{ss} unavailable)` | The body of `DoNotDisturb`; the fourth argument is added to the three named above. |
| `SetDoNotDisturb` | `(b on)` | Manual on with no end, or manual off. `IOError` when the state cannot be kept. |
| `SetDoNotDisturbUntil` | `(t until)` | Manual on until that time. A time already past, or more than 25 hours ahead (NC6), is `InvalidArgs`. |
| `Settings` | `()`, returning `a{ss}` | Every global key the daemon applies, with its effective value. |
| `SetSetting` | `(s key, s value)` | Validated as the file is read. An unknown key or a bad value is `InvalidArgs`, and nothing is written; a key stored but not yet applied is `NotSupported`; a failed write is `IOError`, and the state in memory does not change. |
| `Rules` | `(s app)`, returning `a{ss}` | `app` is an application id, `:other` or `:system` (NC5). |
| `SetRule` | `(s app, s key, s value)` | As `SetSetting`; then `RulesChanged(s app)`. `bypass_dnd` for `:other` is `InvalidArgs`, since NC4 never applies it to that group. |
| `ReportFullscreen` | `(b available, b active)` | `athanor-bar` only, as above. |

This narrows the signals above, which went to each admitted unit connected: a unit's signals go to the unique name of its last admitted call, one name per unit, and a unit that has made no call receives none. After a restart of the daemon no unit has a destination until its next admitted call, so a client calls again when the daemon's name returns: the bar lists (`doc_bar.md` BR1), and Settings reads `DoNotDisturb`, `Settings` and the rules it shows. Settings receives only `DoNotDisturbChanged` and `RulesChanged`, never a notification's content. `Settings` and `Rules(app)` return only the keys the daemon applies; `SetSetting` and `SetRule` refuse a key it does not yet apply with `NotSupported`, so Settings shows no control that does nothing: `sound`, `popup_corner` and `private_popups` apply from step 3 of NC16, `retention` with the history (NC3), and `lock_screen` once the session lock reads `Rules`. Every other unit, and a call with no sender, is refused with `AccessDenied`. `athanor-bar` and Settings are admitted with #1941; the control center with its panel (#1189) and `athanor-lock` with its client (`doc_lock_and_prompts.md` LP7).

*Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-22, #1941):* `History`, `ClearAll`, `ClearGroup` and `MarkRead`, with the signal `read`, arrive with #1189, whose panel is their first caller, and `Reply` with step 3 of NC16. Of the units #1941 admits, none may call `History`, `ClearAll` or `ClearGroup`, and the bar, which may call `MarkRead` and `Reply`, has no use for them yet, so until then the daemon serves none of the five. The history is written and pruned meanwhile, and no unit reads it. The daemon serves one method more, `Silenced()`, returning `au`, to `athanor-bar` only: the ids of the held notifications whose popup do not disturb ends, none while it is off. The bar asks it when do not disturb turns on, because the bar pauses its popups' time and `List` gives no time left both to a popup do not disturb ends and to one whose time ran out.

**NC9. The public interface.**

- **Capabilities.** `athanor-shelld` advertises, in addition, `body-markup`, `body-hyperlinks` (NC10), `sound` (NC7) and `inline-reply`.
- **Progress.** The integer hint `value`, from 0 to 100, draws a progress bar in the popup and the row. A notification replaced with a new `value` updates in place, without a new popup or sound.
- **Inline reply** follows KDE's extension, which applications such as messaging clients already speak:
  - the capability `inline-reply`;
  - the action key `inline-reply`;
  - the optional hint `x-kde-reply-placeholder-text`;
  - the signal `NotificationReplied(id, text)` to the sender.

  The exact names are checked against plasma-workspace in the plan (section 5, N2). The text goes to the sender and nowhere else.

- **Job notifications** with pause and cancel (KDE's `JobView`) are excluded (section 3).

**NC10. Markup, safely.** The body is still untrusted input: control and bidirectional characters are stripped and its length is bounded, as BR4 states. What changes is markup:

- **Allowed tags.** The daemon parses the body and keeps only `<b>`, `<i>`, `<u>` and `<a href>`. Every other tag and every entity it does not know becomes literal text. The panels then build the Pango markup themselves from that parsed form, escaping all text, so the sender's string never reaches Pango as markup.
- **Links.** `href` is kept only for `https:`, `http:` and `mailto:` URIs; any other link keeps its text and loses its target. A link shows its address when hovered or focused, and opens only on an explicit click or Enter, through GTK's `UriLauncher`.
- **Images** inside the body (`<img>`) are dropped.

**NC11. The panel.**

- **Placement.**
  - Anchored at the bar's end edge, by the notifications button and the clock (start edge under right-to-left text), on the focused output, under the bar or above it when the bar is at the bottom.
  - 400 logical pixels wide, at most 80% of the output's height, scrolling.
  - It closes on an outside click, Escape and loss of focus (CC9).
- **Header.**
  - The do-not-disturb switch, with its state in words ("On until 07:00 · schedule").
  - A menu with one hour, until 08:00 and edit the schedule (to Settings).
  - "Clear all".
- **The list.**
  - Groups by application identity (NC4), the most recent group first.
  - A group with more than three rows collapses behind its count.
  - The group's menu holds "Mute this application", which writes `allowed=false` after a confirmation, "Show in the list only", which writes `popups=false`, and "Notification settings" (to Settings).
- **A row** carries:
  - its icon or image, summary and relative time;
  - the body in two lines, which expands;
  - a close button;
  - up to three action buttons and "More";
  - the reply field when the sender declared `inline-reply`;
  - a progress bar when it carries `value`.

  A click on the row invokes the `default` action. On a touch screen a horizontal swipe closes the row.

- **The calendar.** Below the list, a month calendar with today marked, previous and next month, and the first day of the week from the locale. Week numbers are off until the user turns them on. It shows no events.
- **States.**
  - With no notifications the list shows "No notifications".
  - With `athanor-shelld` absent the panel shows "Notifications unavailable" instead of a stale list, and reloads when the daemon returns (CC3).
- **Read state.** A notification becomes read when its row is shown in the open panel, or when its popup is clicked or one of its actions is used. The bar's button counts the unread notifications (F-bar-08).
- **Keyboard and screen reader** (ST7).
  - Tab and the arrow keys move between groups and rows. Enter invokes the default action, Delete closes the row, Escape closes the panel.
  - On opening, the panel is announced with its unread count ("Notification center, 3 unread").
  - A critical notification is announced at assertive priority (`doc_accessibility.md` AX6) by the bar's popup that shows it (`doc_bar.md` BR4), whether the panel is open or not.
  - Each row's accessible name joins application, summary, body and time.
- **Right-to-left** text mirrors the panel, as the bar.

**NC12. What the bar keeps and gains.** The bar keeps drawing the popups (BR4).

- **Popup placement.**
  - At the corner of `popup_corner`.
  - On the overlay layer, above fullscreen windows, when the fullscreen trigger is off (F-notif-07).
- **Popup content.**
  - With `private_popups` on, a popup shows only the application's name and icon.
  - Popups gain markup, progress and a "Reply" button.
- **Reply from a popup.** The popup surface still never takes the keyboard focus (BR4), so "Reply" opens the center with that row's reply field focused, through CC2's `Show(page)` with the page id `notifications:<id>`; `ToggleNotifications()` cannot open the center on a row without closing an open one. The summary popup (NC6) uses `Show("notifications")`.
- **Rate limit.** An application that sends more than 20 notifications in 10 seconds loses popups and sound until it slows down. Its notifications still enter the history, with one journal line.
- **The bar no longer** shows its notification list popover or its calendar popover (NC1).

**NC13. Low battery** belongs to `athanor-sessiond` (`doc_session_daemons.md` SD14), by the maintainer's decision of 2026-10-09 (ADR-0100): one process watches UPower, not two. Its Low and Critical notices carry the action this section held in revision 1, which opens the control center's battery page. `athanor-shelld` only shows them, in the group "System" (NC4).

**NC14. Limits.**

- **Memory.** `athanor-shelld` stays within its budget of 16 MB PSS at rest with a full history of 500 entries. The center counts within the control center's 64 MB (CC2, `doc_control_center.md`, section 4, item 5). The first measurement on the reference machine confirms or corrects these; a miss returns to the maintainer.
- **Size bounds.** BR4's bounds on strings and images stand. The history file is at most 500 entries of bounded fields, and never carries images.

**NC15. Tests.**

- **Without a display, in `athanor-shelld`.**
  - The decision table: identity proven or not, `allowed`, `transient`, each do-not-disturb source, critical, `bypass_dnd`, sound, timeout.
  - The window across midnight and the chosen days; the manual action winning until the next change; a set clock, a resume and a time-zone change.
  - The history's write, read back after a restart, coalescing, retention by age and by count, the corrupt file, a failed write.
  - The reply never written; the markup and link filter; the rate limit; the group "System" (`athanor-sessiond.service` running its own executable is proven; the same unit running another executable, and `systemd-run --user --unit=athanor-x notify-send`, are not).
- **On a private `dbus-daemon`,** as the daemon's tests do today:
  - the admission table of NC8, method by method;
  - signals reaching only admitted units;
  - `NotificationReplied` and `ActionInvoked` reaching the sender;
  - the history surviving a restart of the daemon.
- **Surface cases.** SH13's matrix of 12 cases for each of four scenes: the panel with a full list, the panel empty, the panel with the daemon absent, the popups with markup, progress and reply.
- **End to end in the dev VM, run on every update of cosmic-comp:** *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #1602):* run on every update of `athanor-sulphur`, the compositor of the session.
  - `notify-send` produces a row;
  - a fullscreen window turns do not disturb on with the reason `fullscreen`;
  - Super+N opens the panel;
  - Orca's accessible tree carries the row names of NC11.
- **On the reference laptop:** every build is installed with the bench's deploy script and judged by the maintainer. The 24-hour soak of ST5 includes bursts of notifications.

**NC16. Construction.** Each step merges on its own; the panel stays disabled by default until the last, as CC14.

1. **The daemon, with no visible change:**
   - identity (NC4);
   - history (NC3);
   - rules (NC5);
   - the do-not-disturb state with the schedule and the fullscreen trigger (NC6);
   - the interface (NC8).

   *Amended on 2026-12-17 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-17, #1941):* this step is #1941, built in pull requests that follow the one recording this amendment, in this order: first the daemon's core, with no new caller (the identity of NC4, the files of NC5, the do-not-disturb state and its files of NC6, and the configuration directory of NC3); then the admission of Settings and the interface of NC8; then, in parallel, the history (NC3) and the bar's report of the fullscreen state (NC6), each its own pull request. Until step 2, `List` and the bar's form of a notification do not change: they hold the entries received since the daemon last started, at most 100. The entries restored from the history at a start, after a reboot or after a restart of the daemon in the same boot, are reached only through `History`, and so by no admitted unit before step 2: the bar's list cannot show actions as unavailable. The summary popup at the end of do not disturb (NC6) needs `Show("notifications")` and comes with step 2 (#1189).

   *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-22, #1941):* after the daemon's core, what is left of this step is two pull requests in place of one for each part: the first holds the interface of NC8 with the admission of Settings, the history (NC3) and the bar following `DoNotDisturbChanged`; the second is Settings' Notifications page (#1615, `doc_settings.md` SE17).

   *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it, #1941):* the daemon serves `ReportFullscreen`, and the bar does not call it yet: `athanor-sulphur` does not tell its clients that a window is fullscreen, so the report is still owed, and the fullscreen trigger stays published as unavailable, `no-bar`, and silences nothing until then. *Amended on 2026-12-22 (proposed, to be approved by the maintainer with the pull request that records it; maintainer decision, 2026-12-22, #1941):* the report is no longer owed: `athanor-sulphur` sends the fullscreen state in version 2 of `athanor_toplevel_state_v1` (`doc_own_stack.md` decision 32), and the bar calls `ReportFullscreen` after `List`, at each change of the answer, and again when the daemon returns to the bus. It waits for one call to end before it makes the next, since the daemon admits each call on its own and could apply two in either order. A call that is refused or times out is made again after two seconds, with the answer of then; one that timed out has ended for the bar alone, so a daemon that applies it after the next call holds the older answer until the next report; from the fifth failure in a row it is made again every minute instead, and the bar never gives it up, since the daemon may still hold the silence of a window that has closed.
2. **The panel:**
   - the center replacing the bar's list and calendar popovers;
   - Super+N, the clock and the button;
   - the read state and the bar's unread count.
3. **The richer notification:** markup and links (NC10), progress and inline reply (NC9), sound (NC7, after spike N1), the popup corner, private popups and the rate limit (NC12).
4. **Screen sharing,** reading `CaptureSessions` (`doc_portal.md` PT10) once step 5 of `doc_portal.md` ships it.
5. **The gate of the standard:** measurement, scenarios, accessibility and languages, the aesthetic signature. Only then is the panel enabled.

## 3. The register

Classified by the maintainer on 2026-10-04.

- **`have` once this document is built:**
  - 01 to 04, 06, 08, 10, 11, 13 to 15 and 25: today, unchanged or extended;
  - 05 (popup corner), 07 (above fullscreen), 09 (inline reply), 12 (clear a group), 16 (durations), 17 (schedule, fullscreen, screen sharing), 19 (summary);
  - 20 (per-application settings, with Settings), 21 (per-urgency timeout), 23 (sound), 24 (markup), 28 (mute and swipe), 29 (keyboard navigation), 30 (private popups), 31 (Super+N), 33 (month calendar, moved into the panel), 34 (week numbers), 43 (low battery, from `athanor-sessiond`, `doc_session_daemons.md` SD14);
  - F-bar-08 (the unread count).
- **`excluded`, with the reason written into the register:**

| Entry | Reason                                                                                                                                  |
| ----- | --------------------------------------------------------------------------------------------------------------------------------------- |
| 18    | Focus modes with allowed people need a contacts source Athanor does not have; `bypass_dnd` per application covers the part that matters |
| 22    | Rules and filters on notification text cost much for little                                                                             |
| 26    | Pause and cancel need KDE's job interface, which few applications outside KDE speak; the progress bar of NC9 remains                    |
| 27    | Thumbnails and dragging files from a notification would give the panel access to the user's files                                       |
| 32    | AI summaries of notifications                                                                                                           |
| 35–38 | Calendar events, accounts and reminders need a calendar service; the maintainer chose a calendar without events                         |
| 39    | World clocks                                                                                                                            |
| 40    | Weather needs the network and the location, a service of its own                                                                        |
| 41–42 | A widget board, to-do list, timers and focus sessions                                                                                   |
| 44    | The clipboard history belongs to the control center (CC10)                                                                              |

## 4. Changes to other documents

Applied by revision 2, in the same change.

- **`shell-features.md`:** the statuses and exclusions of section 3, with their reasons and date.
- **`doc_bar.md`:**
  - BR1: `athanor-shelld` holds the history, the rules and the sound (NC2), and admits per method as NC8.
  - BR3: the clock no longer opens a calendar; a click opens the center.
  - BR4:
    - the capabilities of NC9;
    - "plain text only, never markup" replaced by the filter of NC10;
    - the list moves into the center;
    - the history of NC3 replaces the list of 100;
    - do not disturb is NC6;
    - the popups follow NC12;
    - the popup of a critical notification is announced at assertive priority (NC11, AX6).
- **`doc_shell_standard.md`, ST5,** "What `athanor-shelld` keeps across a crash": the file is NC3's history, under `$XDG_STATE_HOME/athanor/shelld/`. It is read whatever the boot, and a file that does not parse is renamed rather than removed.
- **`doc_control_center.md`:**
  - CC2: the program has two panels; `os.athanor.ControlCenter1` gains `ToggleNotifications()` and the property `Open`, and `Show(page)` also accepts `notifications` (the notification panel) and `notifications:<id>` (that row, its reply field focused).
  - CC5: each page has an id for `Show(page)`, its name in lower case: `network`, `bluetooth`, `audio`, `display`, `battery`, `devices`, `system`.
  - CC7: the schedule and triggers are NC6.
  - CC9: `Open` covers both panels, and Super+N is written as Super+C is, by the same login oneshot.
- **`doc_session_daemons.md`, SD14:** the Low and Critical notices gain the action of revision 1's NC13 (ADR-0100).
- **`doc_settings.md`, SE17:** the application list also holds the group "System" (NC4), and the two groups are `:other` and `:system` in `Rules` and `SetRule` (NC5).

## 5. Open doubts

1. **N1. Sound playback.** Three candidates, chosen by a spike before step 3 of NC16 against the 16 MB budget and the rule of no new long-lived process:
   - libcanberra through its PulseAudio backend on PipeWire;
   - `pw-play` from `pipewire-utils`, one short process per sound;
   - a small decoder in the daemon writing to a PipeWire stream.
2. **N2. Inline reply names.** The capability, action key, hint and signal of NC9 are taken from KDE's implementation. The plan reads plasma-workspace's source and records the exact names before step 3.
3. **N3. The screen-sharing signal.** Settled by `doc_portal.md` PT10: `CaptureSessions`, readable by `athanor-shelld.service`. Until step 5 of `doc_portal.md` ships it, the trigger is published as unavailable (NC6).
4. **N4. Memory.** The budgets of NC14 hold a history five times today's list. If the measurement exceeds them, the maintainer chooses between a smaller default limit and a larger budget.
5. **N5. Application identity.** The unit and scope names of NC4 are the conventions of systemd and Flatpak. The plan confirms them on the image for applications started by the launcher, the dock, XDG autostart and Flatpak, and lists those that end in "Other applications".
6. **N6. Popups above fullscreen.** That cosmic-comp 1.8 draws a layer-shell surface of the overlay layer above a fullscreen window is checked in the dev VM before step 3. If it does not, F-notif-07 returns to the maintainer. *Amended on 2026-12-23 (proposed, to be approved by the maintainer with the pull request that records it; #1602):* the compositor to check is `athanor-sulphur`.

## 6. Acceptance

On a fresh install in the dev VM and on the reference laptop:

1. The bar's button, a click on the clock and Super+N open the center, and its first complete frame arrives within 100 ms of the input at the 95th percentile (ST5).
2. A notification received before a reboot is in the center after it, with its actions shown as unavailable. One older than the retention period is not. One sent with `transient` never is.
3. `notifications.json` has mode 0600, holds no image and no reply text, and is emptied on disk by "Clear all".
4. A process outside the units of NC8 is refused by `os.athanor.Notifications1`; the bar is refused `SetRule` and `ClearAll`, and `athanor-lock` everything but `List` and `Rules(app)`.
5. A notification from a process with no application unit, carrying another application's `desktop-entry`, lands in "Other applications" and does not pass do not disturb even when that application has `bypass_dnd=true`.
6. With a schedule of 22:00–07:00, do not disturb turns on at 22:00 and off at 07:00, also across a suspend over 07:00, and at 07:00 one summary popup appears. On another night, turned off by hand at 23:00, it stays off until 07:00.
7. A fullscreen video turns do not disturb on with the reason "fullscreen"; ending it turns it off.
8. A body with `<b>`, `<a href="https://…">` and `<a href="file:///…">` shows bold text and one link; the `file:` link is plain text; `<img>` is dropped.
9. A reply typed in the center reaches the sender through `NotificationReplied` and is absent from the history file.
10. A sound plays for a normal notification and stays silent under do not disturb, except a critical one; `sound=false` silences the application.
11. Of twenty-one notifications sent by one application within 10 seconds, the twenty-first shows no popup and plays no sound, and the history holds all twenty-one.
12. A notice of `athanor-sessiond` lands in the group "System"; a notification whose `app_name` is "System", sent by an application, lands in its own group or in "Other applications". The battery notices themselves are acceptance 18 of `doc_session_daemons.md`. A notification sent from `systemd-run --user --unit=athanor-x notify-send` does not land in "System".
13. With `athanor-shelld` killed, the center shows "Notifications unavailable", and within 1 s of the daemon's return it shows the same list and unread count (ST5).
14. The four surface scenes pass SH13's 48 cases, and the surface passes the gate of `doc_shell_standard.md` (ST2) before the panel is enabled.

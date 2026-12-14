//! Applications started behind a security context (doc_bar.md, BR2), and the shell's own
//! COSMIC components started on the main socket.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{self, DirBuilder};
use std::io::{self, ErrorKind};
use std::os::fd::AsFd;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixListener;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use gio::prelude::*;
use glib::Variant;

use crate::connection::{Client, Error};
use crate::shortcuts::SETTINGS_PAGE_PREFIX;
use crate::unit::{self, Unit};

/// Runs a command inside the user's default terminal (freedesktop's terminal
/// intent specification).
const TERMINAL: &str = "xdg-terminal-exec";
/// Where the desktop entries of the image live.
const IMAGE_APPLICATIONS: &str = "/usr/share/applications";

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("{app} cannot be started: {reason}")]
    Entry { app: String, reason: String },
    #[error("{0} is not installed")]
    Missing(String),
    #[error(transparent)]
    Compositor(#[from] Error),
    #[error("the socket of the application could not be prepared: {0}")]
    Socket(#[from] std::io::Error),
    #[error("the session bus refused the request: {0}")]
    Bus(#[from] glib::Error),
    #[error("{0} did not appear on the session bus")]
    NoAnswer(&'static str),
    #[error("{0} did not answer within {SHOW_BOUND_MS} ms")]
    Silent(&'static str),
    #[error("{unit} did not start: its start job ended with \"{result}\"")]
    Start { unit: String, result: String },
    #[error("the file cannot be read: {0}")]
    File(glib::Error),
}

/// The scheme GIO is asked for: what the text itself says, lower-cased. A text without one is
/// refused here, because GIO would log a critical for an empty scheme.
fn uri_scheme(uri: &str) -> Result<glib::GString, LaunchError> {
    glib::Uri::peek_scheme(uri).ok_or_else(|| LaunchError::Missing(format!("a scheme in {uri}")))
}

/// What the field codes of an `Exec` line expand to.
pub(crate) struct Fields<'a> {
    pub(crate) name: &'a str,
    pub(crate) icon: Option<&'a str>,
    pub(crate) location: Option<&'a str>,
    /// The one file or URL to open (doc_launcher.md, LA5); none when the application
    /// only starts.
    pub(crate) target: Option<Target<'a>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Target<'a> {
    pub(crate) uri: &'a str,
    /// The local path of `uri`; `None` when it is remote.
    pub(crate) path: Option<&'a str>,
}

/// What a file or URL code becomes: the target as a path (`%f`, `%F`) or as a URI (`%u`,
/// `%U`), or nothing when there is no target.
fn target_for(code: char, fields: &Fields<'_>) -> Result<Option<String>, String> {
    let Some(target) = fields.target else { return Ok(None) };
    match code {
        'f' | 'F' => target
            .path
            .map(|path| Some(path.to_owned()))
            .ok_or_else(|| "the application opens local files only".to_owned()),
        _ => Ok(Some(target.uri.to_owned())),
    }
}

/// The `Exec` line of the desktop action `action` of `app`, which its `Actions` key declares.
fn action_exec(app: &gio_unix::DesktopAppInfo, action: &str) -> Result<String, String> {
    if !app.list_actions().iter().any(|declared| declared == action) {
        return Err(format!("it declares no action {action}"));
    }
    let path = app.filename().ok_or("it has no file")?;
    let file = glib::KeyFile::new();
    file.load_from_file(&path, glib::KeyFileFlags::NONE)
        .map_err(|err| err.to_string())?;
    file.string(&format!("Desktop Action {action}"), "Exec")
        .map(|exec| exec.to_string())
        .map_err(|err| format!("its action {action} has no Exec line: {err}"))
}

/// The arguments of an `Exec` line, with its field codes expanded (Desktop Entry
/// Specification, "The Exec key") in GLib's order: each code is replaced in the raw line by
/// its value, and only then is the line split into words.
///
/// A code outside quotes gets its value shell-quoted, so the value is one word, read
/// literally. Inside a quoted section, single or double, or after a backslash, the
/// specification leaves a code undefined and no quoting is right for every reader: the
/// section may be the body of an inner `sh -c`, which parses it again. There the value goes
/// in bare, as GLib puts it. Only the target is untrusted: its value goes in bare only when
/// every character is alphanumeric or one of `/ . _ - + , : @ =`, which no shell reads as
/// syntax, and any other target refuses the launch. The entry's own values (`%c`, `%k`,
/// `%i`) come from the author who wrote the line, so they go in as they are, and a line
/// they leave unbalanced fails to parse.
///
/// A target that starts with `-` is refused wherever its code stands: the application could
/// read it as an option. A target the line has no code for is refused: the application would
/// start without it.
pub(crate) fn expand(exec: &str, fields: &Fields<'_>) -> Result<Vec<String>, String> {
    let mut line = String::with_capacity(exec.len());
    let mut used = false;
    // The quoting `shell_parse_argv` will read, up to the current character.
    let mut quoting = Quoting::None;
    let mut escaped = false;
    let mut chars = exec.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c != '%' {
            line.push(c);
            if std::mem::take(&mut escaped) {
                continue;
            }
            match (quoting, c) {
                (Quoting::None, '\\') => escaped = true,
                (Quoting::None, '\'') => quoting = Quoting::Single,
                (Quoting::None, '"') => quoting = Quoting::Double,
                (Quoting::Single, '\'') | (Quoting::Double, '"') => quoting = Quoting::None,
                // Inside double quotes a backslash escapes only `"` and itself, for the quoting.
                (Quoting::Double, '\\') => escaped = matches!(chars.peek(), Some((_, '"' | '\\'))),
                _ => {}
            }
            continue;
        }
        let quoted = quoting != Quoting::None || std::mem::take(&mut escaped);
        let Some((code_at, code)) = chars.next() else {
            return Err("the Exec line ends with a lone %".to_owned());
        };
        match code {
            '%' => line.push('%'),
            'f' | 'F' | 'u' | 'U' => {
                if let Some(arg) = target_for(code, fields)? {
                    if arg.starts_with('-') {
                        return Err("the file name would be read as an option".to_owned());
                    }
                    insert(&mut line, &arg, quoted, true)?;
                    used = true;
                }
            }
            'c' => insert(&mut line, fields.name, quoted, false)?,
            'k' => {
                if let Some(location) = fields.location {
                    insert(&mut line, location, quoted, false)?;
                }
            }
            // Two words, so only where the code is a word of its own.
            'i' => {
                let after = code_at + code.len_utf8();
                let alone = exec[..at].chars().next_back().is_none_or(char::is_whitespace)
                    && exec[after..].chars().next().is_none_or(char::is_whitespace);
                if !alone {
                    return Err("the field code %i is not valid inside a word".to_owned());
                }
                if let Some(icon) = fields.icon {
                    line.push_str("--icon ");
                    insert(&mut line, icon, quoted, false)?;
                }
            }
            // Deprecated codes, removed.
            'd' | 'D' | 'n' | 'N' | 'v' | 'm' => {}
            code => return Err(format!("the field code %{code} is not valid here")),
        }
    }
    if line.trim().is_empty() {
        return Err("the Exec line names no program".to_owned());
    }
    let argv = glib::shell_parse_argv(&line)
        .map_err(|err| err.to_string())?
        .into_iter()
        .map(|word| word.into_string().map_err(|_| "an argument is not UTF-8".to_owned()))
        .collect::<Result<Vec<String>, String>>()?;
    if fields.target.is_some() && !used {
        return Err("the application does not take a file to open".to_owned());
    }
    Ok(argv)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quoting {
    None,
    Single,
    Double,
}

/// Appends a field code's value to the raw `Exec` line: shell-quoted outside quotes, bare
/// inside them, where a `target` value is refused unless no character could be read as
/// syntax (see `expand`).
fn insert(line: &mut String, value: &str, quoted: bool, target: bool) -> Result<(), String> {
    if !quoted {
        let value = glib::shell_quote(value)
            .into_string()
            .map_err(|_| "a quoted value is not UTF-8".to_owned())?;
        line.push_str(&value);
        return Ok(());
    }
    if target && !value.chars().all(|c| c.is_alphanumeric() || "/._-+,:@=".contains(c)) {
        return Err("the file name cannot be passed safely to this application".to_owned());
    }
    line.push_str(value);
    Ok(())
}

/// An absolute path for `program`, searched in the shell's `PATH`.
fn resolve(program: &str) -> Result<String, LaunchError> {
    glib::find_program_in_path(program)
        .and_then(|path| path.into_os_string().into_string().ok())
        .ok_or_else(|| LaunchError::Missing(program.to_owned()))
}

/// `<runtime>/athanor`, created private when missing. It must be a real directory, not a
/// symbolic link: the sockets and capture buffers of the shell's programs live in it.
pub(crate) fn runtime_subdir(runtime: &std::path::Path) -> io::Result<PathBuf> {
    let parent = runtime.join("athanor");
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&parent)?;
    if !fs::symlink_metadata(&parent)?.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotADirectory,
            format!("{} is not a directory", parent.display()),
        ));
    }
    Ok(parent)
}

/// `<runtime>/athanor/<random>`, the directory of an application's socket. `athanor` is
/// created private when missing and must be a directory, not a symbolic link; the leaf must
/// not exist yet, so no one else prepared it. `runtime` is `$XDG_RUNTIME_DIR`, refused when
/// unset or not absolute: the home directory GLib falls back to is not private to a session.
fn socket_dir(runtime: Option<OsString>, random: &str) -> Result<PathBuf, LaunchError> {
    let runtime = runtime
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .ok_or_else(|| {
            io::Error::new(
                ErrorKind::NotFound,
                "XDG_RUNTIME_DIR is not set to an absolute path",
            )
        })?;
    let parent = runtime_subdir(&runtime)?;
    let dir = parent.join(random);
    DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

/// `uri` in GIO's canonical form and its local path, or `None` when it has no scheme.
fn canonical(uri: &str) -> Option<(String, Option<PathBuf>)> {
    let file = gio::File::for_uri(uri);
    file.uri_scheme()?;
    Some((file.uri().to_string(), file.path()))
}

/// The desktop id the security context and the unit of a typed command carry.
const COMMAND_ID: &str = "os.athanor.Command.desktop";

/// What a launch starts, whether from a desktop entry or a typed command.
struct Start<'a> {
    id: &'a str,
    name: &'a str,
    /// The xdg-activation token of the input that asked for the launch, if any.
    token: Option<&'a str>,
    working_directory: String,
    /// Starts on the main socket instead of behind a security context of its own.
    main_socket: bool,
}

impl Client {
    /// Starts `app` in a transient service of the user manager, on a socket of its own
    /// behind a security context, and returns the unit's name. When the context cannot be
    /// created the application does not start (BR2.6). `token`, the xdg-activation token of
    /// the input that asked for the launch, reaches the application in its environment, so
    /// that its window takes the focus (BR2.4).
    pub async fn launch(
        &self,
        app: &gio_unix::DesktopAppInfo,
        token: Option<&str>,
    ) -> Result<String, LaunchError> {
        self.launch_with(app, None, token).await
    }

    /// As [`Client::launch`], handing `app` one file or URL as its `Exec` line takes it.
    pub async fn launch_with(
        &self,
        app: &gio_unix::DesktopAppInfo,
        uri: Option<&str>,
        token: Option<&str>,
    ) -> Result<String, LaunchError> {
        // DBusActivatable is ignored on purpose: bus activation would start the
        // application with the user manager's environment, on the main socket (BR2.5).
        let exec = app.string("Exec").ok_or_else(|| LaunchError::Entry {
            app: app.name().to_string(),
            reason: "it has no Exec line".to_owned(),
        })?;
        self.launch_exec(app, &exec, uri, token).await
    }

    /// As [`Client::launch`], running the desktop action `action` the entry declares in its
    /// `Actions` key: the `Exec` line of its `[Desktop Action]` group, started as the entry
    /// itself is, under its desktop id (doc_launcher.md, LA7).
    pub async fn launch_action(
        &self,
        app: &gio_unix::DesktopAppInfo,
        action: &str,
        token: Option<&str>,
    ) -> Result<String, LaunchError> {
        let exec = action_exec(app, action).map_err(|reason| LaunchError::Entry {
            app: app.name().to_string(),
            reason,
        })?;
        self.launch_exec(app, &exec, None, token).await
    }

    async fn launch_exec(
        &self,
        app: &gio_unix::DesktopAppInfo,
        exec: &str,
        uri: Option<&str>,
        token: Option<&str>,
    ) -> Result<String, LaunchError> {
        self.live()?;
        let name = app.name();
        let entry = |reason: &str| LaunchError::Entry {
            app: name.to_string(),
            reason: reason.to_owned(),
        };
        let id = app.id().ok_or_else(|| entry("it has no desktop id"))?;
        let icon = app.string("Icon");
        let location = app
            .filename()
            .and_then(|path| path.into_os_string().into_string().ok());
        // A target is a URI with a scheme, in GIO's canonical form: a bare string such as
        // `+cmd` is not one, and the application would read it as an option.
        let canonical = match uri {
            Some(uri) => Some(canonical(uri).ok_or_else(|| entry("the target is not a URI"))?),
            None => None,
        };
        let path = canonical
            .as_ref()
            .and_then(|(_, path)| path.clone())
            .and_then(|path| path.into_os_string().into_string().ok());
        let fields = Fields {
            name: &name,
            icon: icon.as_deref(),
            location: location.as_deref(),
            target: canonical.as_ref().map(|(uri, _)| Target {
                uri,
                path: path.as_deref(),
            }),
        };
        let mut argv = expand(exec, &fields).map_err(|reason| entry(&reason))?;
        if app.boolean("Terminal") {
            argv.splice(0..0, [TERMINAL.to_owned(), "--".to_owned()]);
        }
        let working_directory = app
            .string("Path")
            .filter(|path| path.starts_with('/'))
            .map_or_else(|| "~".to_owned(), |path| path.to_string());
        let start = Start {
            id: &id,
            name: &name,
            token,
            working_directory,
            main_socket: keeps_main_socket(&id, location.as_deref()),
        };
        self.start(&start, argv).await
    }

    /// Opens a file or a URL with the user's default application for it, started like any
    /// other (BR2), with `token` as [`Client::launch`] takes it. A local file is typed by its
    /// content, as the file manager types it.
    pub async fn open_uri(&self, uri: &str, token: Option<&str>) -> Result<String, LaunchError> {
        // Not a URI GIO can name, and an argument an application could read as an option.
        if uri.starts_with('-') {
            return Err(LaunchError::Entry {
                app: "the file or URL".to_owned(),
                reason: "its name would be read as an option".to_owned(),
            });
        }
        let file = gio::File::for_uri(uri);
        let app = if file.is_native() {
            let info = file
                .query_info_future(
                    gio::FILE_ATTRIBUTE_STANDARD_CONTENT_TYPE,
                    gio::FileQueryInfoFlags::NONE,
                    glib::Priority::DEFAULT,
                )
                .await
                .map_err(LaunchError::File)?;
            let kind = info
                .content_type()
                .ok_or_else(|| LaunchError::Missing(format!("a type for {uri}")))?;
            gio::AppInfo::default_for_type(&kind, false)
                .ok_or_else(|| LaunchError::Missing(format!("an application for {kind}")))?
        } else {
            // From the text: GIO's own answer for an https URL is "http" (gvfs' web backend
            // serves both), which would pick the handler of the wrong scheme.
            let scheme = uri_scheme(uri)?;
            gio::AppInfo::default_for_uri_scheme(&scheme)
                .ok_or_else(|| LaunchError::Missing(format!("an application for {scheme}:")))?
        };
        let app = app
            .downcast::<gio_unix::DesktopAppInfo>()
            .map_err(|app| LaunchError::Missing(format!("a desktop entry for {}", app.name())))?;
        self.launch_with(&app, Some(uri), token).await
    }

    /// Runs a command line in the user's default terminal, in a unit and behind a
    /// security context of its own like an application (doc_launcher.md, LA5). `argv` is
    /// the user's own command, run exactly as given, after `--` so the terminal launcher
    /// takes none of it as an option; a first word starting with `-` is refused as well.
    /// `token` reaches the terminal as [`Client::launch`] hands it on.
    pub async fn launch_command(
        &self,
        argv: &[String],
        token: Option<&str>,
    ) -> Result<String, LaunchError> {
        self.live()?;
        let command = |reason: &str| LaunchError::Entry {
            app: "the command".to_owned(),
            reason: reason.to_owned(),
        };
        let Some(name) = argv.first().filter(|name| !name.is_empty()) else {
            return Err(command("it is empty"));
        };
        if name.starts_with('-') {
            return Err(command("its program name would be read as an option"));
        }
        let start = Start {
            id: COMMAND_ID,
            name,
            token,
            working_directory: "~".to_owned(),
            main_socket: false,
        };
        let argv = [vec![TERMINAL.to_owned(), "--".to_owned()], argv.to_vec()].concat();
        self.start(&start, argv).await
    }

    async fn start(&self, start: &Start<'_>, argv: Vec<String>) -> Result<String, LaunchError> {
        let entry = |reason: &str| LaunchError::Entry {
            app: start.name.to_owned(),
            reason: reason.to_owned(),
        };
        let (program, arguments) = argv
            .split_first()
            .ok_or_else(|| entry("the Exec line names no program"))?;
        let argv = [vec![resolve(program)?], arguments.to_vec()].concat();

        let random = unit::random();
        let unit_name = unit::app_unit_name(start.id, &random)
            .ok_or_else(|| entry("its desktop id is too long"))?;
        if start.main_socket {
            // The socket this client is connected to, whatever the process's environment says.
            let display = self.display_name()?;
            let unit = self.application_unit(start, argv, unit_name, &display, None);
            unit.start(None).await?;
            return Ok(unit.name);
        }
        let runtime_directory = format!("athanor/{random}");
        let dir = socket_dir(std::env::var_os("XDG_RUNTIME_DIR"), &random)?;
        let result = self
            .start_in_context(start, argv, unit_name, runtime_directory, &dir)
            .await;
        if result.is_err() {
            // systemd removes it too when the unit it started stops.
            match fs::remove_dir_all(&dir) {
                Err(err) if err.kind() != ErrorKind::NotFound => {
                    tracing::warn!(dir = %dir.display(), "the socket directory was not removed: {err}");
                }
                _ => {}
            }
        }
        result
    }

    async fn start_in_context(
        &self,
        start: &Start<'_>,
        argv: Vec<String>,
        unit_name: String,
        runtime_directory: String,
        dir: &std::path::Path,
    ) -> Result<String, LaunchError> {
        let socket = dir.join("wayland");
        let listener = UnixListener::bind(&socket)?;
        let (close_read, close_write) = std::io::pipe()?;
        // The compositor keeps its own copies; ours close when this function returns. The
        // context lasts until every copy of the write end is closed: the user manager
        // holds one for as long as the unit runs.
        self.create_context(
            listener.as_fd(),
            close_read.as_fd(),
            unit::app_id(start.id),
            &unit_name,
        )?;

        let unit = self.application_unit(
            start,
            argv,
            unit_name,
            &socket.display().to_string(),
            Some(runtime_directory),
        );
        unit.start(Some(close_write.into())).await?;
        Ok(unit.name)
    }

    /// The unit of an application on the Wayland socket `display`.
    fn application_unit(
        &self,
        start: &Start<'_>,
        argv: Vec<String>,
        name: String,
        display: &str,
        runtime_directory: Option<String>,
    ) -> Unit {
        Unit {
            name,
            description: start.name.to_owned(),
            argv,
            environment: environment(display, start.token),
            working_directory: start.working_directory.clone(),
            runtime_directory,
        }
    }
}

/// The environment of an application on the Wayland socket `display`, and `token`, the
/// xdg-activation token of the input that started it, as `XDG_ACTIVATION_TOKEN` and the
/// startup-notification `DESKTOP_STARTUP_ID` that older toolkits read (doc_bar.md, BR2.4).
fn environment(display: &str, token: Option<&str>) -> Vec<String> {
    let mut environment = vec![format!("WAYLAND_DISPLAY={display}")];
    if let Some(token) = token {
        environment.push(format!("XDG_ACTIVATION_TOKEN={token}"));
        environment.push(format!("DESKTOP_STARTUP_ID={token}"));
    }
    environment
}

/// Whether a desktop entry keeps the main socket (doc_bar.md, BR2): Settings and its pages
/// from the image, until cosmic-settings leaves it. Settings waits at start-up on cosmic-randr,
/// which waits for a global no security context offers. An entry outside the image with the
/// same id starts like any other application.
fn keeps_main_socket(id: &str, location: Option<&str>) -> bool {
    id.starts_with(SETTINGS_PAGE_PREFIX)
        && location.is_some_and(|path| {
            let path = Path::new(path);
            path.starts_with(IMAGE_APPLICATIONS)
                && !path.components().any(|part| part == Component::ParentDir)
        })
}

/// The COSMIC components the shell opens until its own replace them (doc_bar.md, BR3).
/// They are part of the shell and keep the main socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opener {
    Launcher,
    AppLibrary,
    Workspaces,
}

impl Opener {
    /// The well-known name of libcosmic's single instance: the app id.
    fn app_id(self) -> &'static str {
        match self {
            Opener::Launcher => "com.system76.CosmicLauncher",
            Opener::AppLibrary => "com.system76.CosmicAppLibrary",
            Opener::Workspaces => "com.system76.CosmicWorkspaces",
        }
    }

    fn program(self) -> &'static str {
        match self {
            Opener::Launcher => "cosmic-launcher",
            Opener::AppLibrary => "cosmic-app-library",
            Opener::Workspaces => "cosmic-workspaces",
        }
    }

    /// Whether the button that opens the component is shown. Under the own compositor the
    /// workspaces are hidden until athanor-overview comes: cosmic-workspaces has no line in its
    /// allow-list (doc_own_stack.md, decision 28).
    pub fn shown(self, own_compositor: bool) -> bool {
        !own_compositor || self != Opener::Workspaces
    }

    /// The bus name and path of Athanor's program when it replaces the component under the own
    /// compositor, whose allow-list has no line for cosmic-launcher or cosmic-app-library
    /// (doc_own_stack.md, decision 28): `athanor-launcher` for the Launcher, `athanor-library`
    /// for the application library (doc_launcher.md, LA12 stage 1). Each names its interface
    /// after its bus name.
    fn athanor_launcher(self, own_compositor: bool) -> Option<(&'static str, &'static str)> {
        match self {
            _ if !own_compositor => None,
            Opener::Launcher => Some((ATHANOR_LAUNCHER, "/os/athanor/Launcher1")),
            Opener::AppLibrary => Some((ATHANOR_LIBRARY, "/os/athanor/Library1")),
            Opener::Workspaces => None,
        }
    }

    /// The object libcosmic exports its activation interface on.
    fn path(self) -> String {
        format!("/{}", self.app_id().replace('.', "/"))
    }

    /// The interface, method and arguments of the call that shows the component and
    /// leaves it shown when it already is. In COSMIC 1.8 `Activate` toggles all three, and
    /// cosmic-launcher ignores it during its first 100 ms. The launcher and the application
    /// library take the `Input` action with no text instead, which only shows.
    /// cosmic-workspaces has a `Show` method, but exports it only after it takes its name;
    /// a process started cold is hidden, so `Activate` shows it.
    fn show_call(
        self,
        cold: bool,
        platform_data: HashMap<&str, Variant>,
    ) -> (&'static str, &'static str, Variant) {
        match self {
            Opener::Launcher | Opener::AppLibrary => (
                ACTIVATION,
                "ActivateAction",
                (SHOW_ACTION, Vec::<String>::new(), platform_data).to_variant(),
            ),
            Opener::Workspaces if cold => (ACTIVATION, "Activate", (platform_data,).to_variant()),
            Opener::Workspaces => (self.app_id(), "Show", ().to_variant()),
        }
    }
}

/// athanor-launcher's name and interface (doc_launcher.md, LA8): `Show`, without arguments,
/// shows the launcher or hides it when shown, and the bus starts its unit when it is down.
const ATHANOR_LAUNCHER: &str = "os.athanor.Launcher1";
/// athanor-library's, with the same `Show` (LA8).
const ATHANOR_LIBRARY: &str = "os.athanor.Library1";
/// libcosmic's single-instance interface, exported beside the app id's name.
const ACTIVATION: &str = "org.freedesktop.DbusActivation";
/// A libcosmic action is the JSON form of the component's subcommand: here `Input` with no
/// text, which cosmic-launcher and cosmic-app-library both define.
const SHOW_ACTION: &str = r#"{"Input":{"input":null}}"#;

/// How long a component has to take its name after it was started.
const APPEAR: Duration = Duration::from_secs(5);
/// How long athanor-launcher or athanor-library has to answer `Show`, its bus activation
/// included: the same five seconds a cold component has to appear. The launcher's show time is
/// bounded at 150 ms and measured at 16 ms through activation (doc_launcher.md, section 5 item
/// 1), so only a program that hangs reaches it, and the press fails then instead of after the
/// bus's default of 25 seconds. The bus still delivers the call: a program that answers later
/// shows itself then, and since `Show` toggles, a press made after the error hides it again.
const SHOW_BOUND_MS: i32 = 5_000;
const POLL: Duration = Duration::from_millis(50);

/// A bus call that ran out of time is the callee's silence, named; any other failure is the bus's.
fn silent(err: glib::Error, name: &'static str) -> LaunchError {
    if err.matches(gio::IOErrorEnum::TimedOut) {
        LaunchError::Silent(name)
    } else {
        LaunchError::Bus(err)
    }
}

impl Client {
    /// Shows the component, starting it first when it does not run; on cosmic-comp it is
    /// left shown when it already is. A component started cold only takes its name, so it is
    /// always shown through the bus (spike P4). Under the own compositor the Launcher is
    /// athanor-launcher instead and the application library athanor-library, which the bus
    /// activates, and their `Show` (LA8) toggles: a press while it is shown hides it. A name
    /// nothing owns or activates fails at once, never falling back to the COSMIC component, and
    /// a program that does not answer within `SHOW_BOUND_MS` fails then. `token`, as
    /// [`Client::launch`] takes it, reaches the COSMIC component in `platform_data`; the
    /// `Show` of Athanor's programs carries none.
    pub async fn open(&self, opener: Opener, token: Option<&str>) -> Result<(), LaunchError> {
        self.live()?;
        let bus = gio::bus_get_future(gio::BusType::Session).await?;
        if let Some((name, path)) = opener.athanor_launcher(self.own_compositor()) {
            bus.call_future(
                Some(name),
                path,
                name,
                "Show",
                None,
                None,
                gio::DBusCallFlags::NONE,
                SHOW_BOUND_MS,
            )
            .await
            .map_err(|err| silent(err, name))?;
            return Ok(());
        }
        let name = opener.app_id();
        let cold = !has_owner(&bus, name).await?;
        if cold {
            self.start_component(opener).await?;
            let mut waited = Duration::ZERO;
            while !has_owner(&bus, name).await? {
                if waited >= APPEAR {
                    return Err(LaunchError::NoAnswer(name));
                }
                glib::timeout_future(POLL).await;
                waited += POLL;
            }
        }
        let mut platform_data = HashMap::<&str, Variant>::new();
        if let Some(token) = token {
            platform_data.insert("activation-token", token.to_variant());
            platform_data.insert("desktop-startup-id", token.to_variant());
        }
        let (interface, method, parameters) = opener.show_call(cold, platform_data);
        bus.call_future(
            Some(name),
            &opener.path(),
            interface,
            method,
            Some(&parameters),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await?;
        Ok(())
    }

    async fn start_component(&self, opener: Opener) -> Result<(), LaunchError> {
        // The socket this client is connected to, whatever the process's environment says.
        let environment = vec![format!("WAYLAND_DISPLAY={}", self.display_name()?)];
        let random = unit::random();
        let unit = Unit {
            name: unit::app_unit_name(opener.app_id(), &random).ok_or_else(|| {
                LaunchError::Entry {
                    app: opener.program().to_owned(),
                    reason: "its desktop id is too long".to_owned(),
                }
            })?,
            description: opener.program().to_owned(),
            argv: vec![resolve(opener.program())?],
            environment,
            working_directory: "~".to_owned(),
            runtime_directory: None,
        };
        unit.start(None).await?;
        Ok(())
    }
}

async fn has_owner(bus: &gio::DBusConnection, name: &str) -> Result<bool, glib::Error> {
    let reply = bus
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(name,).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await?;
    Ok(reply.get::<(bool,)>().is_some_and(|(owned,)| owned))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn a_desktop_action_runs_its_own_exec_line_and_only_a_declared_one() {
        let dir = std::env::temp_dir().join(format!("athanor-action-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("scratch");
        let path = dir.join("org.example.Editor.desktop");
        let entry = "[Desktop Entry]\nType=Application\nName=Editor\nExec=true %U\nActions=new-window;\n\n\
                     [Desktop Action new-window]\nName=New Window\nExec=true --new-window\n\n\
                     [Desktop Action hidden]\nName=Hidden\nExec=undeclared-tool\n";
        fs::write(&path, entry).expect("entry");
        let app = gio_unix::DesktopAppInfo::from_filename(&path).expect("parsed");
        assert_eq!(action_exec(&app, "new-window").as_deref(), Ok("true --new-window"));
        assert!(action_exec(&app, "hidden").is_err(), "not in Actions");
        assert!(action_exec(&app, "missing").is_err());
        fs::remove_file(&path).expect("cleanup");
    }

    /// The input's activation token reaches the application as both variables toolkits read,
    /// and a launch without one sets neither (doc_bar.md, BR2.4; #1878).
    #[test]
    fn the_activation_token_reaches_the_applications_environment() {
        let display = "/run/user/1000/athanor/0123/wayland";
        assert_eq!(
            environment(display, Some("a-token")),
            [
                format!("WAYLAND_DISPLAY={display}"),
                "XDG_ACTIVATION_TOKEN=a-token".to_owned(),
                "DESKTOP_STARTUP_ID=a-token".to_owned(),
            ]
        );
        assert_eq!(environment(display, None), [format!("WAYLAND_DISPLAY={display}")]);
    }

    #[test]
    fn settings_from_the_image_keeps_the_main_socket() {
        let image = Some("/usr/share/applications/com.system76.CosmicSettings.desktop");
        assert!(keeps_main_socket("com.system76.CosmicSettings.desktop", image));
        assert!(keeps_main_socket(
            "com.system76.CosmicSettings.Displays.desktop",
            image
        ));
    }

    #[test]
    fn an_entry_outside_the_image_starts_behind_a_context_whatever_its_id() {
        let id = "com.system76.CosmicSettings.desktop";
        for home in [
            None,
            Some("/home/a/.local/share/applications/com.system76.CosmicSettings.desktop"),
            Some("/usr/local/share/applications/com.system76.CosmicSettings.desktop"),
            Some("/usr/share/applicationsx/com.system76.CosmicSettings.desktop"),
            Some("/usr/share/applications/../../../tmp/com.system76.CosmicSettings.desktop"),
        ] {
            assert!(!keeps_main_socket(id, home), "{home:?}");
        }
    }

    #[test]
    fn any_other_entry_of_the_image_starts_behind_a_context() {
        let image = Some("/usr/share/applications/org.gnome.Nautilus.desktop");
        assert!(!keeps_main_socket("org.gnome.Nautilus.desktop", image));
        assert!(!keeps_main_socket("com.system76.CosmicSettingsDaemon.desktop", image));
    }

    #[test]
    fn an_https_url_is_looked_up_by_its_own_scheme() {
        assert_eq!(uri_scheme("https://a.b/c?d#e").unwrap(), "https");
        assert_eq!(uri_scheme("HTTPS://a.b").unwrap(), "https");
        assert!(matches!(
            uri_scheme("not a uri"),
            Err(LaunchError::Missing(what)) if what.contains("not a uri")
        ));
    }

    const FIELDS: Fields<'static> = Fields {
        name: "Text Editor",
        icon: Some("org.gnome.TextEditor"),
        location: Some("/usr/share/applications/org.gnome.TextEditor.desktop"),
        target: None,
    };

    fn with(uri: &'static str, path: Option<&'static str>) -> Fields<'static> {
        Fields {
            target: Some(Target { uri, path }),
            ..FIELDS
        }
    }

    #[test]
    fn a_target_goes_where_the_exec_line_asks() {
        let file = with("file:///h/a%20b.png", Some("/h/a b.png"));
        assert_eq!(expand("viewer %f", &file).unwrap(), ["viewer", "/h/a b.png"]);
        assert_eq!(expand("viewer %F", &file).unwrap(), ["viewer", "/h/a b.png"]);
        assert_eq!(
            expand("browser %U", &file).unwrap(),
            ["browser", "file:///h/a%20b.png"]
        );
        assert_eq!(
            expand("app --open=%u", &file).unwrap(),
            ["app", "--open=file:///h/a%20b.png"]
        );
        let web = with("https://example.org/?q=a", None);
        assert_eq!(
            expand("firefox %u", &web).unwrap(),
            ["firefox", "https://example.org/?q=a"]
        );
    }

    #[test]
    fn a_remote_target_needs_a_url_code() {
        let web = with("https://example.org/", None);
        assert!(expand("viewer %f", &web).is_err());
    }

    #[test]
    fn a_target_with_nowhere_to_go_is_refused() {
        let file = with("file:///h/a.txt", Some("/h/a.txt"));
        assert!(
            expand("app", &file).is_err(),
            "the application would start without the file"
        );
        assert!(expand("app %i", &file).is_err());
    }

    #[test]
    fn a_target_never_becomes_two_arguments() {
        let file = with("file:///h/x;%20touch%20y", Some("/h/x; touch y"));
        assert_eq!(
            expand("viewer %f", &file).unwrap(),
            ["viewer", "/h/x; touch y"]
        );
    }

    #[test]
    fn a_target_without_a_scheme_is_refused() {
        assert!(canonical("+cmd").is_none());
        assert!(canonical("-rf").is_none());
        let (uri, path) = canonical("file:///h/a%20b").unwrap();
        assert_eq!(uri, "file:///h/a%20b");
        assert_eq!(path.unwrap(), PathBuf::from("/h/a b"));
    }

    #[test]
    fn a_target_is_never_an_option() {
        let file = with("-rf", Some("-rf"));
        assert!(expand("viewer %f", &file).is_err());
        assert!(expand("viewer %u", &file).is_err());
        // Wherever the code stands: inside a word, inside quotes.
        assert!(expand("viewer --file=%f", &file).is_err());
        assert!(expand(r#"viewer "%f""#, &file).is_err());
    }

    #[test]
    fn a_code_outside_quotes_cannot_inject() {
        let name = "/h/x$(id>/tmp/p).png";
        let file = Fields {
            target: Some(Target { uri: "file:///h/x%24(id%3E/tmp/p).png", path: Some(name) }),
            ..FIELDS
        };
        let argv = expand(r#"sh -c 'printf %%s "$1"' sh %f"#, &file).unwrap();
        assert_eq!(argv, ["sh", "-c", r#"printf %s "$1""#, "sh", name]);
        let out = std::process::Command::new(&argv[0]).args(&argv[1..]).output().unwrap();
        assert_eq!(String::from_utf8(out.stdout).unwrap(), name, "sh printed the name literally");
        // The same name inside a quoted body is refused (residual-rereview.md, I1).
        assert!(expand(r#"sh -c "echo %f""#, &file).is_err());
    }

    #[test]
    fn a_code_inside_quotes_takes_only_a_plain_value() {
        let hostile = |path: &'static str| Fields {
            target: Some(Target { uri: "file:///h/hostile", path: Some(path) }),
            ..FIELDS
        };
        for (exec, path) in [
            (r#"sh -c "viewer '%f'""#, "/h/x;touch y.png"),
            (r#"sh -c "viewer '%f'""#, "/h/x|touch y.png"),
            (r#"sh -c "viewer '%f'""#, "/h/x\ntouch y.png"),
            (r#"sh -c "viewer \"%f\"""#, "/h/x$(id>/tmp/p).png"),
            (r#"sh -c 'viewer %f'"#, "/h/x;printf${IFS}PWN;.png"),
            (r#"viewer "%f""#, r#"/h/a" "-rf"#),
            (r#"viewer \%f"#, "/h/a b.png"),
        ] {
            let err = expand(exec, &hostile(path)).unwrap_err();
            assert!(err.contains("cannot be passed safely"), "{exec} with {path:?}: {err}");
        }
        let plain = with("file:///h/Ünïcode-1_2+a,b:c@d=e.png", Some("/h/Ünïcode-1_2+a,b:c@d=e.png"));
        assert_eq!(expand(r#"viewer "%f""#, &plain).unwrap(), ["viewer", "/h/Ünïcode-1_2+a,b:c@d=e.png"]);
        assert_eq!(
            expand(r#"sh -c "viewer %f""#, &plain).unwrap(),
            ["sh", "-c", "viewer /h/Ünïcode-1_2+a,b:c@d=e.png"]
        );
        assert_eq!(expand(r#"sh -c 'viewer %f'"#, &plain).unwrap(), ["sh", "-c", "viewer /h/Ünïcode-1_2+a,b:c@d=e.png"]);
        // An escaped quote keeps the section open; a closed one ends it.
        assert!(expand(r#"sh -c "a \" %f""#, &hostile("/h/a b")).is_err());
        assert_eq!(expand(r#"sh -c "a" %f"#, &hostile("/h/a b")).unwrap(), ["sh", "-c", "a", "/h/a b"]);
        // The entry's own values go in as they are.
        assert_eq!(expand(r#"app --title "%c""#, &FIELDS).unwrap(), ["app", "--title", "Text Editor"]);
    }

    #[test]
    fn a_code_inside_a_word_keeps_the_word() {
        let file = with("file:///h/a%20b.png", Some("/h/a b.png"));
        assert_eq!(expand("viewer --file=%f", &file).unwrap(), ["viewer", "--file=/h/a b.png"]);
    }

    #[test]
    fn a_url_list_code_gives_the_target() {
        // One target per launch (doc_launcher.md, LA5): %U and %F give it as one argument.
        let web = with("https://example.org/a b?q='x'", None);
        assert_eq!(expand("browser %U --new", &web).unwrap(), ["browser", "https://example.org/a b?q='x'", "--new"]);
        let file = with("file:///h/a%20b", Some("/h/a b"));
        assert_eq!(expand("viewer %F %F", &file).unwrap(), ["viewer", "/h/a b", "/h/a b"]);
    }

    #[test]
    fn a_quote_in_a_value_stays_in_it() {
        let file = with("file:///h/it's.txt", Some("/h/it's.txt"));
        assert_eq!(expand("viewer %f", &file).unwrap(), ["viewer", "/h/it's.txt"]);
        let named = Fields { name: "Bob's \"Editor\"", ..FIELDS };
        assert_eq!(expand("app --title=%c", &named).unwrap(), ["app", "--title=Bob's \"Editor\""]);
        assert!(expand(r#"sh -c "echo %f""#, &file).is_err(), "a quote inside quotes is refused");
    }

    fn run(exec: &str) -> Result<Vec<String>, String> {
        expand(exec, &FIELDS)
    }

    #[test]
    fn file_and_url_codes_disappear_and_the_rest_expand() {
        assert_eq!(run("gnome-text-editor %U").unwrap(), ["gnome-text-editor"]);
        assert_eq!(
            run("app %i --title=%c %k 100%% %f").unwrap(),
            [
                "app",
                "--icon",
                "org.gnome.TextEditor",
                "--title=Text Editor",
                "/usr/share/applications/org.gnome.TextEditor.desktop",
                "100%"
            ]
        );
        let no_icon = Fields {
            icon: None,
            ..FIELDS
        };
        assert_eq!(expand("app %i", &no_icon).unwrap(), ["app"]);
    }

    #[test]
    fn quoting_follows_the_specification() {
        assert_eq!(
            run(r#""/opt/My App/bin/app" --arg "a \"b\" c" --x=%u"#).unwrap(),
            ["/opt/My App/bin/app", "--arg", "a \"b\" c", "--x="]
        );
    }

    #[test]
    fn malformed_lines_are_refused() {
        for exec in [
            "",
            "   ",
            "%f",
            "app %z",
            "app 50%",
            "app \"unterminated",
            "app --icon=%i",
        ] {
            assert!(run(exec).is_err(), "{exec:?} was accepted");
        }
    }

    #[test]
    fn openers_address_libcosmic_single_instances() {
        assert_eq!(Opener::Launcher.path(), "/com/system76/CosmicLauncher");
        assert_eq!(Opener::AppLibrary.app_id(), "com.system76.CosmicAppLibrary");
        assert_eq!(Opener::Workspaces.program(), "cosmic-workspaces");
    }

    #[test]
    fn only_the_workspaces_are_hidden_under_the_own_compositor() {
        for opener in [Opener::Launcher, Opener::AppLibrary, Opener::Workspaces] {
            assert!(opener.shown(false), "{opener:?} hidden under cosmic-comp");
        }
        assert!(Opener::Launcher.shown(true));
        assert!(Opener::AppLibrary.shown(true));
        assert!(!Opener::Workspaces.shown(true));
    }

    /// Under the own compositor the Launcher and the application library are Athanor's
    /// programs, with no COSMIC component to fall back to; under cosmic-comp none is.
    #[test]
    fn the_launcher_and_the_library_under_the_own_compositor_are_athanors() {
        assert_eq!(
            Opener::Launcher.athanor_launcher(true),
            Some(("os.athanor.Launcher1", "/os/athanor/Launcher1"))
        );
        assert_eq!(
            Opener::AppLibrary.athanor_launcher(true),
            Some(("os.athanor.Library1", "/os/athanor/Library1"))
        );
        assert_eq!(Opener::Workspaces.athanor_launcher(true), None);
        for opener in [Opener::Launcher, Opener::AppLibrary, Opener::Workspaces] {
            assert_eq!(opener.athanor_launcher(false), None);
        }
    }

    /// The library's name, path and interface are those its program serves.
    #[test]
    fn the_library_opener_is_its_program() {
        let library = include_str!("../../../forge/specs/athanor-library/athanor-library-1.0.0/src/bus.rs");
        for needle in [
            format!("NAME: &str = \"{ATHANOR_LIBRARY}\""),
            "PATH: &str = \"/os/athanor/Library1\"".to_owned(),
            format!("<interface name=\"{ATHANOR_LIBRARY}\"><method name=\"Show\"/>"),
        ] {
            assert!(library.contains(&needle), "{needle}");
        }
    }

    #[test]
    fn a_timed_out_show_names_the_silent_launcher() {
        let timed_out = glib::Error::new(gio::IOErrorEnum::TimedOut, "Timeout was reached");
        assert_eq!(
            silent(timed_out, ATHANOR_LAUNCHER).to_string(),
            "os.athanor.Launcher1 did not answer within 5000 ms"
        );
        let unknown = glib::Error::new(gio::DBusError::ServiceUnknown, "not activatable");
        assert!(matches!(silent(unknown, ATHANOR_LAUNCHER), LaunchError::Bus(_)));
        let timed_out = glib::Error::new(gio::IOErrorEnum::TimedOut, "Timeout was reached");
        assert_eq!(
            silent(timed_out, ATHANOR_LIBRARY).to_string(),
            "os.athanor.Library1 did not answer within 5000 ms"
        );
    }

    #[test]
    fn openers_show_without_toggling() {
        let data = || HashMap::from([("activation-token", "t".to_variant())]);
        for opener in [Opener::Launcher, Opener::AppLibrary] {
            for cold in [true, false] {
                let (interface, method, parameters) = opener.show_call(cold, data());
                assert_eq!((interface, method), (ACTIVATION, "ActivateAction"));
                assert_eq!(parameters.type_().as_str(), "(sasa{sv})");
                assert_eq!(parameters.child_value(0).str(), Some(SHOW_ACTION));
                assert_eq!(parameters.child_value(1).n_children(), 0);
                assert_eq!(parameters.child_value(2).n_children(), 1);
            }
        }
        let (interface, method, parameters) = Opener::Workspaces.show_call(true, data());
        assert_eq!((interface, method), (ACTIVATION, "Activate"));
        assert_eq!(parameters.type_().as_str(), "(a{sv})");
        let (interface, method, parameters) = Opener::Workspaces.show_call(false, data());
        assert_eq!(
            (interface, method),
            ("com.system76.CosmicWorkspaces", "Show")
        );
        assert_eq!(parameters.type_().as_str(), "()");
    }

    /// A directory of its own under the system's temporary directory, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("cc-{name}-{}", unit::random()));
            fs::create_dir(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn the_socket_directory_is_new_and_private() {
        let runtime = Scratch::new("runtime");
        let dir = socket_dir(Some(runtime.0.clone().into()), "leaf").unwrap();
        assert_eq!(dir, runtime.0.join("athanor/leaf"));
        for path in [&dir, &runtime.0.join("athanor")] {
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700, "{}", path.display());
        }
        // A second preparation of the same leaf is refused: someone else holds it.
        let again = socket_dir(Some(runtime.0.clone().into()), "leaf").unwrap_err();
        assert!(
            matches!(&again, LaunchError::Socket(err) if err.kind() == ErrorKind::AlreadyExists),
            "{again}"
        );
    }

    #[test]
    fn a_symlinked_socket_parent_is_refused() {
        let runtime = Scratch::new("runtime");
        let elsewhere = Scratch::new("elsewhere");
        std::os::unix::fs::symlink(&elsewhere.0, runtime.0.join("athanor")).unwrap();
        let err = socket_dir(Some(runtime.0.clone().into()), "leaf").unwrap_err();
        assert!(matches!(err, LaunchError::Socket(_)), "{err}");
        assert!(!elsewhere.0.join("leaf").exists());
    }

    #[test]
    fn a_missing_runtime_directory_is_refused() {
        for runtime in [None, Some(OsString::new()), Some("relative/run".into())] {
            let err = socket_dir(runtime.clone(), "leaf").unwrap_err();
            assert!(matches!(err, LaunchError::Socket(_)), "{runtime:?}: {err}");
        }
    }
}

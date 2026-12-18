//! AWS SSM Session Manager tunnel: runs `aws ssm start-session` with the AWS-StartPortForwardingSessionToRemoteHost document on a free
//! local port, waits until the plugin says it opened that port, and when the Tunnel is dropped, and when the app exits, panics or is
//! told to stop (kill_all), ends the session on the AWS side (`aws ssm terminate-session`: a stopped CLI or plugin leaves it open on
//! the instance, whose agent stops opening new ones after a dozen) and stops the CLI and the Session Manager plugin it started (they
//! would otherwise keep the port open).
//! Qurry stores no AWS secrets: the AWS CLI uses the user's own config, SSO login or environment. Arguments go as a vector (no shell)
//! and are checked first, so a data source can't add CLI options or document parameters.
use crate::error::{AppError, AppResult};
use crate::store::SsmConfig;
use crate::tunnel::Tunnel;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};
use tokio::process::{Child, Command};

/// Starting a session (credentials, StartSession, the plugin's websocket) usually takes a few seconds
const READY_TIMEOUT: Duration = Duration::from_secs(30);
const INSTALL_CLI: &str = "https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html";
const INSTALL_PLUGIN: &str = "https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-install-plugin.html";
/// How much of the CLI's latest output is kept for the error message
const TAIL: usize = 4096;

/// How long the CLI and the plugin get to end the session on the AWS side before they are killed
const GRACE: Duration = Duration::from_millis(1500);

/// How long the app waits in all for `aws ssm terminate-session` when it exits (kill_all); slower ones finish on their own
const TERMINATE_ON_EXIT: Duration = Duration::from_secs(2);

/// The CLI's line with the session's id, before the plugin starts
const STARTING: &str = "Starting session with SessionId:";
/// The plugin's line when the instance couldn't connect to host:portNumber (it then closes the local connection)
const UNREACHABLE: &str = "Connection to destination port failed";

/// Process groups of the running CLIs (each is its group's leader) and how to end their sessions, for kill_all
static GROUPS: Mutex<Vec<(u32, Ender)>> = Mutex::new(Vec::new());

/// What the CLI and the plugin said that Qurry acts on
#[derive(Default)]
pub(crate) struct Heard {
    /// The session's id, for terminate-session
    id: OnceLock<String>,
    /// How many connections the instance couldn't forward to the database
    unreachable: AtomicUsize,
}

impl Heard {
    fn line(&self, line: &str) {
        if let Some(id) = line.trim().strip_prefix(STARTING).map(str::trim) {
            // Passed as an argument: an id that could pass an option is not used
            if !id.is_empty() && id.len() <= 128 && !id.starts_with('-') && id.chars().all(|c| c.is_ascii_alphanumeric() || "-_.@+=,:".contains(c)) {
                let _ = self.id.set(id.to_string());
            }
        }
        if line.contains(UNREACHABLE) {
            self.unreachable.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Taken before connecting through an SSM tunnel, to tell afterwards whether the instance couldn't reach the database meanwhile
pub(crate) struct Mark(Arc<Heard>, usize);

/// A connect through the tunnel failed. When the plugin said the instance couldn't reach host:port, say that: the driver only saw
/// the connection closed (PostgreSQL: "unexpected response from SSLRequest: 0x00")
pub(crate) async fn connect_error(mark: Option<Mark>, host: &str, port: u16, e: AppError) -> AppError {
    let Some(Mark(heard, before)) = mark else { return e };
    // The server answered: the instance reached it
    if matches!(e, AppError::Db(sqlx::Error::Database(_))) {
        return e;
    }
    // The plugin says it about when it closes the connection: give its line a moment to arrive
    for _ in 0..20 {
        if heard.unreachable.load(Ordering::SeqCst) > before {
            return AppError::Msg(qurry_shared::errors::ssm_unreachable(host, port));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    e
}

/// Ends a session on the AWS side with the CLI that started it (same PATH, profile and region)
#[derive(Clone)]
struct Ender {
    aws: PathBuf,
    path: Option<OsString>,
    /// --profile / --region, as checked by args()
    account: Vec<String>,
    heard: Arc<Heard>,
}

impl Ender {
    /// Starts `aws ssm terminate-session`, once the CLI has said the session's id. In its own process group: it is never stopped
    /// (a slow SSO or assume-role sign-in would leave the session open), not by Qurry and not by the terminal's ⌃C or the app exiting
    fn start(&self) -> Option<std::process::Child> {
        let id = self.heard.id.get()?;
        let mut cmd = std::process::Command::new(&self.aws);
        cmd.args(["ssm", "terminate-session", "--session-id", id]).args(&self.account).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if let Some(p) = &self.path {
            cmd.env("PATH", p);
        }
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        cmd.spawn().ok()
    }
}

/// Waits for the commands until `end` at most; those still running are left to finish
fn finish(cmds: Vec<std::process::Child>, end: Instant) {
    for mut c in cmds {
        while matches!(c.try_wait(), Ok(None)) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The running `aws ssm start-session`. Dropping it ends the session and stops the CLI and everything it started
pub struct Process {
    /// The CLI's pid (its process group) and the CLI itself, until the group is stopped
    child: Mutex<Option<(u32, Child)>>,
    ender: Ender,
}

impl Process {
    fn new(child: Child, ender: Ender) -> Self {
        let child = child.id().map(|pid| {
            GROUPS.lock().unwrap().push((pid, ender.clone()));
            (pid, child)
        });
        Self { child: Mutex::new(child), ender }
    }

    pub(crate) fn mark(&self) -> Mark {
        Mark(self.ender.heard.clone(), self.ender.heard.unreachable.load(Ordering::SeqCst))
    }

    /// The CLI is still running (it exits when the session ends: idle timeout, network, session terminated).
    /// Once it has exited, what is left of its group (a plugin that outlived it holds the port) is stopped right away
    pub(crate) fn alive(&self) -> bool {
        let mut g = self.child.lock().unwrap();
        let Some((pid, c)) = g.as_mut() else { return false };
        if matches!(c.try_wait(), Ok(None)) {
            return true;
        }
        let pid = *pid;
        g.take();
        close(pid, None, &self.ender);
        false
    }

    fn exited(&self) -> bool {
        !self.alive()
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some((pid, child)) = self.child.lock().unwrap().take() {
            close(pid, Some(child), &self.ender);
        }
    }
}

/// The one way a session ends, once (kill_all may have ended it already: then the group is no longer in GROUPS). Forgets the
/// group, starts terminate-session on the AWS side and stops what is left of the group, both at once (the port is free at once;
/// the AWS call doesn't need the CLI or the plugin). The CLI runs session-manager-plugin as its own child, which holds the port,
/// so the whole group is stopped: SIGTERM first, SIGKILL after GRACE (without holding up the caller). A group is only signalled
/// while it has members: a pgid can't be reused until its last member is gone, but after that the number may belong to another
/// program's group. `child` is the CLI when it hasn't been reaped yet
fn close(pid: u32, child: Option<Child>, ender: &Ender) {
    {
        let mut groups = GROUPS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(i) = groups.iter().position(|(p, _)| *p == pid) else { return };
        groups.remove(i);
    }
    let ending = ender.start();
    let ender = ender.clone();
    #[cfg(unix)]
    {
        let mut child = child;
        let mut reap = move || {
            if let Some(c) = child.as_mut() {
                let _ = c.try_wait();
            }
        };
        reap();
        let alive = group_alive(pid);
        if alive {
            signal_group(pid, libc::SIGTERM);
        }
        std::thread::spawn(move || {
            if alive && !wait_group(pid, GRACE, reap) {
                signal_group(pid, libc::SIGKILL);
            }
            reap_or_end(ending, &ender);
        });
    }
    // Elsewhere kill_on_drop stops the CLI only
    #[cfg(not(unix))]
    {
        drop(child);
        std::thread::spawn(move || reap_or_end(ending, &ender));
    }
}

/// After the group stopped: reaps the terminate-session that was started, or starts it when the id line was still in the pipe
/// when the Tunnel closed (the readers read what is left once the group is gone)
fn reap_or_end(ending: Option<std::process::Child>, ender: &Ender) {
    let mut ending = ending;
    for _ in 0..20 {
        if ending.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
        ending = ender.start();
    }
    if let Some(mut c) = ending {
        let _ = c.wait();
    }
}

#[cfg(unix)]
fn group_alive(pid: u32) -> bool {
    unsafe { libc::killpg(pid as libc::pid_t, 0) == 0 }
}

#[cfg(unix)]
fn signal_group(pid: u32, sig: libc::c_int) {
    unsafe { libc::killpg(pid as libc::pid_t, sig) };
}

/// Waits until nothing is left in the group (true) or `within` has passed
#[cfg(unix)]
fn wait_group(pid: u32, within: Duration, mut reap: impl FnMut()) -> bool {
    let end = Instant::now() + within;
    loop {
        reap();
        if !group_alive(pid) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Ends every SSM session and stops its CLI and plugin now. For exit paths where the Tunnels are never dropped: the GUI quitting
/// (the process exits without dropping its state), a panic (abort), a signal, or the TUI relaunching itself after an update. The
/// sessions are terminated at the same time, within TERMINATE_ON_EXIT in all, so quitting stays quick
pub fn kill_all() {
    end_now(std::mem::take(&mut *GROUPS.lock().unwrap_or_else(|e| e.into_inner())));
}

fn end_now(groups: Vec<(u32, Ender)>) {
    let end = Instant::now() + TERMINATE_ON_EXIT;
    let ending = groups.iter().filter_map(|(_, e)| e.start()).collect();
    stop_now(&groups.iter().map(|(p, _)| *p).collect::<Vec<_>>());
    finish(ending, end);
}

/// SIGTERM, a short grace (the app is exiting), then SIGKILL
fn stop_now(groups: &[u32]) {
    #[cfg(unix)]
    {
        // GROUPS only holds CLIs that haven't been reaped, so these pids are still theirs
        for pid in groups {
            signal_group(*pid, libc::SIGTERM);
        }
        for pid in groups {
            if !wait_group(*pid, Duration::from_millis(300), || {}) {
                signal_group(*pid, libc::SIGKILL);
            }
        }
    }
}

/// kill_all on a panic (the release builds abort, so no Drop runs), before the hook already set
pub fn kill_on_panic() {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        kill_all();
        hook(p);
    }));
}

/// Waits for SIGTERM / SIGINT / SIGHUP (an MCP host stopping the server, the terminal closing), stops the SSM processes and exits
pub async fn kill_on_signals() {
    kill_on_signals_after(async {}).await
}

/// kill_on_signals, with `before` run once the signal came and before the tunnels stop (the apps' AppState::cancel_running: its
/// cancels go through them)
pub async fn kill_on_signals_after(before: impl std::future::Future<Output = ()>) {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (signal(SignalKind::terminate()), signal(SignalKind::interrupt()), signal(SignalKind::hangup())) else { return };
        let code = tokio::select! {
            _ = term.recv() => libc::SIGTERM,
            _ = int.recv() => libc::SIGINT,
            _ = hup.recv() => libc::SIGHUP,
        };
        before.await;
        kill_all();
        std::process::exit(128 + code);
    }
    #[cfg(not(unix))]
    drop(before);
}

fn cli_missing() -> AppError {
    AppError::Msg(format!("AWS CLI not found. Install AWS CLI v2 ({INSTALL_CLI}, or brew install awscli), then try again."))
}

/// Opens the tunnel to `host:port` as seen from the target instance (the data source's host/port)
pub async fn open(ssm: &SsmConfig, host: &str, port: u16) -> AppResult<Tunnel> {
    // A GUI app started from the Dock has a short PATH: look where the AWS installers put the CLI and the plugin too
    open_in(&crate::backup::tool_dirs(), ssm, host, port, READY_TIMEOUT).await
}

/// The first `aws` in `dirs`, run with `dirs` as its PATH (the CLI runs session-manager-plugin from PATH)
async fn open_in(dirs: &[PathBuf], ssm: &SsmConfig, host: &str, port: u16, timeout: Duration) -> AppResult<Tunnel> {
    let aws = dirs.iter().map(|d| d.join("aws")).find(|p| p.is_file()).ok_or_else(cli_missing)?;
    open_with(&aws, std::env::join_paths(dirs).ok(), ssm, host, port, timeout).await
}

async fn open_with(aws: &Path, path: Option<OsString>, ssm: &SsmConfig, host: &str, port: u16, timeout: Duration) -> AppResult<Tunnel> {
    let local = free_port()?;
    let mut cmd = Command::new(aws);
    let ender = Ender { aws: aws.to_path_buf(), path: path.clone(), account: account(ssm), heard: Arc::default() };
    cmd.args(args(ssm, host, port, local)?).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    if let Some(p) = path {
        cmd.env("PATH", p);
    }
    #[cfg(unix)]
    cmd.process_group(0);
    // "Text file busy": a file just written (the tests' fake CLI) can't run while a process forked meanwhile still holds it open for
    // writing; that ends at once, so try again shortly
    let mut busy = 0;
    let mut child = loop {
        match cmd.spawn() {
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && busy < 10 => {
                busy += 1;
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            r => {
                break r.map_err(|e| match e.kind() {
                    std::io::ErrorKind::NotFound => cli_missing(),
                    _ => AppError::Msg(format!("Couldn't run the AWS CLI ({}): {e}", aws.display())),
                })?;
            }
        }
    };
    // Read the output for as long as the CLI runs (the plugin writes a line per connection; a full pipe would stop it)
    let tail = Arc::new(Mutex::new(String::new()));
    let heard = ender.heard.clone();
    let readers = [drain(child.stdout.take(), tail.clone(), heard.clone()), drain(child.stderr.take(), tail.clone(), heard)];
    let child = Process::new(child, ender);
    // The plugin prints this once it listens on the port. Until then the port is free (free_port let it go), and another
    // program on this machine could have taken it: a successful connect alone doesn't say the plugin is behind it
    let opened = format!("Port {local} opened for sessionId");
    let deadline = Instant::now() + timeout;
    loop {
        if child.exited() {
            for r in readers {
                let _ = tokio::time::timeout(Duration::from_secs(1), r).await;
            }
            let out = tail.lock().unwrap().clone();
            return Err(AppError::Msg(explain(&out, ssm)));
        }
        if tail.lock().unwrap().contains(&opened) && tokio::net::TcpStream::connect(("127.0.0.1", local)).await.is_ok() {
            return Ok(Tunnel::process(local, child));
        }
        if Instant::now() >= deadline {
            let out = tail.lock().unwrap().clone();
            let last = last_line(&out);
            // The CLI started the session, but the plugin's data channel to the agent never opened
            if last.as_deref().is_some_and(|l| l.starts_with(STARTING)) {
                return Err(AppError::Msg(format!(
                    "The AWS SSM session to {} started, but its data channel didn't open within {}s. Check the instance's SSM agent: it may have too many open sessions (they time out on their own).",
                    ssm.target.trim(),
                    timeout.as_secs()
                )));
            }
            let last = last.map(|l| format!(" Last output: {l}")).unwrap_or_default();
            return Err(AppError::Msg(format!(
                "The AWS SSM session to {} didn't open local port {local} within {}s. Check that the instance is running and connected to Session Manager, and that the region is right.{last}",
                ssm.target.trim(),
                timeout.as_secs()
            )));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn free_port() -> AppResult<u16> {
    Ok(std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port())
}

fn drain(r: Option<impl AsyncRead + Unpin + Send + 'static>, tail: Arc<Mutex<String>>, heard: Arc<Heard>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let Some(r) = r else { return };
        let mut r = BufReader::new(r);
        let mut line = Vec::new();
        while r.read_until(b'\n', &mut line).await.is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&line);
            heard.line(&text);
            let mut t = tail.lock().unwrap();
            t.push_str(&text);
            if t.len() > TAIL {
                let cut = t.len() - TAIL;
                let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(t.len());
                t.drain(..cut);
            }
            line.clear();
        }
    })
}

/// The CLI arguments. Each value is checked: no shell is involved, but a value could still pass another option or document parameter
fn args(ssm: &SsmConfig, host: &str, port: u16, local: u16) -> AppResult<Vec<String>> {
    let target = ssm.target.trim();
    if target.is_empty() {
        return Err(AppError::Msg("Enter the instance id (i-…) for the AWS SSM tunnel (GUI: SSH/SSL tab · TUI: SSM target).".into()));
    }
    let hex = |s: &str, n: std::ops::RangeInclusive<usize>| n.contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !target.strip_prefix("i-").or_else(|| target.strip_prefix("mi-")).is_some_and(|h| hex(h, 8..=17)) {
        return Err(AppError::Msg(format!("AWS SSM target must be an instance id like i-0123456789abcdef0 (or a managed node mi-…), not {target:?}")));
    }
    let (profile, region) = (ssm.profile.trim(), ssm.region.trim());
    if profile.len() > 64 || profile.starts_with('-') || !profile.chars().all(|c| c.is_ascii_alphanumeric() || "_.-@+".contains(c)) {
        return Err(AppError::Msg(format!("AWS profile {profile:?} has characters Qurry doesn't pass on (use letters, digits and _ . - @ +)")));
    }
    if region.len() > 32 || region.starts_with('-') || !region.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-') {
        return Err(AppError::Msg(format!("AWS region {region:?} isn't a region name like us-east-1")));
    }
    let host = host.trim();
    if host.is_empty() || host.starts_with('-') || !host.chars().all(|c| c.is_ascii_alphanumeric() || ".-_".contains(c)) {
        return Err(AppError::Msg(format!("With AWS SSM the database host must be a host name or IPv4 address as seen from the instance, not {host:?}")));
    }
    let mut a: Vec<String> = ["ssm", "start-session", "--target", target, "--document-name", "AWS-StartPortForwardingSessionToRemoteHost", "--parameters"].map(String::from).into();
    a.push(format!("host={host},portNumber={port},localPortNumber={local}"));
    a.extend(account(ssm));
    Ok(a)
}

/// --profile / --region when set (args() checks them)
fn account(ssm: &SsmConfig) -> Vec<String> {
    let mut a = Vec::new();
    for (flag, v) in [("--profile", ssm.profile.trim()), ("--region", ssm.region.trim())] {
        if !v.is_empty() {
            a.extend([flag.to_string(), v.to_string()]);
        }
    }
    a
}

fn last_line(out: &str) -> Option<String> {
    out.lines().map(str::trim).rfind(|l| !l.is_empty()).map(|l| l.chars().take(300).collect())
}

/// The CLI's error, as what to do next. Only the CLI's own last line is ever shown, never the environment
fn explain(out: &str, ssm: &SsmConfig) -> String {
    let profile = ssm.profile.trim();
    let login = if profile.is_empty() { "aws sso login".to_string() } else { format!("aws sso login --profile {profile}") };
    let target = ssm.target.trim();
    let low = out.to_lowercase();
    let has = |s: &str| low.contains(&s.to_lowercase());
    if has("SessionManagerPlugin is not found") || has("session-manager-plugin-not-found") {
        format!("The AWS Session Manager plugin is not installed. Install it (macOS: brew install --cask session-manager-plugin; others: {INSTALL_PLUGIN}), then try again.")
    } else if has("AccessDenied") || has("is not authorized to perform") {
        format!("Access denied: your AWS identity may not start a session on {target}. It needs ssm:StartSession on the instance and on the AWS-StartPortForwardingSessionToRemoteHost document.")
    } else if has("TargetNotConnected") {
        format!("{target} is not connected to Session Manager: it is stopped, in another region than the one used, or its SSM agent is offline. Check the instance id and region.")
    } else if has("sso") && (has("expired") || has("sso login") || has("Error loading SSO Token")) {
        format!("Your AWS SSO session has expired or you haven't signed in. Run: {login} — then try again.")
    } else if has("ExpiredToken") || has("security token included in the request is expired") {
        format!("Your AWS credentials have expired. Refresh them (for SSO run: {login}), then try again.")
    } else if has("Unable to locate credentials") {
        "The AWS CLI found no credentials. Sign in (aws configure sso, then aws sso login) or set a profile in the data source, then try again.".to_string()
    } else if has("config profile") && has("could not be found") {
        format!("AWS profile {profile:?} isn't in your AWS config. Check the name (aws configure list-profiles).")
    } else if has("You must specify a region") {
        "No AWS region: set Region in the data source (or a region in the AWS profile).".to_string()
    } else {
        match last_line(out) {
            Some(l) => format!("aws ssm start-session failed: {l}"),
            None => "aws ssm start-session stopped without saying why.".to_string(),
        }
    }
}

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A fake `aws` that prints what the real CLI prints. "ok" starts a fake plugin (a child, like the real CLI) that listens on
    /// localPortNumber and forwards to host:portNumber; it writes its argv and the pids next to itself, and a line per start to
    /// `starts`. "silent" is "ok" with a plugin that never says it opened the port; "stuck" starts the session but no plugin (the
    /// data channel never opens); "onpath" is "ok" when session-manager-plugin is on its PATH and "plugin" (the real CLI's message)
    /// when it isn't. `ssm terminate-session` writes its argv as a line of `terminated`, and then hangs if `terminate-hangs` exists.
    /// A plugin whose `dead-<its pid>` exists stops forwarding but keeps running and accepting (stop_forwarding). The MCP tests use it too
    const FAKE: &str = include_str!("../tests/fake_aws.py");

    pub(crate) fn fake_aws(dir: &Path, mode: &str) -> std::path::PathBuf {
        let p = dir.join("aws");
        // An absolute interpreter: some tests give the CLI a PATH without python3
        let python = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).map(|d| d.join("python3")).find(|p| p.is_file()).expect("python3 on PATH");
        let script = FAKE.replace("@MODE@", mode).replacen("/usr/bin/env python3", &python.to_string_lossy(), 1);
        std::fs::write(&p, script).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    fn cfg() -> SsmConfig {
        SsmConfig { enabled: true, profile: "dev".into(), region: "ap-northeast-2".into(), target: "i-0123456789abcdef0".into() }
    }

    /// Alive and not a zombie (a killed child stays a zombie until it is reaped)
    fn alive(pid: &str) -> bool {
        let o = std::process::Command::new("ps").args(["-o", "stat=", "-p", pid]).output().unwrap();
        let s = String::from_utf8_lossy(&o.stdout);
        !s.trim().is_empty() && !s.trim().starts_with('Z')
    }

    pub(crate) async fn gone(dir: &Path) {
        let pids = std::fs::read_to_string(dir.join("pids")).unwrap();
        for _ in 0..50 {
            if !pids.split_whitespace().any(alive) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("still running after drop: {pids}");
    }

    async fn open_fake(mode: &str, host: &str, port: u16, timeout: Duration) -> (tempfile::TempDir, AppResult<Tunnel>) {
        let dir = tempfile::tempdir().unwrap();
        let aws = fake_aws(dir.path(), mode);
        let t = open_with(&aws, None, &cfg(), host, port, timeout).await;
        (dir, t)
    }

    /// An open tunnel through the fake aws (to 127.0.0.1:9), for the app tests. Keep the folder until it is gone
    pub(crate) async fn fake_tunnel() -> (tempfile::TempDir, Tunnel) {
        fake_tunnel_to(9).await
    }

    /// An open tunnel through the fake aws to 127.0.0.1:`port`
    pub(crate) async fn fake_tunnel_to(port: u16) -> (tempfile::TempDir, Tunnel) {
        let (dir, t) = open_fake("ok", "127.0.0.1", port, Duration::from_secs(10)).await;
        (dir, t.expect("fake tunnel"))
    }

    /// The plugin's pid. The plugin may say the port is open before its CLI has written the pid (a loaded runner), so wait for it
    fn plugin_pid(dir: &Path) -> String {
        for _ in 0..100 {
            let pids = std::fs::read_to_string(dir.join("pids")).unwrap_or_default();
            if let Some(p) = pids.split_whitespace().nth(1) {
                return p.to_string();
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("a running plugin");
    }

    /// The fake's session stops forwarding while its CLI and plugin run on and accept connections (FAKE: dead-<plugin pid>)
    pub(crate) fn stop_forwarding(dir: &Path) {
        let plugin = plugin_pid(dir);
        std::fs::write(dir.join(format!("dead-{plugin}")), "").unwrap();
    }

    /// The fake's connections open now stall (nothing goes either way) until release_forwarding, while new ones go through: a
    /// session that is slow, not gone, through a tunnel that works (FAKE: hold-<plugin pid>)
    pub(crate) fn hold_forwarding(dir: &Path) {
        let plugin = plugin_pid(dir);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
        std::fs::write(dir.join(format!("hold-{plugin}")), now.to_string()).unwrap();
    }

    pub(crate) fn release_forwarding(dir: &Path) {
        let plugin = plugin_pid(dir);
        std::fs::remove_file(dir.join(format!("hold-{plugin}"))).unwrap();
    }

    #[tokio::test]
    async fn forwards_through_the_cli_and_stops_it_on_drop() {
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = echo.accept().await {
                tokio::spawn(async move {
                    let (mut r, mut w) = s.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
        let (dir, t) = open_fake("ok", "127.0.0.1", echo_port, Duration::from_secs(10)).await;
        let t = t.expect("tunnel");
        let argv: Vec<String> = serde_json::from_str(&std::fs::read_to_string(dir.path().join("argv.json")).unwrap()).unwrap();
        let params = format!("host=127.0.0.1,portNumber={echo_port},localPortNumber={}", t.local_port);
        assert_eq!(
            argv,
            ["ssm", "start-session", "--target", "i-0123456789abcdef0", "--document-name", "AWS-StartPortForwardingSessionToRemoteHost", "--parameters", &params, "--profile", "dev", "--region", "ap-northeast-2"]
        );
        // Several connections at once, like a pool
        for _ in 0..3 {
            let mut s = tokio::net::TcpStream::connect(("127.0.0.1", t.local_port)).await.unwrap();
            s.write_all(b"ping").await.unwrap();
            let mut buf = [0u8; 4];
            tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf)).await.expect("the fake forwards within 5s").unwrap();
            assert_eq!(&buf, b"ping");
        }
        let port = t.local_port;
        drop(t);
        gone(dir.path()).await;
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "the port is closed with the plugin");
        assert_eq!(terminated(dir.path()).await, [TERMINATED], "the session is ended on the AWS side");
    }

    /// terminate-session with the session id the CLI printed, and the data source's profile and region
    const TERMINATED: [&str; 8] = ["ssm", "terminate-session", "--session-id", "qurry-test-0123456789abcdef", "--profile", "dev", "--region", "ap-northeast-2"];

    /// The terminate-session calls of the fake, once at least one has been written (or after 5s)
    async fn terminated(dir: &Path) -> Vec<Vec<String>> {
        for _ in 0..50 {
            if let Some(s) = std::fs::read_to_string(dir.join("terminated")).ok().filter(|s| s.ends_with('\n')) {
                return s.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Vec::new()
    }

    /// A group of its own with only a `sleep` in it (reaped when it ends), registered like a CLI, and how to end its session
    /// through the fake aws in `dir`. Needs no local port
    fn sleeping_group(dir: &Path) -> (u32, Ender) {
        let mut cmd = std::process::Command::new("sleep");
        cmd.arg("60");
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let mut c = cmd.spawn().unwrap();
        let pid = c.id();
        std::thread::spawn(move || c.wait());
        let ender = Ender { aws: fake_aws(dir, "ok"), path: None, account: account(&cfg()), heard: Arc::default() };
        GROUPS.lock().unwrap().push((pid, ender.clone()));
        (pid, ender)
    }

    fn take_group(pid: u32) -> Vec<(u32, Ender)> {
        let mut g = GROUPS.lock().unwrap();
        let (mine, rest) = std::mem::take(&mut *g).into_iter().partition(|(p, _)| *p == pid);
        *g = rest;
        mine
    }

    const STARTED: &str = "Starting session with SessionId: qurry-test-0123456789abcdef\n";

    /// After kill_all a Tunnel dropped later (its state outlived the exit path) ends nothing a second time
    #[tokio::test]
    async fn a_close_after_kill_all_does_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (pid, ender) = sleeping_group(dir.path());
        ender.heard.line(STARTED);
        end_now(take_group(pid));
        assert_eq!(terminated(dir.path()).await, [TERMINATED]);
        close(pid, None, &ender);
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(terminated(dir.path()).await.len(), 1, "no second terminate-session");
    }

    /// Dropped before the CLI's id line was read: the session is still ended once the line arrives (the readers drain the pipe
    /// after the group is gone)
    #[tokio::test]
    async fn a_close_before_the_id_was_read_still_terminates() {
        let dir = tempfile::tempdir().unwrap();
        let (pid, ender) = sleeping_group(dir.path());
        close(pid, None, &ender);
        assert!(!dir.path().join("terminated").exists());
        ender.heard.line(STARTED);
        assert_eq!(terminated(dir.path()).await, [TERMINATED]);
        assert!(!in_groups(pid));
    }

    /// On quit kill_all waits at most TERMINATE_ON_EXIT, and a terminate-session still running (a slow SSO sign-in) is left to
    /// finish in its own process group instead of being killed
    #[tokio::test]
    async fn kill_all_leaves_a_slow_terminate_running() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("terminate-hangs"), "").unwrap();
        let (pid, ender) = sleeping_group(dir.path());
        ender.heard.line(STARTED);
        let start = Instant::now();
        end_now(take_group(pid));
        let took = start.elapsed();
        assert!(took >= TERMINATE_ON_EXIT - Duration::from_millis(100) && took < TERMINATE_ON_EXIT + Duration::from_secs(1), "{took:?}");
        assert_eq!(terminated(dir.path()).await, [TERMINATED]);
        let t: libc::pid_t = std::fs::read_to_string(dir.path().join("terminate-pid")).unwrap().parse().unwrap();
        let (running, group) = unsafe { (libc::kill(t, 0) == 0, libc::getpgid(t)) };
        unsafe { libc::kill(t, libc::SIGKILL) };
        assert!(running, "the slow terminate-session was killed");
        assert_eq!(group, t, "in its own process group");
        assert!(unsafe { libc::killpg(pid as libc::pid_t, 0) } != 0, "the CLI's group is stopped");
    }

    /// Disconnecting the data source (drop_pool) ends the session on the AWS side
    #[tokio::test]
    async fn disconnect_terminates_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let (fake, t) = fake_tunnel().await;
        st.tunnels.write().await.insert("src".into(), t);
        st.disconnect("src".into()).await.unwrap();
        gone(fake.path()).await;
        assert_eq!(terminated(fake.path()).await, [TERMINATED]);
    }

    /// Quitting doesn't wait long for AWS: kill_all ends the sessions together, within TERMINATE_ON_EXIT, and stops the groups
    #[tokio::test]
    async fn kill_all_is_quick_when_terminate_hangs() {
        let (dir, t) = open_fake("ok", "127.0.0.1", 9, Duration::from_secs(10)).await;
        let t = t.expect("tunnel");
        std::fs::write(dir.path().join("terminate-hangs"), "").unwrap();
        let cli = cli_pid(dir.path());
        // Only this test's group: kill_all would stop the other tests' tunnels too
        let mine: Vec<_> = {
            let mut g = GROUPS.lock().unwrap();
            let (mine, rest) = std::mem::take(&mut *g).into_iter().partition(|(p, _)| *p == cli);
            *g = rest;
            mine
        };
        assert_eq!(mine.len(), 1);
        let start = Instant::now();
        end_now(mine);
        let took = start.elapsed();
        assert!(took >= TERMINATE_ON_EXIT - Duration::from_millis(100) && took < TERMINATE_ON_EXIT + Duration::from_secs(1), "{took:?}");
        gone(dir.path()).await;
        assert_eq!(terminated(dir.path()).await, [TERMINATED]);
        // Left running by kill_all
        let pid: libc::pid_t = std::fs::read_to_string(dir.path().join("terminate-pid")).unwrap().parse().unwrap();
        unsafe { libc::kill(pid, libc::SIGKILL) };
        std::mem::forget(t);
    }

    /// The instance couldn't reach host:port (General tab pointing at a local port): the plugin says so and closes the connection,
    /// and the connect error says what Host and Port mean with SSM instead of the driver's "unexpected response from SSLRequest: 0x00"
    #[tokio::test]
    async fn an_unreachable_database_says_what_host_and_port_are() {
        let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let (_dir, t) = open_fake("ok", "127.0.0.1", closed, Duration::from_secs(10)).await;
        let t = t.expect("tunnel");
        let c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "a", "kind": "postgres", "host": "127.0.0.1", "port": closed, "user": "u" })).unwrap();
        let mark = t.ssm_mark();
        let e = crate::db::connect_via(&c, None, Some(t.local_port)).await.err().expect("nothing behind it");
        let raw = e.to_string();
        let e = connect_error(mark, &c.host, c.port, e).await.to_string();
        assert_eq!(e, qurry_shared::errors::ssm_unreachable("127.0.0.1", closed), "driver said: {raw}");
        // Not said for a failure after an earlier one (the count moved before the mark), nor without SSM.
        // The driver may have opened more than one connection: let their late lines arrive before taking the mark
        let heard = || t.ssm_mark().unwrap().1;
        let mut last = heard();
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let now = heard();
            if now == last {
                break;
            }
            last = now;
        }
        let mark = t.ssm_mark();
        let e = connect_error(mark, &c.host, c.port, AppError::Msg("password authentication failed".into())).await.to_string();
        assert_eq!(e, "password authentication failed");
        assert_eq!(connect_error(None, "h", 1, AppError::Msg("x".into())).await.to_string(), "x");
    }

    /// The session started but the plugin never opened the port (the instance's agent has too many sessions): the error says so,
    /// and the session is ended on the AWS side
    #[tokio::test]
    async fn a_session_stuck_at_starting_says_so_and_is_terminated() {
        // Long enough for the fake CLI to say "Starting session" on a loaded machine (with 2 s it sometimes hadn't yet, and the
        // error was the one for a session that never started)
        let (dir, t) = open_fake("stuck", "db.internal", 5432, Duration::from_secs(5)).await;
        let e = t.err().unwrap().to_string();
        assert_eq!(
            e,
            "The AWS SSM session to i-0123456789abcdef0 started, but its data channel didn't open within 5s. Check the instance's SSM agent: it may have too many open sessions (they time out on their own)."
        );
        gone(dir.path()).await;
        assert_eq!(terminated(dir.path()).await, [TERMINATED]);
    }

    /// Something listening on the port is not enough: the plugin has to say it opened it (another local program could hold it)
    #[tokio::test]
    async fn waits_for_the_plugin_to_open_the_port() {
        let (dir, t) = open_fake("silent", "127.0.0.1", 9, Duration::from_secs(3)).await;
        let e = t.err().expect("not ready without the plugin's line").to_string();
        assert!(e.contains("didn't open local port") && e.contains("Last output: Waiting for connections"), "{e}");
        gone(dir.path()).await;
        assert_eq!(terminated(dir.path()).await, [TERMINATED], "a failed start ends its session too");
    }

    /// A tunnel whose CLI has exited says so (ensure_pool then opens it again), and stop_now (kill_all) stops a CLI and its plugin
    #[tokio::test]
    async fn notices_a_stopped_cli_and_stops_groups_now() {
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = echo.local_addr().unwrap().port();
        let (dir, t) = open_fake("ok", "127.0.0.1", port, Duration::from_secs(10)).await;
        let t = t.expect("tunnel");
        assert!(t.alive());
        let pids = std::fs::read_to_string(dir.path().join("pids")).unwrap();
        let cli: u32 = pids.split_whitespace().next().unwrap().parse().unwrap();
        stop_now(&[cli]);
        gone(dir.path()).await;
        for _ in 0..50 {
            if !t.alive() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!t.alive(), "the exited CLI is noticed");
    }

    fn cli_pid(dir: &Path) -> u32 {
        std::fs::read_to_string(dir.join("pids")).unwrap().split_whitespace().next().unwrap().parse().unwrap()
    }

    fn in_groups(pid: u32) -> bool {
        GROUPS.lock().unwrap().iter().any(|(p, _)| *p == pid)
    }

    /// A CLI that exited (here: a failed start) is forgotten, so kill_all never signals its pid, which may be reused by then
    #[tokio::test]
    async fn a_failed_start_leaves_no_group_behind() {
        for mode in ["early", "sso", "plugin"] {
            let (dir, t) = open_fake(mode, "db.internal", 5432, Duration::from_secs(10)).await;
            assert!(t.is_err(), "{mode}");
            assert!(!in_groups(cli_pid(dir.path())), "{mode}: the exited CLI's pid is still kept for kill_all");
            assert!(!dir.path().join("terminated").exists(), "{mode}: no session, nothing to terminate");
        }
    }

    /// The CLI dies but its plugin lives on (a crash, an OOM kill): the plugin still holds the forward to the database. Noticing the
    /// exit stops the rest of the group and forgets the pid; dropping the Tunnel afterwards signals nothing
    #[tokio::test]
    async fn a_plugin_that_outlives_its_cli_is_stopped() {
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        let (dir, t) = open_fake("ok", "127.0.0.1", echo_port, Duration::from_secs(10)).await;
        let t = t.expect("tunnel");
        let cli = cli_pid(dir.path());
        assert!(in_groups(cli));
        unsafe { libc::kill(cli as libc::pid_t, libc::SIGKILL) };
        for _ in 0..50 {
            if !t.alive() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(!t.alive());
        assert!(!in_groups(cli), "the exited CLI's pid is forgotten");
        gone(dir.path()).await;
        let port = t.local_port;
        drop(t);
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err(), "nothing forwards on the port any more");
    }

    /// `open` finds aws in the tool folders and gives the CLI those folders as PATH, where it finds session-manager-plugin
    #[tokio::test]
    async fn finds_the_cli_and_the_plugin_in_the_tool_folders() {
        let dir = tempfile::tempdir().unwrap();
        fake_aws(dir.path(), "onpath");
        let e = open_in(&[dir.path().to_path_buf()], &cfg(), "127.0.0.1", 9, Duration::from_secs(10)).await.err().expect("no plugin yet").to_string();
        assert!(e.contains("brew install --cask session-manager-plugin"), "{e}");
        let plugin = dir.path().join("session-manager-plugin");
        std::fs::write(&plugin, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let t = open_in(&[dir.path().join("empty"), dir.path().to_path_buf()], &cfg(), "127.0.0.1", 9, Duration::from_secs(10)).await.expect("tunnel");
        drop(t);
        gone(dir.path()).await;
        let empty = tempfile::tempdir().unwrap();
        let e = open_in(&[empty.path().to_path_buf()], &cfg(), "db", 5432, Duration::from_secs(5)).await.err().unwrap().to_string();
        assert!(e.contains("AWS CLI not found") && e.contains(INSTALL_CLI), "{e}");
    }

    #[tokio::test]
    async fn empty_target_is_an_error_not_a_direct_connection() {
        let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "a", "kind": "postgres", "host": "localhost", "port": 5432, "user": "u" })).unwrap();
        c.ssm = Some(SsmConfig { target: " ".into(), ..cfg() });
        assert!(c.tunneled());
        let e = crate::app::connect_config(&c, None, None).await.err().unwrap().to_string();
        assert!(e.contains("Enter the instance id"), "{e}");
    }

    #[tokio::test]
    async fn cli_missing_says_how_to_install() {
        let dir = tempfile::tempdir().unwrap();
        let e = open_with(&dir.path().join("aws"), None, &cfg(), "db", 5432, Duration::from_secs(5)).await.err().unwrap().to_string();
        assert!(e.contains("AWS CLI not found") && e.contains(INSTALL_CLI), "{e}");
    }

    #[tokio::test]
    async fn cli_errors_say_what_to_do() {
        for (mode, want) in [
            ("plugin", "brew install --cask session-manager-plugin"),
            ("sso", "Run: aws sso login --profile dev"),
            ("early", "i-0123456789abcdef0 is not connected to Session Manager"),
        ] {
            let (_dir, t) = open_fake(mode, "db.internal", 5432, Duration::from_secs(10)).await;
            let e = t.err().expect(mode).to_string();
            assert!(e.contains(want), "{mode}: {e}");
        }
    }

    #[tokio::test]
    async fn times_out_and_stops_the_cli() {
        let start = Instant::now();
        let (dir, t) = open_fake("hang", "db.internal", 5432, Duration::from_secs(3)).await;
        let e = t.err().unwrap().to_string();
        assert!(e.contains("didn't open local port") && e.contains("within 3s"), "{e}");
        assert!(start.elapsed() < Duration::from_secs(8));
        gone(dir.path()).await;
    }

    #[test]
    fn values_that_could_pass_options_are_refused() {
        let ok = args(&cfg(), "mydb.cluster-abc.ap-northeast-2.rds.amazonaws.com", 5432, 40000).unwrap();
        assert_eq!(ok[7], "host=mydb.cluster-abc.ap-northeast-2.rds.amazonaws.com,portNumber=5432,localPortNumber=40000");
        let no_profile = args(&SsmConfig { profile: String::new(), region: String::new(), ..cfg() }, "10.0.1.5", 3306, 1).unwrap();
        assert_eq!(no_profile.len(), 8, "empty profile / region leave the CLI's defaults: {no_profile:?}");
        assert!(args(&SsmConfig { target: "mi-0123456789abcdef0".into(), ..cfg() }, "db", 1, 1).is_ok());
        for target in ["", "i-xyz", "i-0123", "i-0123456789abcdef0 --debug", "--debug", "I-0123456789ABCDEF0"] {
            assert!(args(&SsmConfig { target: target.into(), ..cfg() }, "db", 1, 1).is_err(), "{target}");
        }
        for profile in ["--debug", "a b", "a;rm", "x\ny"] {
            assert!(args(&SsmConfig { profile: profile.into(), ..cfg() }, "db", 1, 1).is_err(), "{profile}");
        }
        for region in ["US-EAST-1", "--endpoint-url", "us east"] {
            assert!(args(&SsmConfig { region: region.into(), ..cfg() }, "db", 1, 1).is_err(), "{region}");
        }
        for host in ["", "db,portNumber=22", "db=x", "-db", "a b", "::1"] {
            assert!(args(&cfg(), host, 1, 1).is_err(), "{host}");
        }
    }

    /// The real CLI's messages (AWS CLI v2) → what to do
    #[test]
    fn explains_the_cli_messages() {
        let c = cfg();
        let cases = [
            ("\nThe SSO session associated with this profile has expired or is otherwise invalid. To refresh this SSO session run aws sso login with the corresponding profile.\n", "Run: aws sso login --profile dev"),
            ("Error loading SSO Token: Token for my-sso does not exist", "Run: aws sso login --profile dev"),
            ("An error occurred (AccessDeniedException) when calling the StartSession operation: User: arn:aws:sts::123456789012:assumed-role/dev/me is not authorized to perform: ssm:StartSession on resource: arn:aws:ec2:ap-northeast-2:123456789012:instance/i-0123456789abcdef0", "Access denied"),
            ("An error occurred (ExpiredTokenException) when calling the StartSession operation: The security token included in the request is expired", "credentials have expired"),
            ("\nUnable to locate credentials. You can configure credentials by running \"aws configure\".\n", "found no credentials"),
            ("\nThe config profile (dev) could not be found\n", "isn't in your AWS config"),
            ("\nYou must specify a region. You can also configure your region by running \"aws configure\".\n", "No AWS region"),
            ("\nAn error occurred (InvalidInstanceId) when calling the StartSession operation: \n", "failed: An error occurred (InvalidInstanceId)"),
            // aws-cli 2.x on this machine, without credentials / config
            ("aws: [ERROR]: Error loading SSO Token: Token for my-sso does not exist\n", "Run: aws sso login --profile dev"),
            ("aws: [ERROR]: An error occurred (NoCredentials): Unable to locate credentials. You can configure credentials by running \"aws login\".\n", "found no credentials"),
            ("aws: [ERROR]: The config profile (nope) could not be found\n", "isn't in your AWS config"),
            ("aws: [ERROR]: An error occurred (NoRegion): You must specify a region. You can also configure your region by running \"aws configure\".\n", "No AWS region"),
        ];
        for (out, want) in cases {
            let e = explain(out, &c);
            assert!(e.contains(want), "{out}\n→ {e}");
        }
        assert!(explain("", &SsmConfig { profile: String::new(), ..c.clone() }).contains("without saying why"));
        assert!(explain("Token has expired and refresh failed sso", &SsmConfig { profile: String::new(), ..c }).contains("Run: aws sso login —"));
    }

    #[tokio::test]
    async fn both_tunnels_on_is_refused() {
        let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "a", "kind": "postgres", "host": "db.internal", "port": 5432, "user": "u",
            "ssh": { "enabled": true, "host": "bastion", "user": "me" } })).unwrap();
        c.ssm = Some(cfg());
        let e = crate::app::connect_config(&c, None, None).await.err().unwrap().to_string();
        assert!(e.contains("choose one"), "{e}");
    }

    /// Fake aws forwarding to a real PostgreSQL, through AppState as the apps use it: Test, connect, query, disconnect.
    /// Run: QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres cargo test -p qurry-core ssm_tunnel_end_to_end -- --ignored
    #[tokio::test]
    #[ignore]
    async fn ssm_tunnel_end_to_end() {
        let Some(pg) = crate::testenv::pg().map(|s| s.cfg) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "ssm", "kind": "postgres", "host": &pg.host, "port": pg.port, "user": &pg.user, "database": &pg.database })).unwrap();
        c.ssm = Some(cfg());
        let msg = st.test_connection(c.clone(), None, None).await.expect("test via ssm");
        assert!(msg.starts_with("PostgreSQL") && msg.contains("(via AWS SSM i-0123456789abcdef0)"), "{msg}");
        gone(fake.path()).await;
        // The Schemas tab of the unsaved source lists through a session of its own, ended after
        assert!(st.form_databases(c.clone(), None, None).await.expect("databases via ssm").contains(&pg.database));
        gone(fake.path()).await;
        let saved = st.save_connection(c, None, None).await.unwrap();
        st.connect(saved.id.clone()).await.expect("connect via ssm");
        let r = st.run_query(saved.id.clone(), "select count(*) from generate_series(1, 1000)".into(), Some(10), None).await.unwrap();
        assert_eq!(r.rows[0][0], serde_json::Value::from(1000));
        let argv = std::fs::read_to_string(fake.path().join("argv.json")).unwrap();
        assert!(argv.contains(&format!("host={},portNumber={}", pg.host, pg.port)), "{argv}");
        // One SSM session for the source, however many databases are opened, also when they are opened at the same time
        for db in ["qurry_ssm_a", "qurry_ssm_b"] {
            let _ = st.run_query(saved.id.clone(), format!("create database {db}"), None, None).await;
        }
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        let before = starts();
        let open = |db: &str| st.list_schemas(format!("{}::{db}", saved.id));
        let (a, b, warmed) = tokio::join!(open("qurry_ssm_a"), open("qurry_ssm_b"), st.warm_search_cache(saved.id.clone()));
        a.unwrap();
        b.unwrap();
        warmed.unwrap();
        assert!(st.pools.read().await.len() >= 3, "the default DB and the two new ones");
        assert_eq!(st.tunnels.read().await.len(), 1, "one tunnel for the source");
        assert_eq!(starts(), before, "no other aws CLI was started");
        // The CLI stops (idle timeout): the next uses open the session again (once, though they come together) instead of
        // connecting to a dead port
        let cli: u32 = std::fs::read_to_string(fake.path().join("pids")).unwrap().split_whitespace().next().unwrap().parse().unwrap();
        stop_now(&[cli]);
        gone(fake.path()).await;
        let targets = [saved.id.clone(), format!("{}::qurry_ssm_a", saved.id), format!("{}::qurry_ssm_b", saved.id), format!("{}::qurry_ssm_a", saved.id)];
        let pools = futures::future::join_all(targets.iter().map(|t| crate::app::ensure_pool(&st, t))).await;
        for p in pools {
            assert!(p.expect("pool").server_version().await.is_ok());
        }
        assert_eq!(starts(), before + 1, "one new session");
        assert_eq!(st.tunnels.read().await.len(), 1);
        // A missing database opened together with the default one fails alone, and the session stays for the next try
        crate::app::drop_pool(&st, &saved.id).await;
        gone(fake.path()).await;
        let missing = format!("{}::qurry_ssm_no_such_db", saved.id);
        let (bad, good) = tokio::join!(crate::app::ensure_pool(&st, &missing), crate::app::ensure_pool(&st, &saved.id));
        let bad = bad.err().expect("missing db").to_string();
        assert!(bad.contains("does not exist"), "{bad}");
        assert!(good.expect("the default db connects").server_version().await.is_ok());
        assert!(crate::app::ensure_pool(&st, &missing).await.is_err());
        assert_eq!(starts(), before + 2, "one session for both, kept after the failed database");
        crate::app::drop_pool(&st, &saved.id).await;
        for db in ["qurry_ssm_a", "qurry_ssm_b"] {
            let _ = st.run_query(saved.id.clone(), format!("drop database if exists {db} with (force)"), None, None).await;
        }
        st.disconnect(saved.id).await.unwrap();
        gone(fake.path()).await;
    }

    /// A session that stops forwarding while the CLI runs on (sleep, a network change, the session ended on the AWS side): the
    /// connect that times out through it opens the tunnel again and the call goes on — with an open pool (the MCP query), a new
    /// database (callers together open one new session) and a new console. A recovered call takes one timeout plus a new session
    /// and a connect. A database that doesn't answer through the new tunnel either is reported once, naming the instance.
    /// Run on its own (it changes PATH): QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres cargo test -p qurry-core dead_ssm_tunnel -- --ignored
    #[tokio::test]
    #[ignore]
    async fn dead_ssm_tunnel_is_opened_again_once() {
        let Some(pg) = crate::testenv::pg().map(|s| s.cfg) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let source = |host: &str, port: u16| {
            let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "ssm-dead", "kind": "postgres", "host": host, "port": port, "user": &pg.user, "database": &pg.database })).unwrap();
            c.ssm = Some(cfg());
            c
        };
        let id = st.save_connection(source(&pg.host, pg.port), None, None).await.unwrap().id;
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        let one = |id: String| st.run_read_only(id, "select 1".into(), 1);
        let recovered = |t: Instant| {
            let took = t.elapsed();
            println!("recovered in {took:?}");
            assert!(took >= Duration::from_secs(10) && took < Duration::from_secs(14), "one timeout, a new session and a connect: {took:?}");
        };

        // An open pool: the MCP query goes on through a new session, and the old CLI is stopped
        one(id.clone()).await.expect("connects");
        assert_eq!(starts(), 1);
        let old = std::fs::read_to_string(fake.path().join("pids")).unwrap();
        stop_forwarding(fake.path());
        let t = Instant::now();
        one(id.clone()).await.expect("recovers in the same call");
        recovered(t);
        assert_eq!(starts(), 2);
        assert!(!old.split_whitespace().any(alive), "the old session's CLI and plugin are stopped: {old}");
        assert_eq!(st.tunnels.read().await.len(), 1);

        // New connects (databases not open yet: the default one is, under both its ids) that time out together: one new
        // session, all of them connect
        let _ = st.run_query(id.clone(), "create database qurry_ssm_dead".into(), None, None).await;
        stop_forwarding(fake.path());
        let targets = [format!("{id}::template1"), format!("{id}::qurry_ssm_dead"), format!("{id}::template1")];
        let t = Instant::now();
        for p in futures::future::join_all(targets.iter().map(|t| crate::app::ensure_pool(&st, t))).await {
            assert!(p.expect("reconnects").server_version().await.is_ok());
        }
        recovered(t);
        assert_eq!(starts(), 3, "one new session for the callers together");

        // A new console after the session died
        stop_forwarding(fake.path());
        let t = Instant::now();
        st.run_query(id.clone(), "select 1".into(), None, Some("dead-ssm-tab".into())).await.expect("a new console reconnects");
        recovered(t);
        assert_eq!(starts(), 4);

        // A console's transaction through a tunnel that carries nothing any more doesn't keep it: nothing reaches that transaction.
        // The tunnel gets 5s instead of 2s to answer then, so a slow one isn't closed with the transaction
        st.run_query(id.clone(), "begin".into(), None, Some("dead-ssm-tab".into())).await.expect("begin");
        stop_forwarding(fake.path());
        let t = Instant::now();
        one(id.clone()).await.expect("recovers though a console had a transaction open");
        let took = t.elapsed();
        println!("recovered with a transaction open in {took:?}");
        assert!(took >= Duration::from_secs(15) && took < Duration::from_secs(17), "one timeout, a 5s check, a new session and a connect: {took:?}");
        assert_eq!(starts(), 5);
        assert!(!st.sessions.read().await.contains_key("dead-ssm-tab"), "the dead console session is gone");

        // A console's result left paged (cursor open) when the session dies: housekeeping closing that cursor gives up after 5s
        // instead of holding the console forever, and the next query recovers
        let tab = Some("dead-ssm-cursor".to_string());
        let r = st.run_query(id.clone(), "select g from generate_series(1, 100000) g".into(), Some(10), tab.clone()).await.expect("paged");
        assert_eq!(r.rows.len(), 10);
        let s = st.sessions.read().await.get("dead-ssm-cursor").expect("console session").session.clone();
        stop_forwarding(fake.path());
        let t = Instant::now();
        let closing = tokio::spawn(async move {
            let at = Instant::now();
            s.lock().await.close_idle_cursor(Duration::ZERO).await;
            at.elapsed()
        });
        one(id.clone()).await.expect("recovers while housekeeping closes the cursor");
        recovered(t);
        let held = closing.await.unwrap();
        assert!(held < Duration::from_secs(7), "the cursor close gives the console up: {held:?}");
        assert_eq!(starts(), 6);
        st.run_query(id.clone(), "select 1".into(), None, tab).await.expect("the console runs again");
        st.disconnect(id.clone()).await.unwrap();
        gone(fake.path()).await;

        // A tunnel that works while new connects are slow (here the startup script waits for a lock that the running statement
        // holds): the timeout keeps the tunnel and the statement running through it (an import, a restore, a write)
        let mut slow = source(&pg.host, pg.port);
        slow.options.startup_script = "select pg_advisory_lock_shared(7702100); select pg_advisory_unlock_shared(7702100)".into();
        slow.id = id.clone();
        st.save_connection(slow, None, None).await.unwrap();
        one(id.clone()).await.expect("connects");
        let before = starts();
        let crate::db::Pool::Pg(pool) = crate::app::ensure_pool(&st, &id).await.unwrap() else { panic!("pg") };
        let mut job = pool.acquire().await.unwrap();
        // The pool's other connections are in use too, so the next query needs a new one
        let mut held = vec![];
        while pool.num_idle() > 0 {
            held.push(pool.acquire().await.unwrap());
        }
        let running = tokio::spawn(async move { sqlx::query("select pg_advisory_xact_lock(7702100), pg_sleep(13)").execute(&mut *job).await.map(|_| ()) });
        tokio::time::sleep(Duration::from_millis(300)).await;
        let t = Instant::now();
        let e = one(id.clone()).await.expect_err("no connection within the timeout").to_string();
        assert!(e.contains("though the AWS SSM tunnel (instance i-0123456789abcdef0) answers") && e.contains("startup script"), "{e}");
        assert!(t.elapsed() < Duration::from_secs(12), "one timeout: {:?}", t.elapsed());
        running.await.unwrap().expect("the running statement goes on");
        assert_eq!(starts(), before, "no new session");
        drop(held);
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;

        // A database that doesn't answer through a new session either: one retry, one error for the callers together
        let silent = crate::app::tests::silent_server().await;
        let id = st.save_connection(source("127.0.0.1", silent), None, None).await.unwrap().id;
        let before = starts();
        let t = Instant::now();
        let st = &st;
        let r = futures::future::join_all([id.clone(), format!("{id}::db1"), id.clone()].map(|t| async move { crate::app::ensure_pool(st, &t).await.err().map(|e| e.to_string()) })).await;
        for e in r {
            let e = e.expect("times out");
            assert!(e.contains("through the AWS SSM tunnel (instance i-0123456789abcdef0)") && e.contains("also after Qurry opened the tunnel again") && !e.contains("VPN"), "{e}");
        }
        assert_eq!(starts(), before + 2, "the first session and one new one");
        assert!(t.elapsed() < Duration::from_secs(25), "two timeouts, not one per caller: {:?}", t.elapsed());
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// A console (or table tab) whose session is open when the SSM session dies while the CLI runs on (sleep, a network change):
    /// after it sat unused, its next run checks the session first instead of sending the statement into a tunnel that carries
    /// nothing, and goes on through a new tunnel; with a transaction open it says the transaction is lost and runs nothing. A
    /// statement already waiting there ends when Cancel or the keep-alive finds the tunnel dead; it is never run again.
    /// Run on its own (it changes PATH): QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres cargo test -p qurry-core dead_ssm_console -- --ignored
    #[tokio::test]
    #[ignore]
    async fn dead_ssm_console_recovers_or_says_why() {
        use crate::app::tests::age_session;
        let Some(pg) = crate::testenv::pg().map(|s| s.cfg) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "ssm-console", "kind": "postgres", "host": &pg.host, "port": pg.port, "user": &pg.user, "database": &pg.database })).unwrap();
        c.ssm = Some(cfg());
        let id = st.save_connection(c.clone(), None, None).await.unwrap().id;
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        let run = |sql: &str, tab: &str| tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), sql.into(), None, Some(tab.into())));
        let lost = |e: &str| e.starts_with("The connection through the AWS SSM tunnel (instance i-0123456789abcdef0) closed — connection lost");

        // A console that sat unused: checked (5s), the tunnel too (2s), then a new tunnel and session, and the statement runs once
        run("select 1", "c1").await.unwrap().expect("connects");
        assert_eq!(starts(), 1);
        stop_forwarding(fake.path());
        age_session(&st, "c1").await;
        let t = Instant::now();
        let r = run("select 2 as two", "c1").await.expect("doesn't hang").expect("goes on through a new tunnel");
        assert_eq!(r.rows[0][0], serde_json::json!(2));
        let took = t.elapsed();
        println!("idle console recovered in {took:?}");
        assert!(took < Duration::from_secs(10), "less than one connect timeout: {took:?}");
        assert_eq!(starts(), 2);

        // With a transaction open: lost, and the Commit meant for it isn't sent anywhere else; the next run opens a new session
        run("begin", "c1").await.unwrap().unwrap();
        stop_forwarding(fake.path());
        age_session(&st, "c1").await;
        let t = Instant::now();
        let e = tokio::time::timeout(Duration::from_secs(40), st.commit_tx("c1".into())).await.expect("doesn't hang").expect_err("lost").to_string();
        // The 5s check, then 5s for the tunnel (a transaction is open: a slow session through a working tunnel would be kept)
        println!("transaction-open console answered in {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(12), "{:?}", t.elapsed());
        assert!(e.contains("through the AWS SSM tunnel (instance i-0123456789abcdef0)") && e.contains("The transaction is lost") && e.contains("nor did a new connection through the tunnel"), "{e}");
        assert!(!st.tx_state("c1".into()).await);
        run("select 1", "c1").await.unwrap().expect("a new session");
        assert_eq!(starts(), 3);

        // A statement sent just before the session died (the console wasn't idle) waits there: Cancel times out getting a
        // connection, finds the tunnel dead and closes it, which ends that statement; the cancel itself goes on through a new tunnel
        stop_forwarding(fake.path());
        let t = Instant::now();
        let (r, cancel) = tokio::join!(run("select 3", "c1"), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            st.cancel_query("c1".into()).await
        });
        let e = r.expect("the statement doesn't wait forever").expect_err("cut off").to_string();
        let took = t.elapsed();
        println!("hung statement ended by Cancel in {took:?}: {e}");
        assert!(lost(&e), "{e}");
        assert!(cancel.is_ok(), "{cancel:?}");
        assert!(took < Duration::from_secs(17), "one connect timeout, a 5s look at the tunnel (a console is running) and a new session: {took:?}");
        assert_eq!(starts(), 4);

        // The keep-alive finds it too, without a Cancel
        c.id = id.clone();
        c.options.keep_alive_secs = Some(1);
        st.save_connection(c, None, None).await.unwrap();
        run("select 1", "c2").await.unwrap().expect("connects");
        assert_eq!(starts(), 5);
        stop_forwarding(fake.path());
        st.last_ping.lock().unwrap().insert(id.clone(), std::time::SystemTime::now() - Duration::from_secs(5));
        let t = Instant::now();
        let (r, dropped) = tokio::join!(run("select 4", "c2"), async {
            tokio::time::sleep(Duration::from_millis(500)).await;
            crate::app::housekeeping(&st).await
        });
        let e = r.expect("the statement doesn't wait forever").expect_err("cut off").to_string();
        let took = t.elapsed();
        println!("hung statement ended by the keep-alive in {took:?}");
        assert!(lost(&e), "{e}");
        assert_eq!(dropped, vec![(id.clone(), "Disconnected: the AWS SSM tunnel of ssm-console stopped answering — the next query opens a new one".to_string())], "the status line says why, with the name");
        assert!(took < Duration::from_secs(12), "a 5s ping and a 5s look at the tunnel: {took:?}");
        run("select 5", "c2").await.unwrap().expect("runs through a new tunnel");
        assert_eq!(starts(), 6);
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// A fake aws first on PATH, like an aws in /opt/homebrew/bin would be. PATH is process-wide, so the tests that change it
    /// hold AWS_PATH until they end: run in parallel (as CI does), they would otherwise count each other's aws starts
    struct FakeAws {
        dir: tempfile::TempDir,
        _path: std::sync::MutexGuard<'static, ()>,
    }
    impl std::ops::Deref for FakeAws {
        type Target = tempfile::TempDir;
        fn deref(&self) -> &tempfile::TempDir {
            &self.dir
        }
    }
    static AWS_PATH: Mutex<()> = Mutex::new(());
    fn fake_aws_on_path() -> FakeAws {
        let lock = AWS_PATH.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        fake_aws(dir.path(), "ok");
        let path = std::env::join_paths(std::iter::once(dir.path().to_path_buf()).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap();
        unsafe { std::env::set_var("PATH", path) };
        FakeAws { dir, _path: lock }
    }

    /// A tab that finds the tunnel dead closes it with every session through it. Another console that had a transaction open
    /// there is never left to run its next statement in a new session (autocommit, the transaction's first part gone): that run
    /// says the transaction is lost and sends nothing, once; so does a Disconnect. Nothing of the lost transaction is committed.
    /// Run on its own (it changes PATH): QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres cargo test -p qurry-core dead_ssm_tunnel_tells_other_consoles -- --ignored
    #[tokio::test]
    #[ignore]
    async fn dead_ssm_tunnel_tells_other_consoles_their_transaction_is_lost() {
        use crate::app::tests::age_session;
        let Some(pg) = crate::testenv::pg().map(|s| s.cfg) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "ssm-lost", "kind": "postgres", "host": &pg.host, "port": pg.port, "user": &pg.user, "database": &pg.database })).unwrap();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, None, None).await.unwrap().id;
        let run = |sql: &str, tab: Option<&str>| tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), sql.into(), None, tab.map(String::from)));
        let count = || async { run("select count(*) from qurry_t110_lost", None).await.unwrap().expect("count").rows[0][0].clone() };
        run("drop table if exists qurry_t110_lost", None).await.unwrap().unwrap();
        run("create table qurry_t110_lost (v int)", None).await.unwrap().unwrap();
        run("begin", Some("a")).await.unwrap().unwrap();
        run("insert into qurry_t110_lost values (1)", Some("a")).await.unwrap().unwrap();
        run("select 1", Some("b")).await.unwrap().unwrap();

        // Tab b sat unused: its check finds the tunnel dead (5s, then 5s for the tunnel: a's transaction is open) and goes on
        stop_forwarding(fake.path());
        age_session(&st, "b").await;
        let t = Instant::now();
        run("select 2", Some("b")).await.expect("doesn't hang").expect("b goes on through a new tunnel");
        println!("tab b recovered in {:?}", t.elapsed());
        // Tab a's next statement isn't run in a new session
        let e = run("insert into qurry_t110_lost values (2)", Some("a")).await.unwrap().expect_err("lost").to_string();
        assert!(
            e.starts_with("Qurry closed this console's connection to \"ssm-lost\" through the AWS SSM tunnel (instance i-0123456789abcdef0) because the data source stopped answering")
                && e.contains("The transaction is lost")
                && e.contains("nothing was sent"),
            "{e}"
        );
        assert!(!st.tx_state("a".into()).await);
        assert_eq!(count().await, serde_json::json!(0), "neither row is committed");
        // Once: then the tab runs in a new session
        assert_eq!(run("select count(*) from qurry_t110_lost", Some("a")).await.unwrap().expect("a new session").rows[0][0], serde_json::json!(0));

        // Disconnect says so too
        run("begin", Some("a")).await.unwrap().unwrap();
        run("insert into qurry_t110_lost values (3)", Some("a")).await.unwrap().unwrap();
        st.disconnect(id.clone()).await.unwrap();
        let e = tokio::time::timeout(Duration::from_secs(40), st.commit_tx("a".into())).await.unwrap().expect_err("lost").to_string();
        assert!(e.starts_with("\"ssm-lost\" was disconnected") && e.contains("nothing was sent"), "{e}");
        assert_eq!(count().await, serde_json::json!(0));
        // A tab without a transaction just reconnects
        run("select 1", Some("b")).await.unwrap().expect("b reconnects");
        run("drop table qurry_t110_lost", None).await.unwrap().unwrap();
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// A console with a transaction open whose session is slow (its check gets no answer within 5s) through a tunnel that answers:
    /// the session and the transaction are kept and nothing is sent; once the session answers, the next run and the Commit go to
    /// it, past the check's late answer. PostgreSQL and MySQL. Run each on its own (they change PATH):
    /// QURRY_TEST_PG=127.0.0.1:55433:postgres:postgres cargo test -p qurry-core slow_ssm_session_keeps_its_transaction_pg -- --ignored
    /// QURRY_TEST_MY=127.0.0.1:13306:root:dbtool:shop cargo test -p qurry-core slow_ssm_session_keeps_its_transaction_my -- --ignored
    async fn slow_ssm_session_keeps_its_transaction(kind: crate::store::DbKind) {
        use crate::app::tests::age_session;
        let Some(server) = crate::testenv::server(kind) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = server.cfg.clone();
        c.id = String::new();
        c.name = "ssm-slow".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, server.password.clone(), None).await.unwrap().id;
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        let run = |sql: &str, tab: Option<&str>| tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), sql.into(), None, tab.map(String::from)));
        run("drop table if exists qurry_t110_slow", None).await.unwrap().unwrap();
        run("create table qurry_t110_slow (v int)", None).await.unwrap().unwrap();
        run("begin", Some("s")).await.unwrap().unwrap();
        run("insert into qurry_t110_slow values (1)", Some("s")).await.unwrap().unwrap();

        hold_forwarding(fake.path());
        age_session(&st, "s").await;
        let t = Instant::now();
        let e = run("insert into qurry_t110_slow values (2)", Some("s")).await.expect("doesn't hang").expect_err("not sent").to_string();
        let took = t.elapsed();
        println!("{kind:?}: slow session answered in {took:?}: {e}");
        assert!(e.contains("though the tunnel answers, so Qurry kept it with the transaction open in it") && e.contains("Nothing was sent"), "{e}");
        assert!(took >= Duration::from_secs(5) && took < Duration::from_secs(8), "the 5s check and a quick look at the tunnel: {took:?}");
        assert!(st.tx_state("s".into()).await, "the transaction is kept");
        assert_eq!(starts(), 1, "the tunnel is kept");
        // Run again at once, as the message says, while the session still doesn't come back: checked again, never sent into it
        let t = Instant::now();
        let e = run("insert into qurry_t110_slow values (2)", Some("s")).await.expect("a second run doesn't hang either").expect_err("not sent").to_string();
        assert!(e.contains("though the tunnel answers") && t.elapsed() < Duration::from_secs(8), "{e} after {:?}", t.elapsed());

        release_forwarding(fake.path());
        // The late answers of the checks are read past: the session's next statement gets its own result
        let r = run("select 42", Some("s")).await.expect("doesn't hang").expect("runs in the same session");
        assert_eq!(r.rows[0][0].to_string().trim_matches('"'), "42", "not a late check's answer");
        run("insert into qurry_t110_slow values (2)", Some("s")).await.expect("doesn't hang").expect("runs in the same session");
        tokio::time::timeout(Duration::from_secs(40), st.commit_tx("s".into())).await.unwrap().expect("commits");
        let r = run("select count(*) from qurry_t110_slow", None).await.unwrap().unwrap();
        assert_eq!(r.rows[0][0].to_string().trim_matches('"'), "2", "both rows, in the transaction that was kept");
        assert_eq!(starts(), 1);
        run("drop table qurry_t110_slow", None).await.unwrap().unwrap();
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    #[tokio::test]
    #[ignore]
    async fn slow_ssm_session_keeps_its_transaction_pg() {
        slow_ssm_session_keeps_its_transaction(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn slow_ssm_session_keeps_its_transaction_my() {
        slow_ssm_session_keeps_its_transaction(crate::store::DbKind::Mysql).await;
    }

    fn signal(pid: &str, sig: &str) {
        assert!(std::process::Command::new("kill").args([sig, pid]).status().unwrap().success());
    }

    /// The fake's CLI and plugin pids
    fn cli_and_plugin(dir: &Path) -> (String, String) {
        let plugin = plugin_pid(dir);
        let pids = std::fs::read_to_string(dir.join("pids")).unwrap();
        (pids.split_whitespace().next().unwrap().to_string(), plugin)
    }

    /// The fake's session forwards again (stop_forwarding undone)
    fn resume_forwarding(dir: &Path) {
        std::fs::remove_file(dir.join(format!("dead-{}", plugin_pid(dir)))).unwrap();
    }

    /// After the Mac woke (#135), the first use of a source through AWS SSM, one row each of the issue's table: (1) the session
    /// died in the sleep while the CLI and plugin run on: the tunnel gets TUNNEL_GRACE to answer, then a new one is opened at once
    /// (was the 10s acquire_timeout and a 2s check, ~12.1s), and the explorer's calls that come together share it; (2) the CLI and
    /// plugin were stopped and resume 3s later: the same tunnel goes on (3.0s before too); (3) the CLI and plugin were killed just
    /// before the call: a new tunnel at once (was sqlx's ConnectionRefused retries until its 10s acquire_timeout), and after a wake
    /// too. While Qurry waits for or replaces the tunnel, reconnecting() says so. PostgreSQL and MySQL, each on its own (PATH):
    /// QURRY_TEST_PG=… cargo test -p qurry-core reconnects_after_wake_pg -- --ignored
    /// QURRY_TEST_MY=… cargo test -p qurry-core reconnects_after_wake_my -- --ignored
    async fn reconnects_after_wake(kind: crate::store::DbKind) {
        use crate::app::tests::sleep_mac;
        let Some(server) = crate::testenv::server(kind) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = server.cfg.clone();
        c.id = String::new();
        c.name = "ssm-wake".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, server.password.clone(), None).await.unwrap().id;
        let schema = if kind == crate::store::DbKind::Postgres { "public".to_string() } else { server.cfg.database.clone() };
        st.run_query(id.clone(), "create table if not exists qurry_t135_wake (id int primary key, v text)".into(), None, None).await.unwrap();
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        let detail = || async { tokio::time::timeout(Duration::from_secs(40), st.table_detail(id.clone(), schema.clone(), "qurry_t135_wake".into())).await.expect("doesn't hang") };
        let objects = || async { tokio::time::timeout(Duration::from_secs(40), st.list_objects(id.clone(), schema.clone())).await.expect("doesn't hang") };
        let grace = crate::app::TUNNEL_GRACE;
        detail().await.expect("connects");

        // (1) Dead forwarding: the grace, then one new session for both calls; reconnecting() says so meanwhile
        stop_forwarding(fake.path());
        sleep_mac(&st, Duration::from_secs(3600));
        let before = starts();
        let t = Instant::now();
        let (d, o, shown) = tokio::join!(detail(), objects(), async {
            for _ in 0..50 {
                let r = st.reconnecting();
                if !r.is_empty() {
                    return r;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            vec![]
        });
        let took = t.elapsed();
        println!("{kind:?} (1) dead forwarding after a wake: {took:?}");
        d.expect("table_detail goes on through a new tunnel");
        o.expect("list_objects too");
        assert!(took >= grace && took < grace + Duration::from_secs(3), "the grace and one tunnel open: {took:?}");
        assert_eq!(starts(), before + 1, "one new session for both");
        assert_eq!(shown.into_iter().map(|r| (r.id, r.message)).collect::<Vec<_>>(), vec![(id.clone(), qurry_shared::errors::reconnecting("ssm-wake", true))]);
        assert_eq!(qurry_shared::errors::reconnecting("ssm-wake", true), "Reconnecting ssm-wake through AWS SSM");
        assert!(st.reconnecting().is_empty(), "not once it's open");

        // (1b) A second database of the source, its pool not open yet, first after the wake: the same check of the tunnel, not a
        // 10s timeout through the dead one and a check after it
        let other = match kind {
            crate::store::DbKind::Postgres if server.cfg.database == "postgres" => "template1",
            crate::store::DbKind::Postgres => "postgres",
            _ => "information_schema",
        };
        stop_forwarding(fake.path());
        sleep_mac(&st, Duration::from_secs(3600));
        let before = starts();
        let t = Instant::now();
        tokio::time::timeout(Duration::from_secs(40), st.list_schemas(format!("{id}::{other}"))).await.expect("doesn't hang").expect("a second database");
        let took = t.elapsed();
        println!("{kind:?} (1b) a second database first after a wake: {took:?}");
        assert!(took < grace + Duration::from_secs(3), "the grace and one tunnel open: {took:?}");
        assert_eq!(starts(), before + 1);

        // (2) Stopped through the sleep, resumed 3s after the wake: the tunnel answers within the grace and is kept
        detail().await.unwrap();
        let (cli, plugin) = cli_and_plugin(fake.path());
        signal(&cli, "-STOP");
        signal(&plugin, "-STOP");
        let resume = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            signal(&plugin, "-CONT");
            signal(&cli, "-CONT");
        });
        sleep_mac(&st, Duration::from_secs(3600));
        let before = starts();
        let t = Instant::now();
        detail().await.expect("the same tunnel goes on");
        let took = t.elapsed();
        println!("{kind:?} (2) stopped, resumed after 3s: {took:?}");
        resume.join().unwrap();
        assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(4), "3s and the answer: {took:?}");
        assert_eq!(starts(), before, "no new session");

        // (3) Killed just before the call, no wake: a new tunnel at once instead of sqlx's retries against the closed port
        for wake in [false, true] {
            detail().await.unwrap();
            let (cli, plugin) = cli_and_plugin(fake.path());
            signal(&plugin, "-KILL");
            signal(&cli, "-KILL");
            if wake {
                sleep_mac(&st, Duration::from_secs(3600));
            }
            let before = starts();
            let t = Instant::now();
            detail().await.expect("goes on through a new tunnel");
            let took = t.elapsed();
            println!("{kind:?} (3) killed just before the call (wake: {wake}): {took:?}");
            assert!(took < Duration::from_secs(3), "one tunnel open: {took:?}");
            assert_eq!(starts(), before + 1);
        }

        // A long idle (POOL_IDLE by the wall clock) checks the tunnel first too
        detail().await.unwrap();
        stop_forwarding(fake.path());
        crate::app::tests::idle_source(&st, &id, crate::db::POOL_IDLE);
        let t = Instant::now();
        detail().await.expect("after a long idle");
        let took = t.elapsed();
        println!("{kind:?} dead forwarding after a long idle: {took:?}");
        assert!(took >= grace && took < grace + Duration::from_secs(3), "{took:?}");
        st.run_query(id.clone(), "drop table qurry_t135_wake".into(), None, None).await.unwrap();
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    #[tokio::test]
    #[ignore]
    async fn reconnects_after_wake_pg() {
        reconnects_after_wake(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn reconnects_after_wake_my() {
        reconnects_after_wake(crate::store::DbKind::Mysql).await;
    }

    /// A statement on the pool (no tab: the Redis browser, MySQL DDL, a run without a console) may change data, so it is never
    /// run again once it reached the server: its CLI dying mid-statement doesn't insert the row twice. And a read in flight when
    /// the user presses Disconnect ends there: it doesn't open the tunnel and the pool again. PostgreSQL and MySQL, each on its own:
    /// QURRY_TEST_PG=… cargo test -p qurry-core writes_and_disconnects_are_not_run_again_pg -- --ignored
    /// QURRY_TEST_MY=… cargo test -p qurry-core writes_and_disconnects_are_not_run_again_my -- --ignored
    async fn writes_and_disconnects_are_not_run_again(kind: crate::store::DbKind) {
        let Some(server) = crate::testenv::server(kind) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = server.cfg.clone();
        c.id = String::new();
        c.name = "ssm-once".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, server.password.clone(), None).await.unwrap().id;
        let pg = kind == crate::store::DbKind::Postgres;
        let run = |sql: &str| tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), sql.into(), None, None));
        run("drop table if exists qurry_t135_once").await.unwrap().unwrap();
        run("create table qurry_t135_once (v int)").await.unwrap().unwrap();

        // Only the CLI dies while the INSERT runs
        let (cli, _) = cli_and_plugin(fake.path());
        let kill = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            signal(&cli, "-KILL");
        });
        let insert = if pg { "insert into qurry_t135_once select 1 from pg_sleep(1)" } else { "insert into qurry_t135_once select sleep(1)" };
        let r = run(insert).await.expect("doesn't hang");
        kill.await.unwrap();
        println!("{kind:?}: the INSERT whose CLI died: {:?}", r.as_ref().map(|_| "ok"));
        let n = run("select count(*) from qurry_t135_once").await.unwrap().expect("count through a new tunnel").rows[0][0].to_string();
        assert_eq!(n.trim_matches('"'), "1", "run once");

        // A long read, and a Disconnect while it runs
        let read = if pg { "select count(*) from generate_series(1, 20000000)" } else { "select count(*) from information_schema.columns a cross join information_schema.columns b" };
        let (r, ()) = tokio::join!(tokio::time::timeout(Duration::from_secs(40), st.run_read_only(id.clone(), read.into(), 10)), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            st.disconnect(id.clone()).await.unwrap();
        });
        println!("{kind:?}: the read during the Disconnect: {:?}", r.expect("doesn't hang").map(|_| "ok"));
        // Longer than the tunnel watch, so a read that would run again has done so
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(st.pools.read().await.is_empty(), "no pool opened again");
        assert_eq!(crate::app::tunnel_port(&st, &id).await, None, "no tunnel opened again");

        run("drop table qurry_t135_once").await.unwrap().unwrap();
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    #[tokio::test]
    #[ignore]
    async fn writes_and_disconnects_are_not_run_again_pg() {
        writes_and_disconnects_are_not_run_again(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn writes_and_disconnects_are_not_run_again_my() {
        writes_and_disconnects_are_not_run_again(crate::store::DbKind::Mysql).await;
    }

    /// A console's result whose connection went with its AWS SSM tunnel (#234) loads more by reopening its statement on a new
    /// connection after the rows already shown, as after a Disconnect: (1) the session ended on the AWS side (Session Manager's
    /// idle timeout) and the CLI exited, found by housekeeping; (2) the CLI exited and the load-more finds the connection closed
    /// itself (a broken pipe after a wake); (3) the session carries nothing while the CLI runs on, found by the check of a
    /// session left unused. A result read in a transaction still isn't reopened. PostgreSQL and MySQL, each on its own (PATH):
    /// QURRY_TEST_PG=… cargo test -p qurry-core loads_more_after_a_lost_ssm_tunnel_pg -- --ignored
    /// QURRY_TEST_MY=… cargo test -p qurry-core loads_more_after_a_lost_ssm_tunnel_my -- --ignored
    async fn loads_more_after_a_lost_ssm_tunnel(kind: crate::store::DbKind) {
        use crate::app::tests::age_session;
        let Some(server) = crate::testenv::server(kind) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = server.cfg.clone();
        c.id = String::new();
        c.name = "ssm-more".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, server.password.clone(), None).await.unwrap().id;
        let q = |sql: &str, tab: &str| tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), sql.into(), Some(500), Some(tab.into())));
        let more = |tab: &str| tokio::time::timeout(Duration::from_secs(40), st.fetch_more(tab.into(), None, Some(500)));
        q("drop table if exists qurry_t234_more", "setup").await.unwrap().unwrap();
        q("create table qurry_t234_more (n int primary key)", "setup").await.unwrap().unwrap();
        // No WITH RECURSIVE: MySQL 5.7
        let digits = "(select 0 d union all select 1 union all select 2 union all select 3 union all select 4 union all select 5 union all select 6 union all select 7 union all select 8 union all select 9)";
        q(&format!("insert into qurry_t234_more select a.d * 100 + b.d * 10 + c.d + 1 from {digits} a, {digits} b, {digits} c"), "setup").await.unwrap().unwrap();
        st.close_session("setup".into()).await.unwrap();
        let first = |r: &crate::db::QueryResult| r.rows[0][0].as_i64().or_else(|| r.rows[0][0].as_str().and_then(|s| s.parse().ok()));
        let select = "select n from qurry_t234_more order by n";
        // The session ends on the AWS side: the plugin and the CLI exit
        let end = || async {
            let (cli, plugin) = cli_and_plugin(fake.path());
            signal(&plugin, "-KILL");
            signal(&cli, "-KILL");
            gone(fake.path()).await;
        };

        // (1) The CLI exits (the session ended on the AWS side) and housekeeping finds it
        let r = q(select, "a").await.unwrap().unwrap();
        assert_eq!((r.rows.len(), r.truncated), (500, true));
        end().await;
        let dropped = crate::app::housekeeping(&st).await;
        assert_eq!(dropped.len(), 1, "{dropped:?}");
        assert!(dropped[0].1.contains("stopped"), "{dropped:?}");
        let r = more("a").await.expect("doesn't hang").expect("reopened after the rows shown");
        assert_eq!((r.rows.len(), first(&r)), (500, Some(501)));

        // (1b) The same after housekeeping closed the result's cursor left unread for a minute
        let r = q(select, "d").await.unwrap().unwrap();
        assert!(r.truncated);
        age_cursor(&st, "d").await;
        crate::app::housekeeping(&st).await;
        end().await;
        assert_eq!(crate::app::housekeeping(&st).await.len(), 1);
        let r = more("d").await.expect("doesn't hang").expect("reopened after the rows shown");
        assert_eq!((r.rows.len(), first(&r)), (500, Some(501)));

        // (2) The CLI exits and the load-more finds the connection closed itself
        let r = q(select, "b").await.unwrap().unwrap();
        assert!(r.truncated);
        end().await;
        let r = more("b").await.expect("doesn't hang").expect("reopened after the rows shown");
        assert_eq!((r.rows.len(), first(&r)), (500, Some(501)));

        // (3) The session carries nothing while the CLI runs on, and the console sat unused
        let r = q(select, "c").await.unwrap().unwrap();
        assert!(r.truncated);
        stop_forwarding(fake.path());
        age_session(&st, "c").await;
        let r = more("c").await.expect("doesn't hang").expect("reopened after the rows shown");
        assert_eq!((r.rows.len(), first(&r)), (500, Some(501)));

        // Read in a transaction: not reopened, it says the transaction went with the connection; once found, so does the next try
        st.set_tx_mode(id.clone(), "m".into(), true).await.unwrap();
        q("begin", "m").await.unwrap().unwrap();
        assert!(q(select, "m").await.unwrap().unwrap().truncated);
        end().await;
        let e = more("m").await.expect("doesn't hang").expect_err("not reopened").to_string();
        assert!(e.contains("connection lost; the open transaction was rolled back"), "{e}");
        let e = more("m").await.expect("doesn't hang").expect_err("not reopened").to_string();
        assert!(e.contains("read in a transaction"), "{e}");

        q("drop table qurry_t234_more", "setup").await.unwrap().unwrap();
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// Session Manager's idle timeout (#235): the fake ends a session after 3s without input from this side (FAKE: idle-timeout).
    /// Without traffic the session ends and housekeeping says the tunnel stopped; with the source unused for SSM_KEEP_OPEN,
    /// housekeeping's `select 1` on a pool keeps it open (no new session), and never touches the console's session. Auto-disconnect
    /// still closes the idle source. PostgreSQL and MySQL, each on its own (PATH):
    /// QURRY_TEST_PG=… cargo test -p qurry-core ssm_tunnel_is_kept_open_pg -- --ignored
    /// QURRY_TEST_MY=… cargo test -p qurry-core ssm_tunnel_is_kept_open_my -- --ignored
    async fn ssm_tunnel_is_kept_open(kind: crate::store::DbKind) {
        use crate::app::{SSM_KEEP_OPEN, housekeeping, tests::idle_source};
        let Some(server) = crate::testenv::server(kind) else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = server.cfg.clone();
        c.id = String::new();
        c.name = "ssm-idle".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c.clone(), server.password.clone(), None).await.unwrap().id;
        let run = |sql: &str, tab: Option<&str>| tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), sql.into(), None, tab.map(str::to_string)));
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        std::fs::write(fake.path().join("idle-timeout"), "3").unwrap();
        // Housekeeping every 0.5s (the apps tick every 5s) for `secs`; aged = the source as if unused for SSM_KEEP_OPEN each time
        let tick = |secs: u64, aged: bool| {
            let (st, id) = (&st, id.clone());
            async move {
                let end = Instant::now() + Duration::from_secs(secs);
                let mut dropped = Vec::new();
                while Instant::now() < end && dropped.is_empty() {
                    if aged {
                        idle_source(st, &id, SSM_KEEP_OPEN);
                    }
                    dropped = housekeeping(st).await;
                    tokio::time::sleep(Duration::from_millis(500)).await;
                }
                dropped
            }
        };

        // Nothing sent (as before #235): the session ends after the idle timeout
        run("select 1", None).await.unwrap().expect("connects");
        let t = Instant::now();
        let dropped = tick(8, false).await;
        println!("{kind:?}: unused, the session ended after {:?}: {dropped:?}", t.elapsed());
        assert_eq!(dropped, vec![(id.clone(), "Disconnected: the AWS SSM tunnel of ssm-idle stopped — the next query opens a new one".to_string())]);
        assert_eq!(starts(), 1);

        // Unused for SSM_KEEP_OPEN: housekeeping's ping keeps the session open, a console's session isn't pinged
        let r = run("select 'console' as c", Some("console")).await.unwrap().expect("a new session");
        assert_eq!(r.rows[0][0], serde_json::json!("console"));
        assert_eq!(starts(), 2);
        let pid = st.sessions.read().await.get("console").unwrap().pid;
        let last = || st.run_read_only(id.clone(), format!("select query, state_change from pg_stat_activity where pid = {pid}"), 1);
        let pg = kind == crate::store::DbKind::Postgres;
        let before = if pg { Some(last().await.unwrap().rows) } else { None };
        let dropped = tick(8, true).await;
        assert_eq!(dropped, vec![], "kept open past the 3s idle timeout");
        assert_eq!(starts(), 2, "the same session");
        assert!(crate::app::tunnel_port(&st, &id).await.is_some());
        if let Some(before) = before {
            assert_eq!(last().await.unwrap().rows, before, "the console's session got nothing");
        }
        run("select 2", Some("console")).await.unwrap().expect("the console goes on");
        assert_eq!(starts(), 2);

        // Auto-disconnect after 5s: the pings keep the session open past 3s but don't count as a use
        c.id = id.clone();
        c.options.auto_disconnect_secs = Some(5);
        st.save_connection(c, None, None).await.unwrap();
        run("select 1", None).await.unwrap().expect("connects");
        let t = Instant::now();
        let dropped = tick(12, true).await;
        println!("{kind:?}: kept open, auto-disconnected after {:?}", t.elapsed());
        assert_eq!(dropped, vec![(id.clone(), "Disconnected (idle): ssm-idle".to_string())]);
        assert!(t.elapsed() >= Duration::from_secs(5), "{:?}", t.elapsed());
        assert_eq!(crate::app::tunnel_port(&st, &id).await, None);
        gone(fake.path()).await;
    }

    #[tokio::test]
    #[ignore]
    async fn ssm_tunnel_is_kept_open_pg() {
        ssm_tunnel_is_kept_open(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn ssm_tunnel_is_kept_open_my() {
        ssm_tunnel_is_kept_open(crate::store::DbKind::Mysql).await;
    }

    /// Redis with TLS through a session that stops forwarding (#295): the keep-open ping gets no answer, and neither does the
    /// tunnel check's ClientHello, so the tunnel is closed and the next use opens a new one; a live one is kept. A console that
    /// sat unused checks its session and the tunnel first and runs in a new session through a new tunnel. Run on its own (PATH):
    /// QURRY_TEST_REDIS_TLS=127.0.0.1:16390:pw cargo test -p qurry-core dead_ssm_tunnel_of_redis_tls -- --ignored
    #[tokio::test]
    #[ignore]
    async fn dead_ssm_tunnel_of_redis_tls_is_replaced() {
        use crate::app::{SSM_KEEP_OPEN, housekeeping, tests::idle_source};
        let Some(v) = crate::testenv::var("QURRY_TEST_REDIS_TLS") else { return };
        let mut p = v.splitn(3, ':');
        let (host, port, password) = (p.next().unwrap(), p.next().expect("port").parse::<u16>().expect("port"), p.next().unwrap_or(""));
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c: crate::store::ConnectionConfig = serde_json::from_value(serde_json::json!({ "name": "ssm-redis-tls", "kind": "redis", "host": host, "port": port, "user": "", "database": "0", "ssl": { "enabled": true, "mode": "require" } })).unwrap();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, Some(password.to_string()), None).await.unwrap().id;
        let starts = || std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count();
        let ping = || st.run_read_only(id.clone(), "PING".into(), 1);
        ping().await.expect("connects");
        assert_eq!(starts(), 1);

        // The keep-open ping through a dead session: the tunnel is closed, the next use opens a new one
        stop_forwarding(fake.path());
        let t = Instant::now();
        let mut dropped = Vec::new();
        while dropped.is_empty() && t.elapsed() < Duration::from_secs(20) {
            idle_source(&st, &id, SSM_KEEP_OPEN);
            dropped = housekeeping(&st).await;
        }
        println!("closed after {:?}", t.elapsed());
        assert_eq!(dropped, vec![(id.clone(), "Disconnected: the AWS SSM tunnel of ssm-redis-tls stopped answering — the next query opens a new one".to_string())]);
        assert_eq!(crate::app::tunnel_port(&st, &id).await, None);
        ping().await.expect("a new tunnel");
        assert_eq!(starts(), 2);

        // A live tunnel answers: housekeeping keeps it
        idle_source(&st, &id, SSM_KEEP_OPEN);
        assert_eq!(housekeeping(&st).await, vec![]);
        assert_eq!(starts(), 2);

        // A console that sat unused, through a dead session: its check gets no answer, nor does the tunnel's, so the run goes on
        // in a new session through a new tunnel
        let run = || st.run_query(id.clone(), "PING".into(), None, Some("rd-tab".into()));
        run().await.expect("a console session");
        stop_forwarding(fake.path());
        crate::app::tests::age_session(&st, "rd-tab").await;
        let t = Instant::now();
        run().await.expect("recovers in the same run");
        println!("recovered in {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(12), "a 5s check, a 2s tunnel check, a new session: {:?}", t.elapsed());
        assert_eq!(starts(), 3);
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// The keep-open ping (#235) logs in to nothing: it runs on a connection the pool holds idle (SSM_POOL_IDLE outlasts
    /// SSM_KEEP_OPEN), so no new backend starts, and an expired password command token (an RDS IAM token after 15 minutes) never
    /// meets a login. With no idle connection left it logs in once, with the command's new output. Run on its own (PATH):
    /// QURRY_TEST_PG=host:port:user:db:password cargo test -p qurry-core ssm_ping_logs_in_to_nothing -- --ignored
    #[tokio::test]
    #[ignore]
    async fn ssm_ping_logs_in_to_nothing() {
        use crate::app::{SSM_KEEP_OPEN, housekeeping, tests::idle_source};
        let Some(server) = crate::testenv::pg() else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().join("config"))).unwrap();
        // Straight to the server, for the role and for pg_stat_activity
        let mut admin = server.cfg.clone();
        (admin.id, admin.name) = (String::new(), "admin".into());
        let admin = st.save_connection(admin, server.password.clone(), None).await.unwrap().id;
        let sql = |s: String| st.run_query(admin.clone(), s, None, None);
        let count = || async {
            let r = sql("select count(*) from pg_stat_activity where usename = 'qurry_t235'".into()).await.unwrap();
            r.rows[0][0].as_i64().unwrap()
        };
        sql("drop role if exists qurry_t235".into()).await.unwrap();
        sql("create role qurry_t235 login password 'tok-1'".into()).await.unwrap();
        let token = dir.path().join("token");
        std::fs::write(&token, "tok-1").unwrap();
        let mut c = server.cfg.clone();
        (c.id, c.name, c.user) = (String::new(), "ssm-token".into(), "qurry_t235".into());
        c.password_command = format!("/bin/cat {}", token.display());
        c.ssm = Some(cfg());
        let id = st.save_connection(c, None, None).await.unwrap().id;
        st.run_read_only(id.clone(), "select 1".into(), 1).await.expect("connects with tok-1");
        let backends = count().await;
        assert!(backends >= 1);

        // The token expires: the server takes only the new one, which the command prints from now on
        sql("alter role qurry_t235 password 'tok-2'".into()).await.unwrap();
        std::fs::write(&token, "tok-2").unwrap();
        let pinged = || async {
            for _ in 0..6 {
                idle_source(&st, &id, SSM_KEEP_OPEN);
                assert_eq!(housekeeping(&st).await, vec![]);
                // The apps tick every 5s: the pinged connection is back in the pool by then (sqlx returns it in a task)
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
        };
        pinged().await;
        assert_eq!(count().await, backends, "no new login: the idle connection answered");

        // No idle connection left: one login, with tok-2, then that connection answers the next pings
        for (_, p) in st.pools.read().await.iter().filter(|(k, _)| crate::app::belongs(k, &id)) {
            p.drop_idle();
        }
        for _ in 0..50 {
            if count().await == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(count().await, 0);
        pinged().await;
        assert_eq!(count().await, 1, "one new login, which the server took");
        assert_eq!(std::fs::read_to_string(fake.path().join("starts")).unwrap().lines().count(), 1, "the same session");

        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
        sql("drop role qurry_t235".into()).await.unwrap();
    }

    #[tokio::test]
    #[ignore]
    async fn loads_more_after_a_lost_ssm_tunnel_pg() {
        loads_more_after_a_lost_ssm_tunnel(crate::store::DbKind::Postgres).await;
    }

    #[tokio::test]
    #[ignore]
    async fn loads_more_after_a_lost_ssm_tunnel_my() {
        loads_more_after_a_lost_ssm_tunnel(crate::store::DbKind::Mysql).await;
    }

    /// The tab's cursor as if unread for longer than CURSOR_IDLE
    async fn age_cursor(st: &crate::app::AppState, tab: &str) {
        let s = st.sessions.read().await.get(tab).expect("a console session").session.clone();
        s.lock().await.age_cursor(crate::session::CURSOR_IDLE + Duration::from_secs(1));
    }

    /// Housekeeping closing idle cursors through a tunnel that carries nothing (#135): a close that doesn't answer within 5s gives
    /// its session up after that one try (it used to try again every beat, holding the session's lock), the sessions' closes run
    /// at once (not 5s each), a refresh waiting for such a session says nothing was sent instead of hanging (was more than 90s),
    /// and a console without a transaction whose session housekeeping held when the source closed isn't told one was lost.
    /// Run on its own (PATH): QURRY_TEST_PG=… cargo test -p qurry-core housekeeping_gives_up -- --ignored
    #[tokio::test]
    #[ignore]
    async fn housekeeping_gives_up_a_cursor_that_doesnt_close() {
        use crate::app::housekeeping;
        let Some(pg) = crate::testenv::pg() else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = pg.cfg.clone();
        c.id = String::new();
        c.name = "ssm-cursor".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, pg.password.clone(), None).await.unwrap().id;
        let paged = |tab: &str| st.run_query(id.clone(), "select g from generate_series(1, 100000) g".into(), Some(10), Some(tab.into()));
        let sessions = &st.sessions;
        let pid = move |tab: &'static str| async move { sessions.read().await.get(tab).map(|e| e.pid) };

        // One try, then the session is given up; the next beat tries nothing; the tab's next run opens a new session
        paged("a").await.unwrap();
        let first = pid("a").await;
        age_cursor(&st, "a").await;
        stop_forwarding(fake.path());
        let t = Instant::now();
        housekeeping(&st).await;
        let took = t.elapsed();
        assert!(took >= Duration::from_secs(5) && took < Duration::from_secs(6), "one 5s try: {took:?}");
        assert_eq!(pid("a").await, None, "given up");
        let t = Instant::now();
        housekeeping(&st).await;
        println!("a cursor that doesn't close: {took:?}, the next beat {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(1), "no second try: {:?}", t.elapsed());
        resume_forwarding(fake.path());
        st.run_query(id.clone(), "select 1".into(), None, Some("a".into())).await.expect("a new session");
        assert!(pid("a").await.is_some() && pid("a").await != first);

        // Several at once: one 5s in all
        for tab in ["b1", "b2", "b3"] {
            paged(tab).await.unwrap();
            age_cursor(&st, tab).await;
        }
        stop_forwarding(fake.path());
        let t = Instant::now();
        housekeeping(&st).await;
        println!("three cursors that don't close: {:?}", t.elapsed());
        assert!(t.elapsed() < Duration::from_secs(6), "together: {:?}", t.elapsed());
        for tab in ["b1", "b2", "b3"] {
            assert_eq!(pid(tab).await, None);
        }
        resume_forwarding(fake.path());

        // A refresh that waits for housekeeping's hold: nothing sent, it says to try again, and the next run goes on
        paged("d").await.unwrap();
        age_cursor(&st, "d").await;
        crate::app::tests::age_session(&st, "d").await;
        stop_forwarding(fake.path());
        let (_, (took, r)) = tokio::join!(housekeeping(&st), async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            let t = Instant::now();
            let r = tokio::time::timeout(Duration::from_secs(40), st.run_query(id.clone(), "select 1".into(), None, Some("d".into()))).await;
            (t.elapsed(), r)
        });
        let e = r.expect("doesn't hang").expect_err("not sent").to_string();
        println!("a refresh during housekeeping's hold: {took:?}: {e}");
        assert!(e.starts_with("Nothing was sent") && e.contains("Try again"), "{e}");
        assert!(took < Duration::from_secs(6), "{took:?}");
        resume_forwarding(fake.path());
        st.run_query(id.clone(), "select 1".into(), None, Some("d".into())).await.expect("the next run goes on");

        // The source closes while housekeeping holds a console without a transaction: not told one was lost
        paged("e").await.unwrap();
        age_cursor(&st, "e").await;
        stop_forwarding(fake.path());
        tokio::join!(housekeeping(&st), async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            crate::app::drop_pool_logged(&st, &id, crate::audit::BY_SERVER).await;
        });
        st.run_query(id.clone(), "select 1".into(), None, Some("e".into())).await.expect("not told a transaction was lost");
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// A table_detail through a tunnel that carries nothing while housekeeping beats (every 5s, as the apps run it) and holds a
    /// console's session to close its cursor: one timeout and one 2s check (a lock only housekeeping holds isn't in_use), not the
    /// 5s check (was 15s); after a wake, the grace and a new tunnel. Run on its own (PATH):
    /// QURRY_TEST_PG=… cargo test -p qurry-core table_detail_during_housekeeping -- --ignored
    #[tokio::test]
    #[ignore]
    async fn table_detail_during_housekeeping_waits_one_tunnel_check() {
        use crate::app::housekeeping;
        let Some(pg) = crate::testenv::pg() else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut c = pg.cfg.clone();
        c.id = String::new();
        c.name = "ssm-beats".into();
        c.ssm = Some(cfg());
        let id = st.save_connection(c, pg.password.clone(), None).await.unwrap().id;
        st.run_query(id.clone(), "create table if not exists qurry_t135_beats (id int primary key)".into(), None, None).await.unwrap();
        for wake in [false, true] {
            st.run_query(id.clone(), "select g from generate_series(1, 100000) g".into(), Some(10), Some("c".into())).await.unwrap();
            age_cursor(&st, "c").await;
            stop_forwarding(fake.path());
            if wake {
                crate::app::tests::sleep_mac(&st, Duration::from_secs(3600));
            }
            let beats = async {
                loop {
                    housekeeping(&st).await;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            };
            let took = tokio::select! {
                () = beats => unreachable!(),
                took = async {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    let t = Instant::now();
                    tokio::time::timeout(Duration::from_secs(40), st.table_detail(id.clone(), "public".into(), "qurry_t135_beats".into())).await.expect("doesn't hang").expect("goes on");
                    t.elapsed()
                } => took,
            };
            println!("table_detail during housekeeping (wake: {wake}): {took:?}");
            let most = if wake { crate::app::TUNNEL_GRACE + Duration::from_secs(3) } else { Duration::from_secs(14) };
            assert!(took < most, "{took:?}");
        }
        st.run_query(id.clone(), "drop table qurry_t135_beats".into(), None, None).await.unwrap();
        st.disconnect(id).await.unwrap();
        gone(fake.path()).await;
    }

    /// On a wake, housekeeping checks every source's tunnel at once: two that carry nothing are closed within one grace, not one
    /// after the other, and the status line says why; the next use of each opens a new tunnel at once.
    /// Run on its own (PATH): QURRY_TEST_PG=… cargo test -p qurry-core housekeeping_checks_every_tunnel -- --ignored
    #[tokio::test]
    #[ignore]
    async fn housekeeping_checks_every_tunnel_at_once_after_a_wake() {
        let Some(pg) = crate::testenv::pg() else { return };
        let fake = fake_aws_on_path();
        let dir = tempfile::tempdir().unwrap();
        let st = crate::open_state(Some(dir.path().to_path_buf())).unwrap();
        let mut ids = Vec::new();
        let mut plugins = Vec::new();
        for name in ["ssm-a", "ssm-b"] {
            let mut c = pg.cfg.clone();
            c.id = String::new();
            c.name = name.into();
            c.ssm = Some(cfg());
            let id = st.save_connection(c, pg.password.clone(), None).await.unwrap().id;
            st.run_read_only(id.clone(), "select 1".into(), 1).await.expect("connects");
            // This tunnel's plugin, not the one before (the fake writes the pids of the latest start)
            let plugin = loop {
                let p = plugin_pid(fake.path());
                if !plugins.contains(&p) {
                    break p;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            };
            plugins.push(plugin);
            ids.push(id);
        }
        for p in &plugins {
            std::fs::write(fake.path().join(format!("dead-{p}")), "").unwrap();
        }
        crate::app::tests::sleep_mac(&st, Duration::from_secs(3600));
        let t = Instant::now();
        let mut dropped = crate::app::housekeeping(&st).await;
        let took = t.elapsed();
        println!("two dead tunnels after a wake: {took:?}");
        let grace = crate::app::TUNNEL_GRACE;
        assert!(took >= grace && took < grace + Duration::from_secs(2), "at once: {took:?}");
        dropped.sort();
        let said = |n: &str| format!("Disconnected: the AWS SSM tunnel of {n} stopped answering — the next query opens a new one");
        let mut want = vec![(ids[0].clone(), said("ssm-a")), (ids[1].clone(), said("ssm-b"))];
        want.sort();
        assert_eq!(dropped, want);
        for id in &ids {
            let t = Instant::now();
            st.run_read_only(id.clone(), "select 1".into(), 1).await.expect("a new tunnel");
            assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
            st.disconnect(id.clone()).await.unwrap();
        }
        gone(fake.path()).await;
    }
}

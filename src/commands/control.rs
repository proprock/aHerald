//! Questions to, and orders for, the running resident, and the reports read from disk.
use super::{config_path, executable};
use aherald::cli::Cli;

/// `--remote-info`: the endpoint and token a guest needs.
pub fn remote_info(cli: &Cli) -> Result<(), String> {
    let path = config_path(cli)?;
    let config = aherald::config::Config::load(&path, cli.config.is_some())?;
    print!("{}", aherald::remote::info(&config, &path)?);
    Ok(())
}

/// `--hud-provision`: the Wi-Fi network, typed by the user, and this computer's HUD address and
/// token, sent to the device on `[hud] serial_port`.
pub fn hud_provision(cli: &Cli) -> Result<(), String> {
    use aherald::hud_provision::{ANSWER_TIMEOUT, Outcome, Provision, run};
    use std::io::IsTerminal;
    let path = config_path(cli)?;
    let config = aherald::config::Config::load(&path, cli.config.is_some())?;
    if !std::io::stdin().is_terminal() {
        return Err("--hud-provision requires an interactive terminal".into());
    }
    let port = config
        .hud
        .serial_port
        .clone()
        .ok_or("set [hud] serial_port in config.toml to the device's port first")?;
    let directory = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let token = aherald::remote::load_or_create_hud_token(directory)?;
    let suggested = config
        .remote
        .socket_addr()
        .ok()
        .filter(|addr| !addr.ip().is_loopback() && !addr.ip().is_unspecified())
        .map(|addr| format!("http://{addr}"));
    if !(config.hud.enabled && config.remote.enabled) {
        eprintln!(
            "Note: the device polls GET /v1/hud, which answers only with [hud] and [remote] enabled."
        );
    }
    let ssid = prompt("Wi-Fi name: ")?;
    // Moved, not copied, into the zeroing buffer of `Provision`.
    let psk = prompt_hidden("Wi-Fi password (empty for an open network): ")?;
    let url = match &suggested {
        Some(url) => {
            let typed = prompt(&format!("Address the device polls [{url}]: "))?;
            if typed.is_empty() { url.clone() } else { typed }
        }
        None => prompt("Address the device polls (http://THIS-COMPUTER:PORT): ")?,
    };
    let provision = Provision::new(&ssid, psk, &url, &token)?;
    println!("Sending to {port}…");
    match run(&port, &provision, ANSWER_TIMEOUT)? {
        Outcome::Provisioned => {
            println!("The device accepted the settings.");
            Ok(())
        }
        Outcome::Refused => Err("the device refused the settings; see its screen".into()),
        Outcome::NoAnswer => Err(format!(
            "the device on {port} did not answer within {} seconds; check that it runs the aHerald HUD firmware",
            ANSWER_TIMEOUT.as_secs()
        )),
    }
}

/// The serial port of the HUD device, from `[hud] serial_port`.
fn hud_port(cli: &Cli) -> Result<String, String> {
    let path = config_path(cli)?;
    let config = aherald::config::Config::load(&path, cli.config.is_some())?;
    config
        .hud
        .serial_port
        .ok_or_else(|| "set [hud] serial_port in config.toml to the device's port first".into())
}

/// What to say when the device did not answer a networks request.
fn no_networks_answer(port: &str, timeout: std::time::Duration) -> String {
    format!(
        "the device on {port} did not answer within {} seconds; it needs aHerald HUD firmware that keeps several networks",
        timeout.as_secs()
    )
}

/// `--hud-networks`: the Wi-Fi networks the device keeps, without their passwords (AH-356).
pub fn hud_networks(cli: &Cli) -> Result<(), String> {
    use aherald::hud_networks::{ANSWER_TIMEOUT, list};
    let port = hud_port(cli)?;
    let networks =
        list(&port, ANSWER_TIMEOUT)?.ok_or_else(|| no_networks_answer(&port, ANSWER_TIMEOUT))?;
    if networks.is_empty() {
        println!("The device keeps no Wi-Fi network.");
    }
    for network in networks {
        let open = if network.open { " (open)" } else { "" };
        println!("{}{open}  {}", network.ssid, network.url);
    }
    Ok(())
}

/// `--hud-forget-wifi SSID`: the device forgets that network (AH-356).
pub fn hud_forget_wifi(cli: &Cli) -> Result<(), String> {
    use aherald::hud_networks::{ANSWER_TIMEOUT, forget};
    let port = hud_port(cli)?;
    let ssid = cli
        .forget_ssid
        .as_deref()
        .ok_or("--hud-forget-wifi requires a network name")?;
    match forget(&port, ssid, ANSWER_TIMEOUT)? {
        Some(true) => {
            println!("The device forgot the network.");
            Ok(())
        }
        Some(false) => Err("the device does not keep that network".into()),
        None => Err(no_networks_answer(&port, ANSWER_TIMEOUT)),
    }
}

fn prompt(text: &str) -> Result<String, String> {
    use std::io::Write;
    print!("{text}");
    std::io::stdout().flush().map_err(|e| e.to_string())?;
    let mut line = String::new();
    if std::io::stdin()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?
        == 0
    {
        return Err("cancelled: input closed".into());
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// A line typed without echo; the echo comes back even when reading fails.
fn prompt_hidden(text: &str) -> Result<String, String> {
    let _quiet = NoEcho::new()?;
    let line = prompt(text);
    println!();
    line
}

#[cfg(unix)]
struct NoEcho(libc::termios);

#[cfg(unix)]
impl NoEcho {
    fn new() -> Result<Self, String> {
        // SAFETY: `termios` is plain data filled by `tcgetattr`; both calls get stdin and live
        // pointers.
        unsafe {
            let mut termios: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut termios) != 0 {
                return Err("cannot turn off the terminal echo".into());
            }
            let saved = termios;
            termios.c_lflag &= !libc::ECHO;
            termios.c_lflag |= libc::ECHONL;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios) != 0 {
                return Err("cannot turn off the terminal echo".into());
            }
            Ok(Self(saved))
        }
    }
}

#[cfg(unix)]
impl Drop for NoEcho {
    fn drop(&mut self) {
        // SAFETY: restores the settings read in `new` on stdin.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &self.0);
        }
    }
}

#[cfg(windows)]
struct NoEcho(windows::Win32::System::Console::CONSOLE_MODE);

#[cfg(windows)]
impl NoEcho {
    fn new() -> Result<Self, String> {
        use windows::Win32::System::Console::*;
        // SAFETY: the standard input handle is owned by the process; the mode is a live local.
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE).map_err(|_| "cannot reach the console")?;
            let mut mode = CONSOLE_MODE::default();
            GetConsoleMode(input, &mut mode).map_err(|_| "cannot turn off the console echo")?;
            SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT)
                .map_err(|_| "cannot turn off the console echo")?;
            Ok(Self(mode))
        }
    }
}

#[cfg(windows)]
impl Drop for NoEcho {
    fn drop(&mut self) {
        use windows::Win32::System::Console::*;
        // SAFETY: restores the mode read in `new` on the process's standard input.
        unsafe {
            if let Ok(input) = GetStdHandle(STD_INPUT_HANDLE) {
                let _ = SetConsoleMode(input, self.0);
            }
        }
    }
}

/// `--perf-report`: the timings of the debug log.
pub fn perf_report(cli: &Cli) -> Result<(), String> {
    let path = config_path(cli)?;
    let exe = executable()?;
    let directory = aherald::paths::diagnostic_dir_with(&exe, &path, |key| std::env::var_os(key))?;
    print!("{}", aherald::perf_report::report(&directory)?);
    Ok(())
}

/// `--status` and `--quit`: ask the resident, or say that none runs.
pub fn status_or_quit(cli: &Cli) -> Result<(), String> {
    // The configuration is not read, but a bad `--config` path is still reported first.
    config_path(cli)?;
    let scope = aherald::local::Scope::current("resident")?;
    let request = if cli.operation == Some(aherald::cli::Operation::Quit) {
        aherald::ipc::Request::Quit
    } else {
        aherald::ipc::Request::Status
    };
    match aherald::ipc::pipe::request(&scope, &request, std::time::Duration::from_millis(100)) {
        Ok(response) => println!(
            "{}",
            serde_json::to_string(&response).map_err(|_| "cannot encode status")?
        ),
        Err(_) => println!("{{\"running\":false}}"),
    }
    Ok(())
}

/// `--raw-output`: prints the last unparsed answer of a source exactly as the resident kept it.
/// The text goes to stdout, where it came from and how old it is to stderr.
pub fn raw_output(cli: &Cli) -> Result<(), String> {
    use aherald::ipc::{Request, Response};
    use std::io::Write;
    config_path(cli)?;
    let source = cli
        .raw_source
        .ok_or("--raw-output expects usage or statusline")?;
    let scope = aherald::local::Scope::current("resident")?;
    let response = aherald::ipc::pipe::request(
        &scope,
        &Request::RawOutput { source },
        std::time::Duration::from_millis(1000),
    )
    .map_err(|_| {
        "no running aHerald of this version answered (not running, or started before an upgrade)"
    })?;
    match response {
        Response::RawOutput {
            found: true,
            note,
            age_secs,
            body,
        } => {
            let mut out = std::io::stdout();
            let _ = out.write_all(body.as_bytes());
            if !body.ends_with('\n') {
                let _ = out.write_all(b"\n");
            }
            let _ = out.flush();
            eprintln!(
                "aHerald: {note}, received {}, {} bytes",
                aherald::card::age_text(age_secs.saturating_mul(1000)),
                body.len()
            );
            Ok(())
        }
        Response::RawOutput { note, .. } => Err(note),
        _ => Err("the running aHerald does not support --raw-output (restart it)".into()),
    }
}

/// `--hud-screenshot PATH`: the running resident, which holds the serial port, asks the HUD for its
/// screen; this process polls for it and writes the PNG.
pub fn hud_screenshot(cli: &Cli) -> Result<(), String> {
    config_path(cli)?;
    let path = cli
        .screenshot
        .clone()
        .ok_or("--hud-screenshot requires a file path")?;
    let scope = aherald::local::Scope::current("resident")?;
    screenshot(&scope, &path)
}

/// `--hud-show PAGE`: the HUD shows the page (AH-348), then, with `--hud-screenshot`, the
/// screenshot of it is taken.
pub fn hud_show(cli: &Cli) -> Result<(), String> {
    use aherald::ipc::{Request, Response};
    config_path(cli)?;
    let show = cli.show.clone().ok_or("--hud-show requires a page")?;
    let scope = aherald::local::Scope::current("resident")?;
    let mut request = Some(show);
    let shown = aherald::hud_show::take(
        |id| {
            let show = if id.is_none() { request.take() } else { None };
            match ask_resident(&scope, &Request::HudShow { show, id }, "--hud-show")? {
                Response::HudShow { show } => Ok(show),
                _ => Err(too_old("--hud-show")),
            }
        },
        std::thread::sleep,
    )?;
    eprintln!("aHerald: the HUD shows {}", shown.describe());
    match &cli.screenshot {
        Some(path) => screenshot(&scope, path),
        None => Ok(()),
    }
}

/// `--hud-diag PATH`: the running resident, which holds the serial port, asks the HUD for its
/// diagnostics (AH-367); this process polls for them and writes them as JSON.
pub fn hud_diag(cli: &Cli) -> Result<(), String> {
    use aherald::ipc::{Request, Response};
    use std::io::Write;
    config_path(cli)?;
    let path = cli
        .diag
        .clone()
        .ok_or("--hud-diag requires a file path or -")?;
    let scope = aherald::local::Scope::current("resident")?;
    let diag = aherald::hud_diag::take(
        |id| match ask_resident(&scope, &Request::HudDiag { id, from: None }, "--hud-diag")? {
            Response::HudDiag { diag } => Ok(diag),
            _ => Err(too_old("--hud-diag")),
        },
        std::thread::sleep,
    )?;
    let text = aherald::hud_diag::to_text(&diag);
    let summary = aherald::hud_diag::summary(&diag);
    if path.as_os_str() == "-" {
        let mut out = std::io::stdout();
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| format!("cannot write the diagnostics: {e}"))?;
        eprintln!("aHerald: HUD diagnostics, {summary}");
    } else {
        aherald::hud_diag::save(&diag, &path)?;
        eprintln!(
            "aHerald: HUD diagnostics written to {} ({summary})",
            path.display()
        );
    }
    Ok(())
}

/// `--hud-log PATH [--since N]`: the HUD's debug log, page by page (AH-367).
pub fn hud_log(cli: &Cli) -> Result<(), String> {
    use aherald::ipc::{Request, Response};
    use std::io::Write;
    config_path(cli)?;
    let path = cli
        .log
        .clone()
        .ok_or("--hud-log requires a file path or -")?;
    let scope = aherald::local::Scope::current("resident")?;
    let (events, next) = aherald::hud_diag::take_log(
        |id, from| {
            let from = id.is_none().then_some(from);
            match ask_resident(&scope, &Request::HudDiag { id, from }, "--hud-log")? {
                Response::HudDiag { diag } => Ok(diag),
                _ => Err(too_old("--hud-log")),
            }
        },
        std::thread::sleep,
        cli.since.unwrap_or(0),
    )?;
    let text = aherald::hud_diag::log_text(&events);
    if path.as_os_str() == "-" {
        let mut out = std::io::stdout();
        out.write_all(text.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| format!("cannot write the log: {e}"))?;
    } else {
        aherald::hud_diag::save_text(&text, &path)?;
    }
    eprintln!(
        "aHerald: HUD debug log, {} events; next time --since {next}",
        events.len()
    );
    Ok(())
}

fn screenshot(scope: &aherald::local::Scope, path: &std::path::Path) -> Result<(), String> {
    use aherald::ipc::{Request, Response};
    let ask = |id| match ask_resident(scope, &Request::HudShot { id }, "--hud-screenshot")? {
        Response::HudShot { shot } => Ok(shot),
        _ => Err(too_old("--hud-screenshot")),
    };
    let frame = aherald::hud_shot::take(ask, std::thread::sleep)?;
    aherald::hud_shot::save_png(&frame, path)?;
    eprintln!(
        "aHerald: HUD screenshot {} x {} written to {}",
        frame.width(),
        frame.height(),
        path.display()
    );
    Ok(())
}

/// One request to the running resident; the error says whether none runs or it is too old for
/// `flag`.
fn ask_resident(
    scope: &aherald::local::Scope,
    request: &aherald::ipc::Request,
    flag: &str,
) -> Result<aherald::ipc::Response, String> {
    use aherald::ipc::{Request, pipe};
    use std::time::Duration;
    pipe::request_if_running(scope, request, Duration::from_millis(1000)).map_err(|_| {
        // An older resident cannot read the request and drops the connection; one that answers
        // its status is running.
        match pipe::request_if_running(scope, &Request::Status, Duration::from_millis(300)) {
            Ok(_) => too_old(flag),
            Err(_) => "aHerald is not running (start it with [hud] serial_port set)".into(),
        }
    })
}

fn too_old(flag: &str) -> String {
    format!("the running aHerald does not support {flag} (restart it)")
}

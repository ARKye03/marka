//! `marka-net` subcommands: they talk to NetworkManager through `Client`.

use std::io::{BufRead, Write};
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use serde::Serialize;
use zeroize::Zeroizing;

use crate::watch::{next_burst, status_line};
use crate::{Client, ConnState, NetError, Network, SETTLE, Secret, Snapshot, VpnState};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Switch {
    On,
    Off,
    Toggle,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum Command {
    /// Show NetworkManager, Wi-Fi, wired, VPN and airplane state
    Status {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// List Wi-Fi networks in range
    List {
        /// Print JSON
        #[arg(long)]
        json: bool,
    },
    /// Ask for a fresh Wi-Fi scan
    Scan,
    /// Connect to a Wi-Fi network
    Connect {
        ssid: String,
        /// Read the password from the first line of stdin
        #[arg(long)]
        password_stdin: bool,
    },
    /// Disconnect Wi-Fi without letting autoconnect pick another network
    Disconnect,
    /// Delete the saved profiles of a Wi-Fi network
    Forget { ssid: String },
    /// Turn Wi-Fi on or off
    Wifi { state: Switch },
    /// Turn airplane mode on or off
    Airplane { state: Switch },
    /// Print a status line on every change
    Watch,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub code: u8,
}

fn failure(e: &NetError) -> Output {
    Output {
        stderr: format!("marka-net: {e}\n"),
        code: 1,
        ..Output::default()
    }
}

/// Reads one line from `r`, without its line ending.
pub fn read_password(r: &mut impl BufRead) -> Result<Secret, NetError> {
    let mut line = Zeroizing::new(String::new());
    r.read_line(&mut line)
        .map_err(|e| NetError::Failed(e.to_string()))?;
    let text = line.strip_suffix('\n').unwrap_or(&line);
    Secret::new(text.strip_suffix('\r').unwrap_or(text).to_owned())
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

pub fn format_status(s: &Snapshot) -> String {
    let mut out = format!(
        "networkmanager: {}\n",
        if s.nm { "running" } else { "not running" }
    );
    let wifi = s.wifi.as_ref().map_or("unavailable", |w| on_off(w.enabled));
    out += &format!("wifi: {wifi}\n");
    if let Some(n) = s.connected() {
        out += &format!("connected: {}\n", n.name);
    }
    if let Some(w) = &s.wired {
        let state = if w.connected {
            "connected"
        } else {
            "disconnected"
        };
        out += &format!("wired: {} {state}\n", w.iface);
    }
    for v in &s.vpns {
        let state = match v.state {
            VpnState::Connecting => "connecting",
            VpnState::Connected => "connected",
        };
        out += &format!("vpn: {} {state}\n", v.name);
    }
    let airplane = s.airplane.map_or("unavailable", on_off);
    out + &format!("airplane: {airplane}\n")
}

pub fn format_list(nets: &[Network]) -> String {
    nets.iter()
        .map(|n| {
            let mark = match n.state {
                ConnState::Connected => '*',
                ConnState::Connecting => '~',
                ConnState::Idle => ' ',
            };
            let security = format!("{:?}", n.security).to_lowercase();
            let saved = if n.saved.is_some() { "saved" } else { "" };
            format!(
                "{mark} {:>3}  {security:<10} {saved:<5} {}\n",
                n.strength, n.name
            )
        })
        .collect()
}

fn json(v: &impl Serialize) -> Result<String, NetError> {
    let mut out = serde_json::to_string(v).map_err(|e| NetError::Failed(e.to_string()))?;
    out.push('\n');
    Ok(out)
}

async fn go(cmd: Command, client: &Client, stdin: &mut impl BufRead) -> Result<String, NetError> {
    match cmd {
        Command::Status { json: true } => json(&client.snapshot().await?),
        Command::Status { json: false } => Ok(format_status(&client.snapshot().await?)),
        Command::List { json: as_json } => {
            let snap = client.snapshot().await?;
            let nets = snap.wifi.as_ref().map_or(&[][..], |w| &w.networks);
            if as_json {
                json(&nets)
            } else {
                Ok(format_list(nets))
            }
        }
        Command::Scan => client.scan().await.map(|()| String::new()),
        Command::Connect {
            ssid,
            password_stdin,
        } => {
            let psk = password_stdin.then(|| read_password(stdin)).transpose()?;
            client.connect(ssid.as_bytes(), psk).await?;
            Ok(String::new())
        }
        Command::Disconnect => client.disconnect().await.map(|()| String::new()),
        Command::Forget { ssid } => match client.forget(ssid.as_bytes()).await? {
            0 => Err(NetError::Failed(format!(
                "no saved network named \"{ssid}\""
            ))),
            _ => Ok(String::new()),
        },
        Command::Wifi { state } => {
            let on = match state {
                Switch::On => true,
                Switch::Off => false,
                Switch::Toggle => {
                    let snap = client.snapshot().await?;
                    let enabled = snap.wifi.is_some_and(|w| w.enabled);
                    !(enabled && snap.airplane != Some(true))
                }
            };
            client.set_wifi(on).await.map(|()| String::new())
        }
        Command::Airplane { state } => {
            let on = match state {
                Switch::On => true,
                Switch::Off => false,
                Switch::Toggle => client.snapshot().await?.airplane != Some(true),
            };
            client.set_airplane(on).await.map(|()| String::new())
        }
        Command::Watch => Err(NetError::Failed("watch is interactive".into())),
    }
}

/// Runs a one-shot command; `watch` streams, so `execute` handles it.
pub async fn run(cmd: Command, client: &Client, stdin: &mut impl BufRead) -> Output {
    match go(cmd, client, stdin).await {
        Ok(stdout) => Output {
            stdout,
            ..Output::default()
        },
        Err(e) => failure(&e),
    }
}

async fn watch(client: &Client) -> Output {
    let mut changes = match client.changes().await {
        Ok(changes) => changes,
        Err(e) => return failure(&e),
    };
    let mut stdout = std::io::stdout();
    loop {
        let snap = match client.snapshot().await {
            Ok(snap) => snap,
            Err(e) => return failure(&e),
        };
        let printed = writeln!(stdout, "{}", status_line(&snap)).and_then(|()| stdout.flush());
        if printed.is_err() || !next_burst(&mut changes, SETTLE).await {
            return Output::default();
        }
    }
}

/// Runs `cmd` against the system bus, prints the result and returns the exit status.
pub fn execute(cmd: Command) -> ExitCode {
    let out = smol::block_on(async {
        let Ok(client) = Client::system().await else {
            return failure(&NetError::NoNm);
        };
        if cmd == Command::Watch {
            return watch(&client).await;
        }
        run(cmd, &client, &mut std::io::stdin().lock()).await
    });
    let _ = std::io::stdout().write_all(out.stdout.as_bytes());
    let _ = std::io::stderr().write_all(out.stderr.as_bytes());
    ExitCode::from(out.code)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::Duration;

    use clap::Parser;

    use super::*;
    use crate::fake::{self, FakeAp, FakeState};
    use crate::testbus::TestBus;
    use crate::watch::status_line;
    use crate::{Security, Vpn, Wifi, Wired};

    #[derive(Parser, Debug)]
    struct Harness {
        #[command(subcommand)]
        command: Command,
    }

    fn parse(args: &[&str]) -> Result<Command, clap::Error> {
        let argv = ["marka-net"].iter().chain(args);
        Harness::try_parse_from(argv).map(|h| h.command)
    }

    #[test]
    fn parse_commands() {
        assert_eq!(
            parse(&["status", "--json"]).unwrap(),
            Command::Status { json: true }
        );
        assert_eq!(parse(&["list"]).unwrap(), Command::List { json: false });
        assert_eq!(
            parse(&["connect", "Home", "--password-stdin"]).unwrap(),
            Command::Connect {
                ssid: "Home".into(),
                password_stdin: true
            }
        );
        assert_eq!(
            parse(&["forget", "Home"]).unwrap(),
            Command::Forget {
                ssid: "Home".into()
            }
        );
        assert_eq!(
            parse(&["wifi", "toggle"]).unwrap(),
            Command::Wifi {
                state: Switch::Toggle
            }
        );
        assert_eq!(
            parse(&["airplane", "on"]).unwrap(),
            Command::Airplane { state: Switch::On }
        );
        assert_eq!(parse(&["watch"]).unwrap(), Command::Watch);
        assert!(parse(&["connect"]).is_err());
        assert!(parse(&["wifi", "maybe"]).is_err());
        assert!(parse(&["connect", "Home", "--password", "x"]).is_err());
    }

    #[test]
    fn read_password_strips_newline() {
        let read = |s: &str| read_password(&mut Cursor::new(s.to_owned()));
        assert_eq!(read("hunter22\n").unwrap().expose(), "hunter22");
        assert_eq!(read("hunter22\r\n").unwrap().expose(), "hunter22");
        assert_eq!(read("hunter22").unwrap().expose(), "hunter22");
        assert_eq!(read("short\n").err(), Some(NetError::InvalidPassword));
        assert_eq!(read("").err(), Some(NetError::InvalidPassword));
    }

    fn net(name: &str, strength: u8, security: Security, saved: bool, state: ConnState) -> Network {
        Network {
            ssid: name.as_bytes().to_vec(),
            name: name.into(),
            strength,
            security,
            saved: saved.then(|| "/s/1".into()),
            state,
            ..Default::default()
        }
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            nm: true,
            wifi: Some(Wifi {
                enabled: true,
                hw_enabled: true,
                networks: vec![
                    net("Home", 80, Security::Psk, true, ConnState::Connected),
                    net("Cafe", 7, Security::Open, false, ConnState::Connecting),
                    net("Corp", 100, Security::Enterprise, false, ConnState::Idle),
                ],
                ..Default::default()
            }),
            wired: Some(Wired {
                iface: "enp3s0".into(),
                connected: false,
            }),
            vpns: vec![
                Vpn {
                    name: "work-wg".into(),
                    state: VpnState::Connected,
                },
                Vpn {
                    name: "lab".into(),
                    state: VpnState::Connecting,
                },
            ],
            airplane: Some(false),
        }
    }

    #[test]
    fn format_status_lines() {
        assert_eq!(
            format_status(&snapshot()),
            "networkmanager: running\nwifi: on\nconnected: Home\nwired: enp3s0 disconnected\n\
             vpn: work-wg connected\nvpn: lab connecting\nairplane: off\n"
        );
        assert_eq!(
            format_status(&Snapshot::default()),
            "networkmanager: not running\nwifi: unavailable\nairplane: unavailable\n"
        );
        let mut off = snapshot();
        off.wifi.as_mut().unwrap().enabled = false;
        off.airplane = Some(true);
        let text = format_status(&off);
        assert!(text.contains("wifi: off\n") && text.contains("airplane: on\n"));
    }

    #[test]
    fn format_list_marks_state() {
        let nets = snapshot().wifi.unwrap().networks;
        assert_eq!(
            format_list(&nets),
            "*  80  psk        saved Home\n\
             ~   7  open             Cafe\n\
             \x20 100  enterprise       Corp\n"
        );
        assert_eq!(format_list(&[]), "");
    }

    #[test]
    fn status_line_shape() {
        assert_eq!(
            status_line(&snapshot()),
            "nm=up wifi=on connected=\"Home\" networks=3 wired=enp3s0:down vpn=work-wg,lab airplane=off"
        );
        assert_eq!(
            status_line(&Snapshot::default()),
            "nm=down wifi=none connected=- networks=0 wired=- vpn=- airplane=-"
        );
    }

    async fn within<T>(f: impl Future<Output = T>) -> T {
        smol::future::or(async { Some(f.await) }, async {
            smol::Timer::after(Duration::from_secs(10)).await;
            None
        })
        .await
        .expect("timed out")
    }

    async fn cli(client: &Client, args: &[&str], stdin: &str) -> Output {
        let mut stdin = Cursor::new(stdin.to_owned());
        run(parse(args).unwrap(), client, &mut stdin).await
    }

    #[test]
    fn cli_connect_through_fake() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(within(async {
            let mut state = FakeState::with_wifi(30);
            state.aps = vec![FakeAp {
                rsn: 0x100,
                ..fake::ap(1, "Home", 70)
            }];
            state.password = Some("hunter22".into());
            let _nm = fake::serve(&bus, state).await;
            let client = Client::with_connection(bus.connect().await.unwrap(), false);

            let out = cli(&client, &["connect", "Home"], "").await;
            assert_eq!(out.code, 1);
            assert!(out.stderr.contains("needs a password"), "{out:?}");

            let out = cli(
                &client,
                &["connect", "Home", "--password-stdin"],
                "hunter22\n",
            )
            .await;
            assert_eq!(out.code, 0, "{out:?}");

            let out = cli(&client, &["list", "--json"], "").await;
            let rows: Vec<serde_json::Value> = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(rows[0]["name"], "Home");

            let out = cli(&client, &["forget", "Nowhere"], "").await;
            assert_eq!(out.code, 1);
            assert!(out.stderr.contains("no saved network named \"Nowhere\""));
            assert_eq!(cli(&client, &["forget", "Home"], "").await.code, 0);

            let out = cli(&client, &["status", "--json"], "").await;
            let v: serde_json::Value = serde_json::from_str(&out.stdout).unwrap();
            assert_eq!(v["nm"], true);
            assert_eq!(cli(&client, &["watch"], "").await.code, 1);
        }));
    }
}

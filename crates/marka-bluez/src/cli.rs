use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use clap::{Parser, Subcommand, ValueEnum};
use serde::Serialize;
use smol::channel::Receiver;
use smol::stream::StreamExt;

use crate::agent::AgentOptions;
use crate::blocked::{is_blocked, watch_blocked};
use crate::client::{Bluez, Discovery};
use crate::model::{Adapter, Bt, Device, Event, Model, PowerState};
use crate::prompt::{AgentEvent, Prompt, PromptKind, PromptReply};

#[derive(Parser, Debug)]
#[command(version, about = "Marka Bluetooth control")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug, PartialEq, Eq)]
pub enum Command {
    /// Adapter state and connected devices
    Status,
    /// Paired and discovered devices
    Devices {
        #[arg(long)]
        json: bool,
    },
    /// Turn the adapter on or off
    Power {
        state: OnOff,
    },
    /// Discover devices for a while, then list them
    Scan {
        #[arg(long, default_value_t = 10)]
        secs: u64,
    },
    /// Pair with a device (prompts on the terminal)
    Pair {
        addr: String,
    },
    Connect {
        addr: String,
    },
    Disconnect {
        addr: String,
    },
    Trust {
        addr: String,
    },
    Untrust {
        addr: String,
    },
    /// Remove a paired device
    Forget {
        addr: String,
    },
}

#[derive(ValueEnum, Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnOff {
    On,
    Off,
}

pub fn format_status(bt: &Bt, blocked: bool) -> String {
    let Bt::Ready { adapter, .. } = bt else {
        return unavailable(bt).into();
    };
    let state = if blocked {
        "blocked"
    } else if adapter.powered {
        "on"
    } else {
        "off"
    };
    let mut out = format!("{}: {state}", adapter.alias);
    if adapter.discovering {
        out.push_str(", discovering");
    }
    let mut connected = bt.connected();
    connected.sort_by_cached_key(|d| d.alias.to_lowercase());
    for d in connected {
        out.push_str(&format!("\nconnected: {} ({})", d.alias, d.address));
        if let Some(pct) = d.battery {
            out.push_str(&format!(" {pct}%"));
        }
    }
    out
}

fn unavailable(bt: &Bt) -> &'static str {
    match bt {
        Bt::Down => "Bluetooth service not running",
        _ => "No Bluetooth adapter",
    }
}

#[derive(Serialize)]
struct DeviceRow<'a> {
    address: &'a str,
    alias: &'a str,
    paired: bool,
    trusted: bool,
    connected: bool,
    rssi: Option<i16>,
    battery: Option<u8>,
}

pub fn format_devices(bt: &Bt, json: bool) -> String {
    let devices: Vec<&Device> = bt.paired().into_iter().chain(bt.discovered()).collect();
    if json {
        let rows: Vec<_> = devices
            .iter()
            .map(|d| DeviceRow {
                address: &d.address,
                alias: &d.alias,
                paired: d.is_paired(),
                trusted: d.trusted,
                connected: d.connected,
                rssi: d.rssi,
                battery: d.battery,
            })
            .collect();
        return serde_json::to_string_pretty(&rows).expect("rows serialize");
    }
    devices
        .iter()
        .map(|d| {
            format!(
                "{}  {}  {}  {}",
                d.address,
                if d.is_paired() { "paired" } else { "new" },
                if d.connected { "connected" } else { "-" },
                d.alias
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn execute(cmd: Command) -> ExitCode {
    let result = smol::block_on(async {
        let bluez = Bluez::system().await.map_err(|e| e.to_string())?;
        run(cmd, &bluez, &mut std::io::stdout()).await
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("marka-bt: {e}");
            ExitCode::FAILURE
        }
    }
}

fn ready(bt: &Bt) -> Result<&Adapter, String> {
    bt.adapter().ok_or_else(|| unavailable(bt).to_owned())
}

fn lookup<'a>(bt: &'a Bt, addr: &str) -> Result<&'a Device, String> {
    ready(bt)?;
    bt.find(addr)
        .ok_or_else(|| format!("no device {addr} (run `marka-bt scan` to discover devices)"))
}

pub async fn run(cmd: Command, bluez: &Arc<Bluez>, out: &mut impl Write) -> Result<(), String> {
    let agent = match cmd {
        Command::Pair { .. } => Some(
            bluez
                .serve_agent(AgentOptions {
                    default: false,
                    notifier: None,
                })
                .await
                .map_err(|e| e.to_string())?,
        ),
        _ => None,
    };
    let mut events = bluez.watch();
    let mut model = Model::default();
    while let Some(e) = events.next().await {
        let settled = matches!(e, Event::Snapshot(_) | Event::Down);
        model.apply(e);
        if settled {
            break;
        }
    }
    // Only scan keeps polling the stream: an unpolled one fills zbus's message queue during long calls.
    let mut events = matches!(cmd, Command::Scan { .. }).then_some(events);
    let bt = model.bt();
    let write_err = |e: std::io::Error| e.to_string();
    match cmd {
        Command::Status => {
            let power = bt.adapter().map_or(PowerState::Off, |a| a.power);
            let rfkill = match watch_blocked() {
                Some(mut s) => s.next().await,
                None => None,
            };
            writeln!(out, "{}", format_status(&bt, is_blocked(rfkill, power))).map_err(write_err)
        }
        Command::Devices { json } => {
            ready(&bt)?;
            writeln!(out, "{}", format_devices(&bt, json)).map_err(write_err)
        }
        Command::Power { state } => {
            let adapter = ready(&bt)?;
            bluez.set_powered(&adapter.path, state == OnOff::On).await
        }
        Command::Scan { secs } => {
            let adapter = ready(&bt)?;
            let scan = Discovery::start(bluez, adapter.path.clone()).await?;
            let deadline = smol::Timer::after(Duration::from_secs(secs));
            smol::future::or(
                async {
                    while let Some(e) = events.as_mut().expect("kept for scan").next().await {
                        model.apply(e);
                    }
                },
                async {
                    deadline.await;
                },
            )
            .await;
            writeln!(out, "{}", format_devices(&model.bt(), false)).map_err(write_err)?;
            // Stop before exiting: the guard's own stop is detached and may not get to run.
            bluez.shutdown().await;
            drop(scan);
            Ok(())
        }
        Command::Pair { addr } => {
            let dev = lookup(&bt, &addr)?;
            if !model.agent_ok() {
                return Err("could not register the pairing agent".into());
            }
            let agent = agent.expect("served for pair");
            let pair = bluez.pair(&dev.path);
            let prompts = async {
                answer_prompts(&agent, &bt, out).await;
                std::future::pending::<Result<(), String>>().await
            };
            smol::future::or(pair, prompts).await
        }
        Command::Connect { addr } => bluez.connect(&lookup(&bt, &addr)?.path).await,
        Command::Disconnect { addr } => bluez.disconnect(&lookup(&bt, &addr)?.path).await,
        Command::Trust { addr } => bluez.set_trusted(&lookup(&bt, &addr)?.path, true).await,
        Command::Untrust { addr } => bluez.set_trusted(&lookup(&bt, &addr)?.path, false).await,
        Command::Forget { addr } => {
            let dev = lookup(&bt, &addr)?;
            bluez.forget(&ready(&bt)?.path, &dev.path).await
        }
    }
}

fn read_line() -> Option<String> {
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => Some(line.trim().to_owned()),
    }
}

fn digits(line: Option<String>) -> Option<String> {
    line.filter(|l| !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit()))
}

// shortcut: stdin is read on the executor thread, which stalls the pair timeout while waiting; fine for a one-shot CLI.
async fn answer_prompts(agent: &Receiver<AgentEvent>, bt: &Bt, out: &mut impl Write) {
    let mut shown = None;
    while let Ok(event) = agent.recv().await {
        let AgentEvent::Prompt(prompt) = event else {
            continue;
        };
        let alias = bt
            .device(&prompt.device)
            .map_or_else(|| prompt.device.as_str().to_owned(), |d| d.alias.clone());
        respond(prompt, &alias, &mut shown, out);
    }
}

fn respond(prompt: Prompt, alias: &str, shown: &mut Option<String>, out: &mut impl Write) {
    let reply = match &prompt.kind {
        PromptKind::Confirm { passkey } => {
            let _ = write!(out, "Confirm passkey {passkey:06} on {alias} [y/N] ");
            let _ = out.flush();
            let yes = read_line()
                .is_some_and(|l| l.eq_ignore_ascii_case("y") || l.eq_ignore_ascii_case("yes"));
            if yes {
                PromptReply::Accept
            } else {
                PromptReply::Cancel
            }
        }
        PromptKind::EnterPin => {
            let _ = write!(out, "Enter the PIN for {alias}: ");
            let _ = out.flush();
            digits(read_line()).map_or(PromptReply::Cancel, PromptReply::Pin)
        }
        PromptKind::EnterPasskey => {
            let _ = write!(out, "Enter the passkey shown on {alias}: ");
            let _ = out.flush();
            digits(read_line())
                .and_then(|l| l.parse::<u32>().ok())
                .filter(|p| *p <= 999_999)
                .map_or(PromptReply::Cancel, PromptReply::Passkey)
        }
        PromptKind::DisplayPin { pin } => {
            return display(format!("Type {pin} on {alias}"), shown, out);
        }
        PromptKind::DisplayPasskey { passkey, .. } => {
            return display(format!("Type {passkey:06} on {alias}"), shown, out);
        }
    };
    prompt.answer(reply);
}

fn display(text: String, shown: &mut Option<String>, out: &mut impl Write) {
    if shown.as_deref() != Some(&text) {
        let _ = writeln!(out, "{text}");
        *shown = Some(text);
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use clap::Parser;
    use zbus::zvariant::OwnedObjectPath;

    use super::*;
    use crate::fake::FakeBluez;
    use crate::model::{Adapter, Device, PowerState};
    use crate::testbus::TestBus;

    fn parse(args: &[&str]) -> Result<Command, clap::Error> {
        Cli::try_parse_from(["marka-bt"].iter().chain(args)).map(|c| c.command)
    }

    fn path(s: &str) -> OwnedObjectPath {
        OwnedObjectPath::try_from(s).unwrap()
    }

    fn adapter(powered: bool, discovering: bool) -> Adapter {
        Adapter {
            path: path("/org/bluez/hci0"),
            alias: "laptop".into(),
            powered,
            power: if powered {
                PowerState::On
            } else {
                PowerState::Off
            },
            discovering,
        }
    }

    fn device(addr: &str, alias: &str, paired: bool, connected: bool) -> Device {
        Device {
            path: path(&format!("/org/bluez/hci0/dev_{}", addr.replace(':', "_"))),
            address: addr.into(),
            alias: alias.into(),
            name: Some(alias.into()),
            icon: None,
            paired,
            bonded: false,
            trusted: paired,
            connected,
            rssi: (!paired).then_some(-60),
            battery: None,
        }
    }

    fn ready(adapter: Adapter, devices: Vec<Device>) -> Bt {
        Bt::Ready {
            adapter,
            devices: devices
                .into_iter()
                .map(|d| (d.path.clone(), d))
                .collect::<HashMap<_, _>>(),
        }
    }

    #[test]
    fn parse_commands() {
        assert_eq!(
            parse(&["devices", "--json"]).unwrap(),
            Command::Devices { json: true }
        );
        assert_eq!(
            parse(&["power", "on"]).unwrap(),
            Command::Power { state: OnOff::On }
        );
        assert_eq!(parse(&["scan"]).unwrap(), Command::Scan { secs: 10 });
        assert_eq!(
            parse(&["scan", "--secs", "3"]).unwrap(),
            Command::Scan { secs: 3 }
        );
        assert_eq!(
            parse(&["pair", "AA:BB:CC:DD:EE:FF"]).unwrap(),
            Command::Pair {
                addr: "AA:BB:CC:DD:EE:FF".into()
            }
        );
        assert!(parse(&["power", "maybe"]).is_err());
        assert!(parse(&["pair"]).is_err());
    }

    #[test]
    fn status_text() {
        assert_eq!(
            format_status(&Bt::Down, false),
            "Bluetooth service not running"
        );
        assert_eq!(format_status(&Bt::NoAdapter, false), "No Bluetooth adapter");
        let mut buds = device("AA:BB:CC:DD:EE:01", "WH-1000XM4", true, true);
        buds.battery = Some(80);
        let bt = ready(adapter(true, false), vec![buds]);
        assert_eq!(
            format_status(&bt, false),
            "laptop: on\nconnected: WH-1000XM4 (AA:BB:CC:DD:EE:01) 80%"
        );
        assert_eq!(
            format_status(&bt, true),
            "laptop: blocked\nconnected: WH-1000XM4 (AA:BB:CC:DD:EE:01) 80%"
        );
        assert_eq!(
            format_status(&ready(adapter(false, false), vec![]), false),
            "laptop: off"
        );
        assert_eq!(
            format_status(&ready(adapter(true, true), vec![]), false),
            "laptop: on, discovering"
        );
    }

    #[test]
    fn devices_table_and_json() {
        let bt = ready(
            adapter(true, true),
            vec![
                device("AA:BB:CC:DD:EE:02", "Pixel 8", false, false),
                device("AA:BB:CC:DD:EE:01", "Buds", true, true),
            ],
        );
        assert_eq!(
            format_devices(&bt, false),
            "AA:BB:CC:DD:EE:01  paired  connected  Buds\nAA:BB:CC:DD:EE:02  new  -  Pixel 8"
        );
        let json: serde_json::Value = serde_json::from_str(&format_devices(&bt, true)).unwrap();
        let list = json.as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["address"], "AA:BB:CC:DD:EE:01");
        assert_eq!(list[0]["paired"], true);
        assert_eq!(list[1]["rssi"], -60);
        assert!(list[1]["battery"].is_null());
        assert_eq!(format_devices(&Bt::Down, false), "");
    }

    #[test]
    fn connect_by_address_through_bus() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let fake = FakeBluez::serve(&bus).await;
            fake.add_device("AA:BB:CC:DD:EE:30", "Pad", None).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let cmd = Command::Connect {
                addr: "aa:bb:cc:dd:ee:30".into(),
            };
            run(cmd, &bluez, &mut Vec::new()).await.unwrap();
            assert!(fake.calls().iter().any(|c| c.starts_with("Connect ")));
        });
    }

    #[test]
    fn unknown_address_errors() {
        let Some(bus) = TestBus::start() else {
            return;
        };
        smol::block_on(async {
            let _fake = FakeBluez::serve(&bus).await;
            let bluez = Bluez::new(bus.connect().await.unwrap());
            let cmd = Command::Connect {
                addr: "00:11:22:33:44:55".into(),
            };
            let err = run(cmd, &bluez, &mut Vec::new()).await.unwrap_err();
            assert!(err.contains("no device"), "{err}");
        });
    }
}

use std::collections::{HashMap, HashSet};

use crate::{Device, User, sort};

pub(crate) type Props = HashMap<String, String>;

struct Link {
    output: u32,
    input: u32,
    active: bool,
}

/// The parts of the PipeWire graph that tell which app receives video or sound from where.
/// Objects may arrive in any order and share one id space.
#[derive(Default)]
pub(crate) struct Graph {
    nodes: HashMap<u32, Props>,
    clients: HashMap<u32, Props>,
    links: HashMap<u32, Link>,
}

/// A stream that accepts any format is `Unknown` until the producer tells what it is.
const ANY_INPUT: &str = "Stream/Input/Unknown";

pub(crate) fn may_consume_video(props: &Props) -> bool {
    matches!(
        get(props, "media.class"),
        Some("Stream/Input/Video" | ANY_INPUT)
    )
}

/// The producer alone is enough, because an app can give its own node any class.
fn consumes_video(node: &Props, producer: &Props) -> bool {
    get(producer, "media.class").is_some_and(|c| c.contains("Video"))
        || get(node, "media.class") == Some("Stream/Input/Video")
}

/// PulseAudio lists only `Stream/Input/Audio`, so a JACK app has to be found here.
fn records_outside_pulse(node: &Props, producer: &Props) -> bool {
    matches!(
        get(producer, "media.class"),
        Some("Audio/Source" | "Audio/Source/Virtual" | "Audio/Duplex")
    ) && get(node, "media.class") != Some("Stream/Input/Audio")
}

fn device(node: &Props, producer: &Props) -> Option<Device> {
    if records_outside_pulse(node, producer) {
        return Some(Device::Mic);
    }
    consumes_video(node, producer).then(|| match get(producer, "media.role") {
        Some("Camera") => Device::Camera,
        _ => Device::Screen,
    })
}

fn get<'a>(props: &'a Props, key: &str) -> Option<&'a str> {
    props.get(key).map(String::as_str).filter(|v| !v.is_empty())
}

/// `application.process.id` is not used because an app can set it to anything.
fn server_pid(client: &Props) -> Option<u32> {
    // The portal opens the connection and hands it to the app, so the pid here is the portal's.
    if client.contains_key("pipewire.access.portal.app_id") {
        return None;
    }
    get(client, "pipewire.sec.pid")?.parse().ok()
}

/// PipeWire leaves the properties out of an update that did not change them.
fn insert(objects: &mut HashMap<u32, Props>, id: u32, props: Props) {
    let known = objects.entry(id).or_default();
    if !props.is_empty() {
        *known = props;
    }
}

impl Graph {
    pub(crate) fn node(&mut self, id: u32, props: Props) {
        insert(&mut self.nodes, id, props);
    }

    pub(crate) fn client(&mut self, id: u32, props: Props) {
        insert(&mut self.clients, id, props);
    }

    pub(crate) fn link(&mut self, id: u32, output: u32, input: u32, active: bool) {
        self.links.insert(
            id,
            Link {
                output,
                input,
                active,
            },
        );
    }

    pub(crate) fn remove(&mut self, id: u32) {
        self.nodes.remove(&id);
        self.clients.remove(&id);
        self.links.remove(&id);
    }

    /// Sorted by device and then name, with each app once per device.
    pub(crate) fn users(&self) -> Vec<User> {
        let mut users: Vec<User> = self.links.values().filter_map(|l| self.user(l)).collect();
        sort(&mut users);
        let mut seen = HashSet::new();
        users.retain(|u| {
            seen.insert(match u.pid {
                Some(pid) => (u.device, Some(pid), String::new()),
                None => (u.device, None, u.app_name.clone()),
            })
        });
        users
    }

    fn user(&self, link: &Link) -> Option<User> {
        if !link.active {
            return None;
        }
        let producer = self.nodes.get(&link.output)?;
        let node = self.nodes.get(&link.input)?;
        let device = device(node, producer)?;
        let client = self.clients.get(&get(node, "client.id")?.parse().ok()?)?;
        let either = |key| get(node, key).or_else(|| get(client, key));

        let binary = either("application.process.binary");
        Some(User {
            device,
            app_name: either("application.name")
                .or(binary)
                .or_else(|| get(node, "node.name"))
                .unwrap_or_default()
                .to_string(),
            icon: either("application.icon-name")
                .or(binary)
                .map(str::to_string),
            pid: server_pid(client),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAMERA: u32 = 82;
    const SCREEN: u32 = 90;
    const CLIENT: u32 = 100;
    const APP: u32 = 101;
    const LINK: u32 = 102;

    fn props(pairs: &[(&str, &str)]) -> Props {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    fn consumer(client: u32, extra: &[(&str, &str)]) -> Props {
        let mut p = props(&[
            ("media.class", "Stream/Input/Video"),
            ("client.id", &client.to_string()),
        ]);
        p.extend(props(extra));
        p
    }

    /// A camera, a screen and one app that is not linked to either yet.
    fn graph() -> Graph {
        let mut g = Graph::default();
        g.node(
            CAMERA,
            props(&[("media.class", "Video/Source"), ("media.role", "Camera")]),
        );
        g.node(SCREEN, props(&[("media.class", "Video/Source")]));
        g.client(CLIENT, props(&[("pipewire.sec.pid", "4242")]));
        g.node(APP, consumer(CLIENT, &[("application.name", "Brave")]));
        g
    }

    fn user(device: Device, name: &str) -> User {
        User {
            device,
            app_name: name.into(),
            icon: None,
            pid: Some(4242),
        }
    }

    fn names(g: &Graph) -> Vec<(Device, String)> {
        g.users()
            .into_iter()
            .map(|u| (u.device, u.app_name))
            .collect()
    }

    #[test]
    fn camera_user_is_the_consumer() {
        let mut g = graph();
        assert_eq!(g.users(), []);
        g.link(LINK, CAMERA, APP, true);
        assert_eq!(g.users(), [user(Device::Camera, "Brave")]);
    }

    #[test]
    fn other_video_sources_are_the_screen() {
        let mut g = graph();
        g.link(LINK, SCREEN, APP, true);
        assert_eq!(g.users(), [user(Device::Screen, "Brave")]);
    }

    #[test]
    fn an_app_cannot_hide_behind_another_class() {
        for class in ["Video/Sink", "Stream/Input/Audio", ""] {
            let mut g = graph();
            g.node(
                APP,
                consumer(
                    CLIENT,
                    &[("media.class", class), ("application.name", "Brave")],
                ),
            );
            g.link(LINK, CAMERA, APP, true);
            assert_eq!(g.users(), [user(Device::Camera, "Brave")], "{class:?}");
        }
    }

    /// Seen from `pw-jack ffmpeg -f jack`.
    #[test]
    fn a_jack_app_uses_the_microphone() {
        const MIC: u32 = 34;
        const SPEAKERS: u32 = 33;
        let mut g = graph();
        g.node(SPEAKERS, props(&[("media.class", "Audio/Sink")]));
        g.node(
            APP,
            props(&[("client.id", "100"), ("application.name", "Ardour")]),
        );
        g.link(LINK, SPEAKERS, APP, true);
        assert_eq!(g.users(), []);
        g.link(LINK, MIC, APP, true);
        for class in ["Audio/Source", "Audio/Source/Virtual", "Audio/Duplex"] {
            g.node(MIC, props(&[("media.class", class)]));
            assert_eq!(g.users(), [user(Device::Mic, "Ardour")], "{class}");
        }
    }

    #[test]
    fn recordings_that_pulse_lists_are_ignored() {
        const MIC: u32 = 34;
        let mut g = graph();
        g.node(MIC, props(&[("media.class", "Audio/Source")]));
        g.node(
            APP,
            props(&[
                ("media.class", "Stream/Input/Audio"),
                ("client.id", "100"),
                ("application.name", "Brave"),
            ]),
        );
        g.link(LINK, MIC, APP, true);
        assert_eq!(g.users(), []);
    }

    /// Seen from `gst-launch-1.0 pipewiresrc ! fakesink`.
    #[test]
    fn a_consumer_of_unknown_media_counts_only_on_a_video_source() {
        const SPEAKERS: u32 = 33;
        let mut g = graph();
        g.node(SPEAKERS, props(&[("media.class", "Audio/Sink")]));
        g.node(
            APP,
            consumer(
                CLIENT,
                &[
                    ("media.class", "Stream/Input/Unknown"),
                    ("application.name", "Brave"),
                ],
            ),
        );
        g.link(LINK, SPEAKERS, APP, true);
        assert_eq!(g.users(), []);
        g.link(LINK, SCREEN, APP, true);
        assert_eq!(g.users(), [user(Device::Screen, "Brave")]);
    }

    #[test]
    fn only_active_links_count() {
        let mut g = graph();
        g.link(LINK, CAMERA, APP, false);
        assert_eq!(g.users(), []);
        g.link(LINK, CAMERA, APP, true);
        g.link(LINK + 1, CAMERA, APP, true);
        assert_eq!(g.users().len(), 1);
        g.link(LINK, CAMERA, APP, false);
        assert_eq!(g.users().len(), 1);
        g.remove(LINK + 1);
        assert_eq!(g.users(), []);
    }

    #[test]
    fn two_streams_of_one_app_are_one_user() {
        let mut g = graph();
        g.client(CLIENT + 50, props(&[("pipewire.sec.pid", "4242")]));
        g.node(
            APP + 50,
            consumer(CLIENT + 50, &[("application.name", "Brave")]),
        );
        g.link(LINK, CAMERA, APP, true);
        g.link(LINK + 50, CAMERA, APP + 50, true);
        assert_eq!(g.users().len(), 1);
        g.remove(APP);
        assert_eq!(g.users().len(), 1);
        g.remove(APP + 50);
        assert_eq!(g.users(), []);
    }

    #[test]
    fn updates_without_properties_keep_the_known_ones() {
        let mut g = graph();
        g.link(LINK, CAMERA, APP, true);
        for id in [CAMERA, APP] {
            g.node(id, Props::new());
        }
        g.client(CLIENT, Props::new());
        assert_eq!(g.users(), [user(Device::Camera, "Brave")]);
    }

    #[test]
    fn users_are_sorted_by_device_then_name() {
        let mut g = graph();
        g.client(CLIENT + 50, props(&[("pipewire.sec.pid", "7")]));
        g.node(
            APP + 50,
            consumer(CLIENT + 50, &[("application.name", "Audacious")]),
        );
        g.link(LINK, SCREEN, APP, true);
        g.link(LINK + 1, CAMERA, APP, true);
        g.link(LINK + 2, CAMERA, APP + 50, true);
        assert_eq!(
            names(&g),
            [
                (Device::Camera, "Audacious".into()),
                (Device::Camera, "Brave".into()),
                (Device::Screen, "Brave".into()),
            ]
        );
    }

    #[test]
    fn names_fall_back() {
        let named = |node: &[(&str, &str)], client: &[(&str, &str)]| {
            let mut g = graph();
            g.client(CLIENT, props(client));
            g.node(APP, consumer(CLIENT, node));
            g.link(LINK, CAMERA, APP, true);
            g.users().remove(0).app_name
        };
        let node = [
            ("node.name", "capture"),
            ("application.process.binary", "node-bin"),
        ];
        let binary = ("application.process.binary", "brave-bin");
        assert_eq!(named(&node, &[("application.name", "App"), binary]), "App");
        assert_eq!(
            named(&node, &[("application.name", ""), binary]),
            "node-bin"
        );
        assert_eq!(named(&node[..1], &[binary]), "brave-bin");
        assert_eq!(named(&node[..1], &[]), "capture");
    }

    #[test]
    fn icon_falls_back_to_the_binary() {
        let icon = |node: &[(&str, &str)]| {
            let mut g = graph();
            g.node(APP, consumer(CLIENT, node));
            g.link(LINK, CAMERA, APP, true);
            g.users().remove(0).icon
        };
        let binary = ("application.process.binary", "brave");
        assert_eq!(icon(&[binary]).as_deref(), Some("brave"));
        assert_eq!(
            icon(&[binary, ("application.icon-name", "brave-desktop")]).as_deref(),
            Some("brave-desktop")
        );
    }

    #[test]
    fn pid_is_only_the_one_the_server_vouches_for() {
        let pid = |client: &[(&str, &str)]| {
            let mut g = graph();
            g.client(CLIENT, props(client));
            g.link(LINK, CAMERA, APP, true);
            g.users().remove(0).pid
        };
        let claimed = ("application.process.id", "1");
        let server = ("pipewire.sec.pid", "4242");
        assert_eq!(pid(&[claimed, server]), Some(4242));
        assert_eq!(pid(&[claimed]), None);
        let portal = ("pipewire.access.portal.app_id", "");
        assert_eq!(pid(&[claimed, server, portal]), None);
    }

    #[test]
    fn apps_behind_the_portal_are_told_apart_by_name() {
        let mut g = graph();
        for (i, name) in [(0, "Brave"), (1, "OBS"), (2, "Brave")] {
            g.client(
                CLIENT + 10 * i,
                props(&[
                    ("pipewire.sec.pid", "826"),
                    ("pipewire.access.portal.app_id", ""),
                    ("application.name", name),
                ]),
            );
            g.node(APP + 10 * i, consumer(CLIENT + 10 * i, &[]));
            g.link(LINK + 10 * i, SCREEN, APP + 10 * i, true);
        }
        assert_eq!(
            names(&g),
            [
                (Device::Screen, "Brave".into()),
                (Device::Screen, "OBS".into()),
            ]
        );
    }

    #[test]
    fn removal_in_any_order() {
        for id in [LINK, APP, CLIENT, CAMERA] {
            let mut g = graph();
            g.link(LINK, CAMERA, APP, true);
            g.remove(9999);
            assert_eq!(g.users().len(), 1);
            g.remove(id);
            assert_eq!(g.users(), [], "after removing {id}");
            for id in [CAMERA, CLIENT, APP, LINK] {
                g.remove(id);
            }
            assert_eq!(g.users(), []);
        }
    }

    #[test]
    fn a_link_may_arrive_before_its_ends() {
        let full = graph();
        let mut g = Graph::default();
        g.link(LINK, CAMERA, APP, true);
        assert_eq!(g.users(), []);
        g.nodes = full.nodes;
        assert_eq!(g.users(), []);
        g.clients = full.clients;
        assert_eq!(g.users().len(), 1);
    }
}

//! Adapters for more players than a system has sockets: which ones a core offers, and what it has to
//! be told for each. Which one a cartridge needs is in gamechecker's list.
use crate::core::CoreOption;
use gamechecker::multitap as known;

type Types = [Vec<(u32, String)>];

#[derive(Clone, Debug, PartialEq)]
pub struct Tap {
    /// gamechecker's name for it, where it has one
    pub id: &'static str,
    pub name: String,
    pub players: usize,
    /// What goes into the core's ports; none: every player has a port of the core.
    plugs: Vec<Plug>,
    /// Options of the core and their values
    pub options: Vec<(String, String)>,
}

/// Players are counted from 0.
#[derive(Clone, Debug, PartialEq)]
enum Plug {
    Pad(usize),
    /// The core's numbers for an adapter: with simple pads (3 buttons), and with full ones
    Tap { simple: u32, full: u32, players: std::ops::Range<usize> },
    Device(u32),
}

/// Something in the console's sockets, as it is drawn
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Socket {
    /// How many of the console's sockets it takes: none if it is part of the cartridge
    pub leads: usize,
    /// An adapter, not a pad
    pub adapter: bool,
    /// Those who are plugged in there; none: the socket stays empty.
    pub players: Vec<usize>,
}

impl Socket {
    pub fn pad(player: usize) -> Socket {
        Socket { leads: 1, adapter: false, players: vec![player] }
    }
}

/// What is known of a player's pad
#[derive(Clone, Copy)]
pub struct Pad {
    pub device: u32,
    /// Someone plays with it.
    pub used: bool,
    pub simple: bool,
}

impl Tap {
    fn new(id: &'static str, name: impl Into<String>, players: usize, plugs: Vec<Plug>) -> Tap {
        Tap { id, name: name.into(), players, plugs, options: Vec::new() }
    }

    fn with(mut self, options: &[(&str, &str)]) -> Tap {
        self.options = options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        self
    }

    /// Part of the cartridge
    pub fn built_in(&self) -> bool {
        self.id == known::J_CART
    }

    /// What is in the console's sockets, from left to right
    pub fn sockets(&self, system: &str) -> Vec<Socket> {
        let tap = |leads: usize, players: &[usize]| Socket { leads, adapter: true, players: players.to_vec() };
        let range = |from: usize, to: usize| (from..to.min(self.players)).collect::<Vec<_>>();
        let (pad, empty) = (Socket::pad, Socket { leads: 1, ..Default::default() });
        // On one adapter
        let size = if system == "saturn" { 6 } else { 4 };
        match self.id {
            known::J_CART => vec![pad(0), pad(1), tap(0, &[2, 3])],
            // It goes into the expansion socket.
            known::FAMICOM => vec![pad(0), pad(1), tap(1, &[2, 3])],
            known::FOUR_SCORE | known::FOUR_WAY_PLAY => vec![tap(2, &range(0, 4))],
            // Player 2 is always the first in the second socket.
            "port1" if system == "jaguar" => vec![tap(1, &[0, 2, 3, 4]), pad(1)],
            "both" if system == "jaguar" => vec![tap(1, &[0, 2, 3, 4]), tap(1, &[1, 5, 6, 7])],
            known::TEAM_PLAYER_2 | "port2" => vec![pad(0), tap(1, &range(1, size + 1))],
            "teamplayers" | "both" => vec![tap(1, &range(0, size)), tap(1, &range(size, size * 2))],
            _ => vec![tap(1, &range(0, size)), if self.players > size { pad(size) } else { empty }],
        }
    }

    /// The core's ports and what is in them. `pads` has one for each player.
    pub fn connections(&self, pads: &[Pad]) -> Vec<(usize, u32)> {
        // Some cores count only what is plugged in, so there must be no gaps.
        let pad = |i: usize| pads.get(i..).filter(|rest| rest.iter().any(|p| p.used)).map_or(0, |rest| rest[0].device);
        if self.plugs.is_empty() {
            return (0..self.players).map(|i| (i, pad(i))).collect();
        }
        self.plugs.iter().map(|plug| match plug {
            Plug::Pad(i) => pad(*i),
            Plug::Device(device) => *device,
            Plug::Tap { simple, full, players } => {
                let mut on_it = pads.iter().skip(players.start).take(players.len()).filter(|p| p.used).peekable();
                if on_it.peek().is_some() && on_it.all(|p| p.simple) { *simple } else { *full }
            }
        }).enumerate().collect()
    }
}

/// The adapters `core` has for this system, the most common one first. `listed`: what gamechecker
/// says about the game; the name of that one tells.
pub fn taps(core: &str, system: &str, types: &Types, options: &[CoreOption], listed: Option<&str>) -> Vec<Tap> {
    let mut all = offered(core, system, types, options, listed);
    // With the port unknown, it is only clear if there is just one to choose.
    let is_team = |t: &Tap| t.id.starts_with(known::TEAM_PLAYER);
    let any_port = listed == Some(known::TEAM_PLAYER) && all.iter().filter(|t| is_team(t)).count() == 1;
    for tap in all.iter_mut().filter(|t| !t.built_in() && (Some(t.id) == listed || any_port && is_team(t))) {
        tap.name = t!("{multitap} (compatible)", multitap = tap.name);
    }
    all
}

fn offered(core: &str, system: &str, types: &Types, options: &[CoreOption], listed: Option<&str>) -> Vec<Tap> {
    use Plug::{Device, Pad, Tap as T};
    // The core's number for an adapter in this port
    let device = |port: usize, name: &str| types.get(port)?.iter().find(|t| t.1.to_lowercase().contains(name)).map(|t| t.0);
    let has = |key: &str, value: &str| options.iter().any(|o| o.key == key && o.values.iter().any(|v| v.0 == value));
    let in_ports = |what: &str, ports: &str| match ports {
        "both" => t!("{what}s in both ports", what),
        port => t!("{what} in port {port}", what, port),
    };
    let tap = |simple, full, players| T { simple, full, players };
    let four = || (0..4).map(Pad).collect::<Vec<_>>();
    match (system, core) {
        ("megadrive", "genesis_plus_gx") if listed == Some(known::J_CART) => vec![Tap::new(known::J_CART, "J-Cart", 4, vec![Pad(0), Pad(1)])],
        ("megadrive" | "segacd", "genesis_plus_gx") => {
            let team = |port, name: &str| Some((device(port, &format!("3 button + {name}"))?, device(port, &format!("6 button + {name}"))?));
            let (Some(one), Some(two), Some(way)) = (team(0, "teamplayer"), team(1, "teamplayer"), team(0, "4-wayplay")) else { return Vec::new() };
            vec![
                Tap::new(known::TEAM_PLAYER_1, in_ports("Team Player", "1"), 5, vec![tap(one.0, one.1, 0..4), Pad(4)]),
                Tap::new(known::FOUR_WAY_PLAY, "EA 4 Way Play", 4, vec![tap(way.0, way.1, 0..4), tap(way.0, way.1, 0..4)]),
                Tap::new(known::TEAM_PLAYER_2, in_ports("Team Player", "2"), 5, vec![Pad(0), tap(two.0, two.1, 1..5)]),
                Tap::new("teamplayers", in_ports("Team Player", "both"), 8, vec![tap(one.0, one.1, 0..4), tap(two.0, two.1, 4..8)]),
            ]
        }
        ("sms", "genesis_plus_gx") => device(0, "master tap").map(|d| Tap::new("mastertap", "Master Tap", 4, vec![tap(d, d, 0..4), Device(0)])).into_iter().collect(),
        ("megadrive" | "segacd" | "32x", "picodrive") => {
            let of = |id, name, value| has("picodrive_input1", value).then(|| Tap::new(id, name, 4, Vec::new()).with(&[("picodrive_input1", value)]));
            [of(known::TEAM_PLAYER_1, "Team Player", "team player"), of(known::FOUR_WAY_PLAY, "EA 4 Way Play", "4way play")].into_iter().flatten().collect()
        }
        ("snes", _) => {
            let Some(two) = device(1, "multitap") else { return Vec::new() };
            let mut all = vec![Tap::new("port2", in_ports("Multitap", "2"), 5, vec![Pad(0), tap(two, two, 1..5)])];
            if let Some(one) = device(0, "multitap") {
                all.push(Tap::new("both", in_ports("Multitap", "both"), 8, vec![tap(one, one, 0..4), tap(two, two, 4..8)]));
            }
            all
        }
        ("nes" | "fds", _) => {
            let (score, famicom) = (Tap::new(known::FOUR_SCORE, "Four Score", 4, four()), Tap::new(known::FAMICOM, t!("Famicom 4-player adapter"), 4, four()));
            const ADAPTER: &str = "nestopia_select_adapter";
            let mut all = if has(ADAPTER, "famicom") {
                vec![score.with(&[(ADAPTER, "ntsc")]), famicom.with(&[(ADAPTER, "famicom")])]
            } else {
                let Some(adapter) = device(4, "player adapter") else { return Vec::new() };
                let plugs = four().into_iter().chain([Device(adapter)]).collect();
                vec![score, Tap { plugs, ..famicom }]
            };
            if system == "fds" {
                all.reverse();
            }
            all
        }
        ("jaguar", _) => {
            // The core counts whoever is in the second port before the rest of the first.
            let (Some(one), Some(two)) = (device(0, "team tap"), device(1, "team tap")) else { return Vec::new() };
            vec![
                Tap::new("port1", in_ports("Team Tap", "1"), 5, vec![tap(one, one, 0..5), Pad(1)]),
                Tap::new("both", in_ports("Team Tap", "both"), 8, vec![tap(one, one, 0..8), tap(two, two, 0..8)]),
            ]
        }
        ("psx" | "saturn", _) => {
            let what = if system == "psx" { "Multitap" } else { t!("6Player adapter") };
            let names = |ports: [&'static str; 3]| ports.map(|p| (p, in_ports(what, if p == "both" { p } else { &p[4..] })));
            let single = |key: &str, values: [&str; 3]| -> Vec<Tap> {
                let ids = names(["port1", "port2", "both"]);
                ids.into_iter().zip(values).zip([5, 5, 8]).filter(|((_, v), _)| has(key, v)).map(|(((id, name), v), n)| Tap::new(id, name, n, Vec::new()).with(&[(key, v)])).collect()
            };
            let double = |prefix: &str, order: &[&'static str], extra: usize| -> Vec<Tap> {
                let keys = [format!("{prefix}1"), format!("{prefix}2")];
                if !keys.iter().all(|k| has(k, "enabled")) {
                    return Vec::new();
                }
                names(["port1", "port2", "both"]).into_iter().filter(|(id, _)| order.contains(id)).map(|(id, name)| {
                    let value = |port| if id == "both" || id == port { "enabled" } else { "disabled" };
                    Tap::new(id, name, 2 + extra * if id == "both" { 2 } else { 1 }, Vec::new()).with(&[(&keys[0], value("port1")), (&keys[1], value("port2"))])
                }).collect()
            };
            match core {
                "pcsx_rearmed" => single("pcsx_rearmed_multitap", ["port 1", "port 2", "ports 1 and 2"]),
                "swanstation" => single("swanstation_ControllerPorts_MultitapMode", ["Port1Only", "Port2Only", "BothPorts"]),
                "mednafen_psx_hw" => double("beetle_psx_hw_enable_multitap_port", &["port1", "port2", "both"], 3),
                "mednafen_saturn" => {
                    // Player 2 is where games for two expect them then.
                    let mut all = double("beetle_saturn_multitap_port", &["port1", "port2", "both"], 5);
                    if !all.is_empty() {
                        all.swap(0, 1);
                    }
                    all
                }
                // These plug it into the first port whichever is asked for.
                "yabause" => double("yabause_multitap_port", &["port1", "both"], 5),
                "kronos" => double("kronos_multitap_port", &["port1", "both"], 5),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Which of them to begin with: what the game is known to need, else what was used with it last,
/// else the most common one.
pub fn usual(taps: &[Tap], listed: Option<&str>, last: Option<&str>) -> usize {
    // Any port will do then.
    let listed = if listed == Some(known::TEAM_PLAYER) { last.filter(|l| l.starts_with(known::TEAM_PLAYER)).or(Some(known::TEAM_PLAYER_1)) } else { listed };
    [listed, last].into_iter().flatten().find_map(|id| taps.iter().position(|t| t.id == id)).unwrap_or(0)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn types(list: &[(u32, &str)]) -> Vec<(u32, String)> {
        list.iter().map(|(d, n)| (*d, n.to_string())).collect()
    }

    /// As Genesis Plus GX has them
    pub fn genesis() -> Vec<Vec<(u32, String)>> {
        let port = types(&[
            (1, "Joypad Auto"), (257, "MD Joypad 3 Button"), (513, "MD Joypad 6 Button"), (1025, "MD Joypad 3 Button + 4-WayPlay"), (1281, "MD Joypad 6 Button + 4-WayPlay"),
            (1537, "MD Joypad 3 Button + Teamplayer"), (1793, "MD Joypad 6 Button + Teamplayer"), (2049, "MS Joypad 2 Button + Master Tap"),
        ]);
        vec![port.clone(), port]
    }

    fn pads(used: &[bool], simple: bool) -> Vec<Pad> {
        used.iter().map(|u| super::Pad { device: if simple { 257 } else { 1 }, used: *u, simple }).collect()
    }

    fn option(key: &str, values: &[&str]) -> CoreOption {
        let values: Vec<_> = values.iter().map(|v| (v.to_string(), v.to_string())).collect();
        CoreOption { key: key.into(), name: String::new(), about: String::new(), category: String::new(), usual: values[0].0.clone(), values, visible: true }
    }

    #[test]
    fn mega_drive() {
        let all = taps("genesis_plus_gx", "megadrive", &genesis(), &[], None);
        let of = |id: &str, pads: &[super::Pad]| all.iter().find(|t| t.id == id).unwrap().connections(pads);
        let three = pads(&[true, true, true, false, false, false, false, false], false);
        assert_eq!(of("teamplayer1", &three), [(0, 1793), (1, 0)]);
        assert_eq!(of("teamplayer1", &pads(&[true; 5], true)), [(0, 1537), (1, 257)]);
        assert_eq!(of("teamplayer2", &three), [(0, 1), (1, 1793)]);
        // The core would take the first on the adapter for player 1 if nothing were in the first port.
        assert_eq!(of("teamplayer2", &pads(&[false, true, true], false)), [(0, 1), (1, 1793)]);
        assert_eq!(of("4wayplay", &three), [(0, 1281), (1, 1281)]);
        assert_eq!(of("teamplayers", &three), [(0, 1793), (1, 1793)]);
        // The list goes before what was used last, unless this core does not have it.
        assert_eq!(all[usual(&all, Some("4wayplay"), Some("teamplayer2"))].id, "4wayplay");
        assert_eq!(all[usual(&all, Some("jcart"), Some("teamplayer2"))].id, "teamplayer2");
        assert_eq!(all[usual(&all, None, None)].id, "teamplayer1");
        assert_eq!(all[usual(&all, Some("teamplayer"), Some("teamplayer2"))].id, "teamplayer2");
        assert_eq!(all[usual(&all, Some("teamplayer"), Some("4wayplay"))].id, "teamplayer1");
        assert_eq!(taps("genesis_plus_gx", "megadrive", &genesis(), &[], Some("jcart")).len(), 1);
        assert!(taps("blastem", "megadrive", &[], &[], None).is_empty());
    }

    #[test]
    fn says_what_works() {
        let marked = |core: &str, options: &[CoreOption], listed| {
            let all = taps(core, "megadrive", &genesis(), options, listed);
            all.into_iter().filter(|t| t.name.ends_with("(compatible)")).map(|t| t.id).collect::<Vec<_>>()
        };
        let pico = [option("picodrive_input1", &["team player", "4way play"])];
        assert_eq!(marked("genesis_plus_gx", &[], Some("4wayplay")), ["4wayplay"]);
        assert_eq!(marked("genesis_plus_gx", &[], Some("teamplayer2")), ["teamplayer2"]);
        // Which port is not known.
        assert!(marked("genesis_plus_gx", &[], Some("teamplayer")).is_empty());
        assert_eq!(marked("picodrive", &pico, Some("teamplayer")), ["teamplayer1"]);
        assert!(marked("genesis_plus_gx", &[], None).is_empty() && marked("genesis_plus_gx", &[], Some("jcart")).is_empty());
    }

    /// Everyone is plugged in once.
    #[test]
    fn sockets() {
        let team = |system, listed| taps("genesis_plus_gx", system, &genesis(), &[], listed);
        let jaguar = [&[(1, "Joypad"), (257, "Team Tap")][..], &[(1, "Joypad"), (257, "Team Tap")]].map(types);
        let snes = [&[(1, "Pad"), (257, "Multitap")][..], &[(1, "Pad"), (257, "Multitap")]].map(types);
        let saturn = [1, 2].map(|n| option(&format!("beetle_saturn_multitap_port{n}"), &["disabled", "enabled"]));
        let psx = [option("pcsx_rearmed_multitap", &["disabled", "port 1", "port 2", "ports 1 and 2"])];
        let nes = [option("nestopia_select_adapter", &["auto", "ntsc", "famicom"])];
        let pico = [option("picodrive_input1", &["team player", "4way play"])];
        for (system, all, count) in [
            ("megadrive", team("megadrive", None), 4), ("megadrive", team("megadrive", Some("jcart")), 1), ("sms", team("sms", None), 1),
            ("jaguar", taps("virtualjaguar", "jaguar", &jaguar, &[], None), 2), ("snes", taps("snes9x", "snes", &snes, &[], None), 2),
            ("saturn", taps("mednafen_saturn", "saturn", &[], &saturn, None), 3), ("psx", taps("pcsx_rearmed", "psx", &[], &psx, None), 3),
            ("nes", taps("nestopia", "nes", &[], &nes, None), 2), ("32x", taps("picodrive", "32x", &[], &pico, None), 2),
        ] {
            assert_eq!(all.len(), count, "{system}");
            for t in all {
                let mut players: Vec<_> = t.sockets(system).into_iter().flat_map(|s| s.players).collect();
                players.sort();
                assert_eq!(players, (0..t.players).collect::<Vec<_>>(), "{system} {}", t.id);
            }
        }
    }

    #[test]
    fn nes() {
        let pads4 = pads(&[true, true, true, false], false);
        let ports = [&[(1, "Auto")][..], &[(1, "Auto")], &[(1, "Auto"), (513, "Gamepad")], &[(1, "Auto"), (513, "Gamepad")], &[(1, "Auto"), (769, "4-Player Adapter")]].map(types);
        let all = taps("fceumm", "nes", &ports, &[], None);
        assert_eq!(all.iter().map(|t| t.connections(&pads4).len()).collect::<Vec<_>>(), [4, 5]);
        assert_eq!(all[1].connections(&pads4)[3..], [(3, 0), (4, 769)]);
        assert_eq!(taps("fceumm", "fds", &ports, &[], None)[0].id, "famicom");
        let all = taps("nestopia", "nes", &[], &[option("nestopia_select_adapter", &["auto", "ntsc", "famicom"])], None);
        assert_eq!((all.len(), all[1].options[0].1.as_str()), (2, "famicom"));
    }

    #[test]
    fn by_options() {
        let two = |prefix: &str| [1, 2].map(|n| option(&format!("{prefix}{n}"), &["disabled", "enabled"]));
        let all = taps("mednafen_saturn", "saturn", &[], &two("beetle_saturn_multitap_port"), None);
        assert_eq!(all.iter().map(|t| (t.id, t.players)).collect::<Vec<_>>(), [("port2", 7), ("port1", 7), ("both", 12)]);
        assert_eq!(all[0].options.iter().map(|o| o.1.as_str()).collect::<Vec<_>>(), ["disabled", "enabled"]);
        let all = taps("pcsx_rearmed", "psx", &[], &[option("pcsx_rearmed_multitap", &["disabled", "port 1", "port 2", "ports 1 and 2"])], None);
        assert_eq!(all.iter().map(|t| (t.name.as_str(), t.players)).collect::<Vec<_>>(), [("Multitap in port 1", 5), ("Multitap in port 2", 5), ("Multitaps in both ports", 8)]);
    }
}

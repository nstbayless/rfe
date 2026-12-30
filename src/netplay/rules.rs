//! How a game is played together: what the host can set, and what is usual for a console (assets/netplay/systems.json).
use super::session::{MOST_DELAY, MOST_ROLLBACK};
use serde_json::{json, Value};
use crate::overrides::Circumstance;
use std::sync::LazyLock;

static KNOWN: LazyLock<Value> = LazyLock::new(|| serde_json::from_str(include_str!("../../assets/netplay/systems.json")).expect("it is checked by a test"));

/// How long a frame takes, in milliseconds
const FRAME: f64 = 1000.0 / 60.0;
/// The least delay that is suggested
const LEAST_DELAY: u64 = 2;

/// What a core can do
#[derive(Clone, Debug, PartialEq)]
pub struct Abilities {
    pub most_rollback: u64,
    pub settles: bool,
    /// Its memory is different each time when it is turned on.
    pub random: bool,
    /// What it is called when the core talks to the others by itself, if it can
    pub packets: Option<String>,
    /// There can be one for each client on every device, which `packets` connects.
    pub each: bool,
}

pub fn abilities(core: &str) -> Abilities {
    let c = &KNOWN["cores"][core];
    Abilities {
        most_rollback: c["most rollback"].as_u64().unwrap_or(MOST_ROLLBACK), settles: c["settles"] == true, random: c["random"] == true, packets: c["packets"].as_str().map(String::from),
        each: c["for each"] == true,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rules {
    pub packets: bool,
    /// Without `packets`: a console for each client, not one for all
    pub each: bool,
    pub rollback: u64,
    /// None: whatever suits the connections
    pub delay: Option<u64>,
}

impl Rules {
    /// The rules that a game begins with. `quick`: over a cable. Only there is what the core itself sends always in time.
    pub fn usual(system: &str, core: &str, quick: bool) -> Rules {
        let can = abilities(core);
        Rules { packets: quick && can.packets.is_some(), each: can.each, rollback: KNOWN["systems"][system]["rollback"].as_u64().unwrap_or(0).min(can.most_rollback), delay: None }
    }

    pub fn json(&self) -> Value {
        json!({ "packets": self.packets, "each": self.each, "rollback": self.rollback, "delay": self.delay })
    }

    pub fn read(v: &Value) -> Option<Rules> {
        let delay = if v["delay"].is_null() { None } else { Some(v["delay"].as_u64().filter(|d| *d <= MOST_DELAY)?) };
        Some(Rules { packets: v["packets"].as_bool()?, each: v["each"] == true, rollback: v["rollback"].as_u64().filter(|r| *r <= MOST_ROLLBACK)?, delay })
    }
}

impl Rules {
    /// Every device runs a console for each client.
    pub fn runs_all(&self) -> bool {
        self.each && !self.packets
    }

    /// What overrides.json is asked with. `mixed`: see `versions::are_mixed`
    pub fn circumstances(&self, mixed: bool) -> Vec<Circumstance> {
        let all = [(Circumstance::Netplay, true), (Circumstance::Packets, self.packets), (Circumstance::PerClient, self.runs_all()), (Circumstance::MixedProcessors, mixed)];
        all.into_iter().filter(|c| c.1).map(|c| c.0).collect()
    }
}

/// How many frames of delay suit these connections to the host (milliseconds there and back, and how much that varies):
/// what one client presses goes over the host to the other. Rollback hides what comes later than that.
pub fn delay_for(pings: &[(f64, f64)], rollback: u64) -> u64 {
    let mut ways: Vec<f64> = pings.iter().map(|(ms, varies)| ms / 2.0 + varies * 2.0).collect();
    ways.sort_by(|a, b| b.total_cmp(a));
    let frames = (ways.iter().take(2).sum::<f64>() / FRAME).ceil() as u64;
    // Not all of it: going back that far each time takes time, and is seen.
    frames.saturating_sub(rollback / 2).clamp(LEAST_DELAY, MOST_DELAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_known() {
        for (system, _) in KNOWN["systems"].as_object().unwrap() {
            assert!(!crate::cores::for_system(system).is_empty(), "{system}");
        }
        let all: Vec<&str> = gamechecker::systems::SYSTEMS.iter().flat_map(|s| crate::cores::for_system(&s.id)).map(|c| c.id).collect();
        for (core, _) in KNOWN["cores"].as_object().unwrap() {
            assert!(all.contains(&core.as_str()), "{core}");
        }
        assert_eq!(Rules::usual("nes", "fceumm", true), Rules { packets: false, each: false, rollback: 5, delay: None });
        assert_eq!((Rules::usual("gba", "mgba", false).rollback, Rules::usual("psx", "swanstation", false).rollback), (0, 0));
        assert!(Rules::usual("nds", "melondsds", true).packets && !Rules::usual("nds", "melondsds", false).packets);
        let r = Rules { packets: true, each: true, rollback: 3, delay: Some(4) };
        assert_eq!((Rules::read(&r.json()), Rules::read(&json!({ "packets": false, "rollback": 31, "delay": null }))), (Some(r), None));
    }

    #[test]
    fn delays() {
        assert_eq!((delay_for(&[], 0), delay_for(&[(1.0, 0.2)], 0), delay_for(&[(60.0, 2.0)], 0)), (2, 2, 3));
        // Two far away: from one to the other
        assert_eq!((delay_for(&[(60.0, 2.0), (90.0, 2.0), (1.0, 0.0)], 0), delay_for(&[(60.0, 2.0), (90.0, 2.0)], 4), delay_for(&[(900.0, 9.0)], 0)), (5, 3, 16));
    }
}

//! What is set differently for a while because of the circumstances, such as netplay (assets/overrides.json). It counts for
//! one game and is never saved. The user can still change it in the suspend menu, which is not saved either.
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

static RULES: LazyLock<Vec<Rule>> = LazyLock::new(|| {
    let all: Value = serde_json::from_str(include_str!("../assets/overrides.json")).expect("it is checked by a test");
    all["rules"].as_array().into_iter().flatten().map(|r| Rule::read(r).unwrap_or_else(|| panic!("overrides.json: {r}"))).collect()
});

static USUAL: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
    let all: Value = serde_json::from_str(include_str!("../assets/overrides.json")).expect("it is checked by a test");
    all["usual"].as_object().into_iter().flatten().map(|(k, v)| (k.clone(), v.as_str().expect("a text").to_string())).collect()
});

/// What this option of a core is at first, if that is not for the core to say
pub fn usual(option: &str) -> Option<&'static str> {
    USUAL.get(option).map(String::as_str)
}

/// The frames per second are shown during play.
pub const SHOW_FPS: &str = "show fps";
/// Those of rfe's settings that a rule can set
const SETTINGS: [&str; 1] = [SHOW_FPS];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Circumstance {
    Netplay,
    StressTest,
    /// Each device runs its own console, and the core talks to the others.
    Packets,
    /// Every device runs a console for each client.
    PerClient,
    /// Not all devices have the same kind of processor.
    MixedProcessors,
}

use Circumstance::*;

const ALL: [(Circumstance, &str, &str); 5] = [
    (Netplay, "netplay", mark!("netplay")),
    (StressTest, "stress test", mark!("stress test")),
    (Packets, "packets", mark!("wireless emulation")),
    (PerClient, "per client", mark!("one console per client")),
    (MixedProcessors, "mixed processors", mark!("devices with different processors")),
];

impl Circumstance {
    fn id(self) -> &'static str {
        ALL.iter().find(|c| c.0 == self).expect("all are there").1
    }

    fn of(id: &Value) -> Option<Circumstance> {
        ALL.iter().find(|c| *id == c.1).map(|c| c.0)
    }

    fn text(self) -> &'static str {
        crate::text::of(ALL.iter().find(|c| c.0 == self).expect("all are there").2)
    }
}

struct Rule {
    core: Option<String>,
    all: Vec<Circumstance>,
    any: Vec<Circumstance>,
    options: BTreeMap<String, String>,
    settings: BTreeMap<&'static str, bool>,
}

impl Rule {
    fn read(v: &Value) -> Option<Rule> {
        let list = |key: &str| v[key].as_array().into_iter().flatten().map(Circumstance::of).collect::<Option<Vec<_>>>();
        let entries = |key: &str| v[key].as_object().into_iter().flatten();
        Some(Rule {
            core: v["core"].as_str().map(String::from), all: list("all")?, any: list("any")?,
            options: entries("options").map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect::<Option<_>>()?,
            settings: entries("settings").map(|(k, v)| Some((*SETTINGS.iter().find(|s| *s == k)?, v.as_bool()?))).collect::<Option<_>>()?,
        })
    }

    /// Some: it counts, mostly because of this.
    fn counts(&self, core: &str, now: &[Circumstance]) -> Option<Circumstance> {
        let fits = self.core.as_ref().is_none_or(|c| c == core) && self.all.iter().all(|c| now.contains(c));
        let one = self.any.iter().find(|c| now.contains(c)).copied();
        // What is named last is what makes it special.
        if !fits || one.is_none() && !self.any.is_empty() { None } else { self.all.last().copied().or(one) }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Override<T> {
    pub value: T,
    /// What the rule says, whatever the user did since
    pub first: T,
    why: Circumstance,
}

impl<T> Override<T> {
    /// For the user
    pub fn about(&self) -> String {
        t!("Set for this game only ({why}). Not saved", why = self.why.text())
    }
}

/// What counts for one game
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Overrides {
    /// Of the core, by their keys
    options: BTreeMap<String, Override<String>>,
    /// rfe's own, as they are now
    settings: BTreeMap<&'static str, Override<bool>>,
}

impl Overrides {
    pub fn of(core: &str, now: &[Circumstance]) -> Overrides {
        let mut all = Overrides::default();
        for (rule, why) in RULES.iter().filter_map(|r| Some((r, r.counts(core, now)?))) {
            all.options.extend(rule.options.iter().map(|(k, v)| (k.clone(), Override { value: v.clone(), first: v.clone(), why })));
            all.settings.extend(rule.settings.iter().map(|(k, v)| (*k, Override { value: *v, first: *v, why })));
        }
        all
    }

    /// What the core is to be told, instead of what the user has chosen
    pub fn values(&self) -> impl Iterator<Item = (String, String)> + '_ {
        self.options.iter().map(|(k, o)| (k.clone(), o.value.clone()))
    }

    /// Some: whatever the user sets this option to now is not to be saved.
    pub fn option(&self, key: &str) -> Option<&Override<String>> {
        self.options.get(key)
    }

    pub fn setting(&self, name: &str) -> Option<&Override<bool>> {
        self.settings.get(name)
    }

    /// The user wants it otherwise. False: no rule sets it, so that is to be saved.
    pub fn change(&mut self, name: &str, value: bool) -> bool {
        self.settings.get_mut(name).map(|o| o.value = value).is_some()
    }

    /// Does this make a difference to the core?
    pub fn is_because(&self, why: Circumstance) -> bool {
        self.options.values().any(|o| o.why == why)
    }

    pub fn json(&self) -> Value {
        let list = |k: &str, v: Value, why: Circumstance| json!([k, v, why.id()]);
        json!({
            "options": self.options.iter().map(|(k, o)| list(k, json!(o.value), o.why)).collect::<Vec<_>>(),
            "settings": self.settings.iter().map(|(k, o)| list(k, json!(o.value), o.why)).collect::<Vec<_>>(),
        })
    }

    pub fn read(v: &Value) -> Option<Overrides> {
        let all = |key: &str| v[key].as_array().into_iter().flatten().map(|e| Some((e[0].as_str()?, &e[1], Circumstance::of(&e[2])?)));
        Some(Overrides {
            options: all("options").map(|e| e.and_then(|(k, v, why)| Some((k.to_string(), Override { value: v.as_str()?.into(), first: v.as_str()?.into(), why })))).collect::<Option<_>>()?,
            settings: all("settings").map(|e| e.and_then(|(k, v, why)| Some((*SETTINGS.iter().find(|s| **s == k)?, Override { value: v.as_bool()?, first: v.as_bool()?, why })))).collect::<Option<_>>()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usual_options() {
        assert_eq!((usual("melonds_show_cursor"), usual("melonds_firmware_wfc_dns"), usual("melonds_render_mode")), (Some("disabled"), Some("0.0.0.0"), None));
    }

    #[test]
    fn what_counts_when() {
        assert!(RULES.iter().all(|r| r.core.as_ref().is_none_or(|c| crate::cores::by_id(c).is_some()) && r.all.len() + r.any.len() > 0));
        let value = |now: &[Circumstance], key: &str| Overrides::of("melondsds", now).option(key).map(|o| (o.value.clone(), o.why));
        let jit = "melonds_jit_enable";
        assert_eq!(value(&[Netplay, PerClient, MixedProcessors], jit), Some(("disabled".into(), MixedProcessors)));
        for now in [&[Netplay, PerClient][..], &[Netplay, Packets, MixedProcessors], &[Netplay, MixedProcessors], &[StressTest, PerClient], &[]] {
            assert_eq!(value(now, jit), None, "{now:?}");
        }
        // Games of a stress test can go online.
        let network = "melonds_network_mode";
        assert!(value(&[Netplay, PerClient], network).is_some() && value(&[StressTest, PerClient], network).is_none());
        for now in [Packets, PerClient, StressTest] {
            assert_eq!(value(&[now], "melonds_firmware_username"), Some(("guess_username".into(), now)));
        }
        assert_eq!(Overrides::of("fceumm", &[Netplay, PerClient, MixedProcessors]), Overrides::default());
    }

    #[test]
    fn changed_for_a_while() {
        let mut o = Overrides::of("fceumm", &[StressTest]);
        assert!(o.setting(SHOW_FPS).unwrap().value && o.change(SHOW_FPS, false) && !o.setting(SHOW_FPS).unwrap().value);
        assert!(!Overrides::default().change(SHOW_FPS, true));
        let o = Overrides::of("melondsds", &[StressTest, PerClient]);
        assert_eq!(Overrides::read(&serde_json::from_str(&o.json().to_string()).unwrap()), Some(o));
        assert_eq!(Overrides::read(&json!({ "options": [["a", "b", "never heard of"]] })), None);
    }
}

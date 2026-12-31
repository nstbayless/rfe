//! The pages of DNS redirection: the rules, and one of them
use super::netplay_pages::Shown;
use super::*;
use crate::dns::{address, hosts, Rule};

impl Qt {
    pub(super) fn run_dns(&mut self) {
        let (mut at, mut problem) = (0, String::new());
        while !self.closing {
            let mut rules = self.settings.dns_rules();
            let mut lines: Vec<_> = rules.iter().map(|r| (r.name.clone(), on_off(r.on), t!("{hosts}: DNS server {server}", hosts = r.hosts.join(", "), server = r.server), true)).collect();
            lines.push((t!("Add a rule...").into(), String::new(), String::new(), true));
            let usual = !rules.iter().any(|r| r.server == Rule::kaeru().server);
            if usual {
                lines.push((t!("Restore \"{name}\"", name = Rule::kaeru().name), String::new(), t!("The rule that is there by default").into(), true));
            }
            let about = t!("When a game looks for a host, the first rule that applies says which DNS server is asked. Otherwise the usual one is.");
            let text = if problem.is_empty() { about } else { &problem };
            let page = Shown { title: t!("DNS Redirection").into(), text: text.into(), lines, alt: Some(t!("edit")), ..Default::default() };
            let Some((n, how)) = self.pick_or_alt(&page, at) else { return };
            (at, problem) = (n, String::new());
            // The desktop window has no Alt, but the rule's own page has everything.
            let edits = how == How::Alt || self.menu.is_none();
            match n.checked_sub(rules.len()) {
                None if edits => {
                    self.edit_rule(n);
                    continue;
                }
                None => rules[n].on = !rules[n].on,
                Some(0) if how == How::Chosen => match self.new_rule() {
                    Some(rule) => rules.push(rule),
                    None => continue,
                },
                Some(1) if how == How::Chosen => rules.push(Rule::kaeru()),
                _ => continue,
            }
            problem = self.settings.set_dns_rules(&rules).err().unwrap_or_default();
        }
    }

    fn new_rule(&mut self) -> Option<Rule> {
        let hosts = self.type_hosts("")?;
        let server = self.type_server("")?;
        let name = self.type_in(t!("Name"), "", "", Some(&hosts[0]))?.trim().to_string();
        Some(Rule { name: if name.is_empty() { hosts[0].clone() } else { name }, hosts, server, on: true })
    }

    /// Asks until there is one.
    fn type_hosts(&mut self, now: &str) -> Option<Vec<String>> {
        let mut problem = "";
        loop {
            let typed = self.type_in(t!("Hosts"), t!("Separated by commas. Subdomains are included. * is every host."), problem, Some(now))?;
            let all = hosts(&typed);
            if !all.is_empty() {
                return Some(all);
            }
            problem = t!("At least one host is needed.");
        }
    }

    fn type_server(&mut self, now: &str) -> Option<String> {
        let (mut now, mut problem) = (now.to_string(), "");
        loop {
            let typed = self.type_in(t!("DNS server"), t!("Its IP address, such as 178.62.43.212"), problem, Some(&now))?;
            if address(&typed).is_some() {
                return Some(typed.trim().into());
            }
            (now, problem) = (typed, t!("That is not an IP address."));
        }
    }

    fn edit_rule(&mut self, mut n: usize) {
        let (mut at, mut problem) = (0, String::new());
        while !self.closing {
            let mut rules = self.settings.dns_rules();
            let count = rules.len();
            let Some(rule) = rules.get_mut(n) else { return };
            let lines = vec![
                (t!("Enabled").to_string(), on_off(rule.on), String::new(), true),
                (t!("Name").to_string(), rule.name.clone(), String::new(), true),
                (t!("Hosts").to_string(), rule.hosts.join(", "), t!("Subdomains are included").to_string(), true),
                (t!("DNS server").to_string(), rule.server.clone(), String::new(), true),
                (t!("Position").to_string(), t!("{n} of {count}", n = n + 1, count = count), t!("The first rule that applies is used").to_string(), count > 1),
                (t!("Remove").to_string(), String::new(), String::new(), true),
            ];
            let page = Shown { title: rule.name.clone(), text: problem.clone(), lines, ..Default::default() };
            let Some((line, how)) = self.pick_or_alt(&page, at) else { return };
            (at, problem) = (line, String::new());
            match line {
                0 => rule.on = !rule.on,
                4 => {
                    let to = if how == How::Turned(false) { n + count - 1 } else { n + 1 } % count;
                    let rule = rules.remove(n);
                    rules.insert(to, rule);
                    n = to;
                }
                // These are not values to be turned.
                _ if how != How::Chosen => continue,
                1 => match self.type_in(t!("Name"), "", "", Some(&rule.name)) {
                    Some(name) if !name.trim().is_empty() => rule.name = name.trim().into(),
                    _ => continue,
                },
                2 => match self.type_hosts(&rule.hosts.join(", ")) {
                    Some(hosts) => rule.hosts = hosts,
                    None => continue,
                },
                3 => match self.type_server(&rule.server) {
                    Some(server) => rule.server = server,
                    None => continue,
                },
                _ => drop(rules.remove(n)),
            }
            problem = self.settings.set_dns_rules(&rules).err().unwrap_or_default();
            if line == 5 && problem.is_empty() {
                return;
            }
        }
    }

    pub(super) fn pick_or_alt(&mut self, page: &Shown, at: usize) -> Option<(usize, How)> {
        self.answers.clear();
        self.show_netplay(page, at);
        loop {
            if self.poll().quit {
                return None;
            }
            let (n, how) = match self.answer() {
                Some(Answer::Line(n)) => (n, How::Chosen),
                Some(Answer::Turn(n, up)) => (n, How::Turned(up)),
                Some(Answer::Alt) => (self.line_now(), How::Alt),
                Some(Answer::Reset(n)) => (n, How::Alt),
                Some(Answer::Back) => return None,
                _ => {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                }
            };
            if page.lines.get(n).is_some_and(|l| l.3) {
                return Some((n, how));
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum How {
    Chosen,
    /// Left (false) or right
    Turned(bool),
    /// Whatever Alt does there; back to what is usual on a line that `resets`
    Alt,
}

impl How {
    /// None: it was not turned.
    pub fn turn(self) -> Option<bool> {
        if let How::Turned(up) = self { Some(up) } else { None }
    }
}

fn on_off(on: bool) -> String {
    if on { t!("On") } else { t!("Off") }.into()
}

//! How the main screen sorts the games: by series and licence, and all of them by console.
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};

use unicode_normalization::UnicodeNormalization;

/// What the tree needs to know of a game
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tags {
    pub title: String,
    /// The console's name
    pub console: String,
    pub series: Vec<String>,
    /// Each with the series it is part of
    pub subseries: Vec<(String, String)>,
    pub licenses: Vec<String>,
    pub publisher: Option<String>,
    /// When it first came out
    pub date: Option<Date>,
    /// When its console did
    pub launch: Date,
}

/// Year and month; 13: only the year is known
pub type Date = (u16, u8);

/// When the consoles first came out, anywhere
const LAUNCHES: &[(&str, Date)] = &[
    ("a2600", (1977, 9)), ("sg1000", (1983, 7)), ("nes", (1983, 7)), ("sms", (1985, 10)), ("fds", (1986, 2)), ("a7800", (1986, 5)), ("pce", (1987, 10)), ("megadrive", (1988, 10)),
    ("gb", (1989, 4)), ("lynx", (1989, 9)), ("gg", (1990, 10)), ("snes", (1990, 11)), ("segacd", (1991, 12)), ("3do", (1993, 10)), ("jaguar", (1993, 11)), ("32x", (1994, 11)),
    ("saturn", (1994, 11)), ("psx", (1994, 12)), ("vb", (1995, 7)), ("n64", (1996, 6)), ("ngp", (1998, 10)), ("dreamcast", (1998, 11)), ("ws", (1999, 3)), ("ps2", (2000, 3)),
    ("gba", (2001, 3)), ("gc", (2001, 9)), ("xbox", (2001, 11)), ("pokemini", (2001, 11)), ("nds", (2004, 11)), ("psp", (2004, 12)), ("wii", (2006, 11)), ("3ds", (2011, 2)),
];

/// Others, such as arcade machines, go last.
pub fn launch(system: &str) -> Date {
    LAUNCHES.iter().find(|l| l.0 == system).map_or((u16::MAX, 13), |l| l.1)
}

impl Tags {
    /// For the order. Where the databases have no date: early in the console's life
    fn when(&self) -> Date {
        self.date.unwrap_or((self.launch.0.saturating_add(2), 13))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Root,
    Series,
    Subseries,
    License,
    /// Of all consoles, with every game
    Consoles,
    Console,
    Publisher,
    /// Games that were searched for; the tree itself has none.
    Search,
    /// Games that can be put on top of a cartridge, see `lockon`
    LockOn,
    Game(usize),
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: Kind,
    pub name: String,
    pub children: Vec<Node>,
}

/// With no more games than this there are no categories.
const FEW: usize = 8;
/// A publisher needs this many games of a console to be one.
const PUBLISHER: usize = 5;

impl Node {
    fn game(i: usize, games: &[Tags]) -> Node {
        Node { kind: Kind::Game(i), name: games[i].title.clone(), children: Vec::new() }
    }

    fn category(kind: Kind, name: &str, children: Vec<Node>) -> Node {
        Node { kind, name: name.into(), children }
    }

    /// Every game in it once, in order
    pub fn games(&self) -> Vec<usize> {
        fn collect(node: &Node, all: &mut Vec<usize>) {
            if let Kind::Game(i) = node.kind {
                if !all.contains(&i) {
                    all.push(i);
                }
            }
            node.children.iter().for_each(|c| collect(c, all));
        }
        let mut all = Vec::new();
        collect(self, &mut all);
        all
    }

    /// A category with only one entry is that entry.
    fn plain(mut self) -> Node {
        self.children = self.children.into_iter().map(Node::plain).collect();
        if self.kind != Kind::Root && self.children.len() == 1 {
            return self.children.remove(0);
        }
        self
    }
}

/// "The Lion King" is under L, and "Mega Man 10" after "Mega Man 9".
pub fn order(a: &str, b: &str) -> Ordering {
    fn parts(s: &str) -> Vec<(u64, String)> {
        let s = s.to_lowercase();
        let s = s.strip_prefix("the ").unwrap_or(&s);
        let mut out: Vec<(u64, String)> = Vec::new();
        let mut in_number = false;
        for c in s.chars() {
            match (c.to_digit(10), out.last_mut()) {
                (Some(d), Some(last)) if in_number => last.0 = last.0.saturating_mul(10).saturating_add(d as u64),
                (Some(d), _) => out.push((d as u64, String::new())),
                (None, Some(last)) if !in_number => last.1.push(c),
                // Words come after numbers.
                (None, _) => out.push((u64::MAX, c.into())),
            }
            in_number = c.is_ascii_digit();
        }
        out
    }
    parts(a).cmp(&parts(b)).then_with(|| a.cmp(b))
}

/// What a name is filed under: a letter, or '0' for all digits
pub fn letter(name: &str) -> char {
    let name = name.to_lowercase();
    let first = name.strip_prefix("the ").unwrap_or(&name).nfkd().next().unwrap_or(' ');
    if first.is_numeric() { '0' } else { first }
}

fn sorted(mut nodes: Vec<Node>) -> Vec<Node> {
    nodes.sort_by(|a, b| order(&a.name, &b.name));
    nodes
}

/// For comparisons: without accents, capitals, spaces and punctuation
pub fn plain(text: &str) -> String {
    let mut all = String::new();
    for c in text.nfkd().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase) {
        match c {
            // Letters of their own, that others write so
            'đ' | 'ð' => all.push('d'),
            'ø' => all.push('o'),
            'ł' => all.push('l'),
            'ı' => all.push('i'),
            'ß' => all += "ss",
            'æ' => all += "ae",
            'œ' => all += "oe",
            c => all.push(c),
        }
    }
    all
}

/// What the spellings of a category's name have in common. The databases differ: "Pokémon" and "Pokemon",
/// "The Legend of Zelda" and "Legend of Zelda", "Tom & Jerry" and "Tom and Jerry".
fn key(name: &str) -> String {
    let name = name.trim().to_lowercase().replace('&', " and ");
    // ".hack//" is not "Hack".
    let dot = if name.starts_with('.') { "." } else { "" };
    let key = plain(name.strip_prefix("the ").unwrap_or(&name));
    if key.is_empty() { name } else { format!("{dot}{key}") }
}

/// Do both mean the same category?
pub fn same(a: &str, b: &str) -> bool {
    key(a) == key(b)
}

/// Games by name, however it is spelled: those with at least `least`, and who is in none of them. They get
/// the spelling that most of their games have.
fn groups<'a>(games: &[usize], least: usize, names: impl Fn(usize) -> Vec<&'a str>) -> (Vec<(&'a str, Vec<usize>)>, Vec<usize>) {
    let mut all: BTreeMap<String, (HashMap<&str, usize>, Vec<usize>)> = BTreeMap::new();
    for &i in games {
        for name in names(i) {
            let (spellings, group) = all.entry(key(name)).or_default();
            *spellings.entry(name).or_default() += 1;
            if group.last() != Some(&i) {
                group.push(i);
            }
        }
    }
    // The longer one of two: it has the accents and the article.
    let name = |spellings: HashMap<&'a str, usize>| spellings.into_iter().max_by_key(|(name, count)| (*count, name.len(), *name)).map_or("", |s| s.0);
    let groups: Vec<_> = all.into_values().filter(|g| g.1.len() >= least).map(|(spellings, group)| (name(spellings), group)).collect();
    let rest = games.iter().copied().filter(|i| !groups.iter().any(|g| g.1.contains(i))).collect();
    (groups, rest)
}

/// Categories first, then the games that are in none, the oldest first
fn level(categories: Vec<Node>, rest: &[usize], games: &[Tags]) -> Vec<Node> {
    let mut rest = rest.to_vec();
    rest.sort_by(|a, b| games[*a].when().cmp(&games[*b].when()).then_with(|| order(&games[*a].title, &games[*b].title)));
    categories.into_iter().chain(rest.into_iter().map(|i| Node::game(i, games))).collect()
}

fn series(name: &str, members: &[usize], games: &[Tags]) -> Node {
    let (subseries, rest) = groups(members, 2, |i| games[i].subseries.iter().filter(|s| same(&s.0, name)).map(|s| s.1.as_str()).collect());
    let subseries = subseries.into_iter().map(|(name, members)| Node::category(Kind::Subseries, name, level(Vec::new(), &members, games))).collect();
    Node::category(Kind::Series, name, level(sorted(subseries), &rest, games))
}

fn console(name: &str, members: &[usize], games: &[Tags]) -> Node {
    let (mut publishers, mut rest) = groups(members, PUBLISHER, |i| games[i].publisher.as_deref().into_iter().collect());
    // No use if it is only one: the few others would be all that is left beside it.
    if publishers.len() == 1 {
        (publishers, rest) = (Vec::new(), members.to_vec());
    }
    let publishers = publishers.into_iter().map(|(name, members)| Node::category(Kind::Publisher, name, level(Vec::new(), &members, games))).collect();
    Node::category(Kind::Console, name, level(sorted(publishers), &rest, games))
}

/// The whole tree. Its root is not shown, only what is in it.
pub fn build(games: &[Tags]) -> Node {
    let all: Vec<usize> = (0..games.len()).collect();
    let root = |children| Node::category(Kind::Root, "", children);
    if games.len() <= FEW {
        return root(level(Vec::new(), &all, games));
    }
    let (in_series, _) = groups(&all, 2, |i| games[i].series.iter().map(String::as_str).collect());
    // Those of a series count here as well: all of Disney's games are under Disney.
    let (licensed, _) = groups(&all, 2, |i| games[i].licenses.iter().map(String::as_str).collect());
    // One list of both, by name. The consoles come after them.
    let licensed = licensed.into_iter().map(|(name, members)| Node::category(Kind::License, name, level(Vec::new(), &members, games)));
    let mut top = sorted(in_series.into_iter().map(|(name, members)| series(name, &members, games)).chain(licensed).collect());
    let (consoles, _) = groups(&all, 1, |i| vec![games[i].console.as_str()]);
    // One with a single game comes to nothing but that game, which then goes after the others.
    let (one, mut more): (Vec<_>, Vec<_>) = consoles.into_iter().partition(|c| c.1.len() == 1);
    more.sort_by(|a, b| games[a.1[0]].launch.cmp(&games[b.1[0]].launch).then_with(|| order(a.0, b.0)));
    let consoles = more.into_iter().map(|(name, members)| console(name, &members, games)).collect();
    let single: Vec<usize> = one.into_iter().map(|c| c.1[0]).collect();
    top.push(Node::category(Kind::Consoles, t!("By Console"), level(consoles, &single, games)));
    let mut tree = root(top).plain();
    // Nothing to choose between
    while tree.children.len() == 1 && !tree.children[0].children.is_empty() {
        tree = root(tree.children.remove(0).children);
    }
    tree
}

/// What to call those that have several names in the databases: elsewhere, and in Asia. Some are
/// really two series that belong together.
const REGIONAL: &[(&str, &str, &str)] = &[
    ("A-Train | A Ressha de Ikou", "A-Train", "A Ressha de Ikou"),
    ("Adventures of Lolo | Eggerland", "Adventures of Lolo", "Eggerland"),
    ("Alarm für Cobra 11 | Crash Time", "Crash Time", "Crash Time"),
    ("Antarctic Adventure | Penta", "Antarctic Adventure", "Antarctic Adventure"),
    ("BattleTech | MechWarrior", "BattleTech / MechWarrior", "BattleTech / MechWarrior"),
    ("Bonanza Bros. | Puzzle & Action", "Bonanza Bros.", "Bonanza Bros."),
    ("Bonk | BC Kid | PC Genjin", "Bonk", "PC Genjin"),
    ("Classic NES Series | Famicom Mini", "Classic NES Series", "Famicom Mini"),
    ("Commando | Senjou no Okami", "Commando", "Senjou no Okami"),
    ("Dance Dance Revolution | Dancing Stage", "Dance Dance Revolution", "Dance Dance Revolution"),
    ("Dynamite Cop | Dynamite Deka", "Dynamite Cop", "Dynamite Deka"),
    ("Earth Defense Force | Chikyū Bōeigun", "Earth Defense Force", "Chikyū Bōeigun"),
    ("EarthBound | Mother", "EarthBound", "Mother"),
    ("Family Stadium | Famista", "Famista", "Famista"),
    ("Far East of Eden | Tengai Makyou", "Far East of Eden", "Tengai Makyou"),
    ("Fist of the North Star | Hokuto no Ken", "Fist of the North Star", "Hokuto no Ken"),
    ("Galaxian | Galaga", "Galaxian / Galaga", "Galaxian / Galaga"),
    ("Ghosts 'n Goblins | Makaimura", "Ghosts 'n Goblins", "Makaimura"),
    ("Gitadora | GuitarFreaks and DrumMania", "GuitarFreaks & DrumMania", "Gitadora"),
    ("Glory of Heracles | Heracles no Eikou", "Glory of Heracles", "Heracles no Eikou"),
    ("Hammerin' Harry | Daiku no Gen-san", "Hammerin' Harry", "Daiku no Gen-san"),
    ("Harvest Moon | Story of Seasons", "Harvest Moon", "Bokujou Monogatari"),
    ("Heretic | Hexen", "Heretic / Hexen", "Heretic / Hexen"),
    ("Hissatsu Pachinko | Pachi-Slot", "Hissatsu Pachinko", "Hissatsu Pachinko"),
    ("Kid Niki | Kaiketsu Yanchamaru", "Kid Niki", "Kaiketsu Yanchamaru"),
    ("Kiseki | Trails", "Trails", "Kiseki"),
    ("Macross | Robotech", "Macross / Robotech", "Macross"),
    ("Mana | Seiken Densetsu", "Mana", "Seiken Densetsu"),
    ("Marl Kingdom | Marl Oukoku", "Marl Kingdom", "Marl Oukoku"),
    ("Mega Man | Rockman", "Mega Man", "Rockman"),
    ("Mega Man Legends | Rockman DASH", "Mega Man Legends", "Rockman DASH"),
    ("Moon Cresta | Terra Cresta", "Moon Cresta / Terra Cresta", "Moon Cresta / Terra Cresta"),
    ("Moorhuhn | Crazy Chicken", "Crazy Chicken", "Crazy Chicken"),
    ("Muscle Bomber | Slam Masters", "Slam Masters", "Muscle Bomber"),
    ("NBA Live | NBA Playoffs", "NBA Live", "NBA Live"),
    ("NHL FaceOff | Gretzky NHL", "NHL FaceOff", "NHL FaceOff"),
    ("Pang | Buster Bros.", "Buster Bros.", "Pang"),
    ("Pocky & Rocky | KiKi KaiKai", "Pocky & Rocky", "KiKi KaiKai"),
    ("Power Rangers | Super Sentai", "Power Rangers", "Super Sentai"),
    ("Powerful Pro Baseball | Power Pros", "Power Pros", "Powerful Pro Baseball"),
    ("Pro Evolution Soccer | Winning Eleven", "Pro Evolution Soccer", "Winning Eleven"),
    ("Puzzle Bobble | Bust-A-Move", "Bust-A-Move", "Puzzle Bobble"),
    ("Puzzle League | Panel de Pon", "Puzzle League", "Panel de Pon"),
    ("Reel Fishing | Fish Eyes", "Reel Fishing", "Fish Eyes"),
    ("River King | Nushi Tsuri", "River King", "Nushi Tsuri"),
    ("Romance of the Three Kingdoms | Sangokushi", "Romance of the Three Kingdoms", "Sangokushi"),
    ("Spectral | Neverland", "Spectral", "Neverland"),
    ("Suikoden | Genso Suikoden", "Suikoden", "Genso Suikoden"),
    ("Survival Kids | Lost in Blue", "Lost in Blue", "Survival Kids"),
    ("Tank Battalion | Battle City", "Battle City", "Battle City"),
    ("This Is Football | World Tour Soccer", "World Tour Soccer", "This Is Football"),
    ("Thomas the Tank Engine & Friends | Thomas & Friends", "Thomas & Friends", "Thomas & Friends"),
    ("Titeuf | Tootuff", "Titeuf", "Titeuf"),
    ("Tokyo Xtreme Racer | Tokyo Highway Battle", "Tokyo Xtreme Racer", "Shutokou Battle"),
    ("Track & Field | Hyper Sports", "Track & Field", "Hyper Olympic"),
    ("Tsukihime | Melty Blood", "Tsukihime / Melty Blood", "Tsukihime / Melty Blood"),
    ("WWF | WWE", "WWE", "WWE"),
    ("Waldo | Wally", "Where's Waldo?", "Wally"),
    ("Warriors | Musou", "Warriors", "Musou"),
    ("Wonder Boy | Monster World", "Wonder Boy", "Wonder Boy"),
    ("Yakuza | Like A Dragon | Ryu ga Gotoku", "Yakuza / Like a Dragon", "Ryu ga Gotoku"),
    ("Zatch Bell! | Konjiki no Gash Bell!!", "Zatch Bell!", "Konjiki no Gash Bell!!"),
    ("Koei | Tecmo", "Koei Tecmo", "Koei Tecmo"),
    ("FCI | Pony Canyon", "FCI", "Pony Canyon"),
];

/// Series that libretro's index calls something else than RetroAchievements does
const ALIASES: &[(&str, &str)] = &[
    ("Advance Wars", "Wars (Nintendo)"),
    ("Chrono Trigger", "Chrono"),
    ("Dragon Ball GT", "Dragon Ball"),
    ("Dragon Ball Z", "Dragon Ball"),
    ("FIFA Soccer", "FIFA"),
    ("Ganbare Goemon", "Goemon"),
    ("Ghost'n Goblins", "Ghosts 'n Goblins | Makaimura"),
    ("James Bond 007", "James Bond"),
    ("Mario Bros", "Mario"),
    ("Medarot", "Medabots"),
    ("Mobile Suit Gundam", "Gundam"),
    ("NHL Hockey", "NHL"),
    ("Nobunaga's Ambition (Nobunaga no Yabou)", "Nobunaga's Ambition"),
    ("PGA Tour Golf", "PGA Tour"),
    ("Pro Evolution", "Pro Evolution Soccer | Winning Eleven"),
    ("Shining Force", "Shining"),
    ("Smash Bros.", "Super Smash Bros."),
    ("Sonic", "Sonic the Hedgehog"),
    ("Spyro", "Spyro the Dragon"),
    ("Super Mario", "Mario"),
    ("Super Mario Bros", "Mario"),
    ("The Secret of Monkey Island", "Monkey Island"),
    ("Tony Hawk Skateboarding", "Tony Hawk"),
];

const ASIA: &[&str] = &[
    "AE", "AF", "AM", "AZ", "BD", "BH", "BN", "BT", "CN", "GE", "HK", "ID", "IL", "IN", "IQ", "IR", "JO", "JP", "KG", "KH", "KP", "KR", "KW", "KZ", "LA", "LB", "LK", "MM",
    "MN", "MO", "MV", "MY", "NP", "OM", "PH", "PK", "PS", "QA", "SA", "SG", "SY", "TH", "TJ", "TL", "TM", "TW", "UZ", "VN", "YE",
];

/// Is this locale's country in Asia? "ja_JP.UTF-8"
fn is_asian(locale: &str) -> bool {
    locale.split(['.', '@']).next().and_then(|l| l.split_once('_')).is_some_and(|l| ASIA.contains(&l.1))
}

fn regional(name: &str, asian: bool) -> String {
    match REGIONAL.iter().find(|r| r.0 == name) {
        Some(r) => if asian { r.2 } else { r.1 },
        // Any others, such as publishers: the first
        None => name.split(" | ").next().unwrap_or(name),
    }.into()
}

/// The same for a series, which may have only one of its names, or another one
fn series_name(name: &str, asian: bool) -> String {
    let name = ALIASES.iter().find(|a| same(a.0, name)).map_or(name, |a| a.1);
    let whole = if name.contains(" | ") { None } else { REGIONAL.iter().find(|r| r.0.split(" | ").any(|part| same(part, name))) };
    regional(whole.map_or(name, |r| r.0), asian)
}

/// Countries where Sega's Mega Drive was sold as the Genesis
const GENESIS: &[&str] = &["CA", "MX", "PR", "US"];

/// What a console is called where the user is
pub fn local_console(name: &str) -> String {
    console_name(name, &crate::text::locale())
}

/// `locale`: "en_CA.UTF-8"
fn console_name(name: &str, locale: &str) -> String {
    let country = locale.split(['.', '@']).next().and_then(|l| l.split_once('_')).map_or("", |l| l.1);
    if name == "Sega Mega Drive" && GENESIS.contains(&country) { "Sega Genesis".into() } else { name.into() }
}

fn in_asia() -> bool {
    is_asian(&crate::text::locale())
}

/// The name that a series has where the user is
pub fn local(series: &str) -> String {
    series_name(series, in_asia())
}

impl Tags {
    /// With such names
    pub fn local(&self) -> Tags {
        Tags { console: local_console(&self.console), ..self.named(in_asia()) }
    }

    fn named(&self, asian: bool) -> Tags {
        let name = |s: &String| series_name(s, asian);
        Tags { series: self.series.iter().map(name).collect(), subseries: self.subseries.iter().map(|(a, b)| (name(a), name(b))).collect(), publisher: self.publisher.as_ref().map(|p| regional(p, asian)), ..self.clone() }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn accents() {
        for (with, without) in [("Pokémon", "pokemon"), ("POKE\u{301}MON", "pokemon"), ("Señor Ünïcödé", "senorunicode"), ("Façade", "facade"), ("Škoda Žluťoučký", "skodazlutoucky"), ("Łódź", "lodz"), ("Straße Ærø", "strasseaero"), ("Đường đua", "duongdua")] {
            assert_eq!(plain(with), without);
        }
    }

    pub fn game(title: &str, console: &str) -> Tags {
        Tags { title: title.into(), console: console.into(), ..Default::default() }
    }

    fn of(title: &str, series: &[&str], subseries: &[(&str, &str)], licenses: &[&str]) -> Tags {
        let own = |v: &[&str]| v.iter().map(|s| s.to_string()).collect();
        Tags { series: own(series), licenses: own(licenses), subseries: subseries.iter().map(|s| (s.0.into(), s.1.into())).collect(), ..game(title, "SNES") }
    }

    fn names(nodes: &[Node]) -> Vec<&str> {
        nodes.iter().map(|n| n.name.as_str()).collect()
    }

    fn child<'a>(node: &'a Node, name: &str) -> &'a Node {
        node.children.iter().find(|n| n.name == name).unwrap_or_else(|| panic!("no {name} in {:?}", names(&node.children)))
    }

    #[test]
    fn spellings_of_a_series() {
        assert!(same("Pokémon", "Pokemon") && same("The Legend of Zelda", "Legend of Zelda") && same("Tom & Jerry", "Tom and Jerry") && same("Densha de Go!", "DENSHA DE GO"));
        assert!(!same(".hack//", "Hack") && !same("Mega Man", "Mega Man X") && !same("!", "?") && !same("ゼルダ", "マリオ"));
        for (name, here, asia) in [("Mega Man", "Mega Man", "Rockman"), ("Sonic", "Sonic the Hedgehog", "Sonic the Hedgehog"), ("Super Mario Bros.", "Mario", "Mario"), ("Mega Man Legends", "Mega Man Legends", "Rockman DASH"), ("Hexen", "Heretic / Hexen", "Heretic / Hexen")] {
            assert_eq!((series_name(name, false).as_str(), series_name(name, true).as_str()), (here, asia));
        }
        // One series of all of them, called what most are; the order does not matter.
        let mut games: Vec<Tags> = ["Pokemon", "Pokémon", "Pokemon", "Pokémon", "Pokémon"].iter().enumerate().map(|(i, s)| of(&format!("P{i}"), &[*s], &[], &[])).collect();
        games.extend((0..6).map(|i| game(&format!("G{i}"), "NES")));
        for _ in 0..2 {
            let tree = build(&games);
            assert_eq!(child(&tree, "Pokémon").games().len(), 5);
            assert!(!names(&tree.children).contains(&"Pokemon"));
            games.reverse();
        }
    }

    #[test]
    fn a_few_games_need_no_tree() {
        let mut games: Vec<_> = (1..=8).map(|i| of(&format!("Mario {i}"), &["Mario"], &[], &[])).collect();
        assert!(build(&games).children.iter().all(|n| matches!(n.kind, Kind::Game(_))));
        games.push(game("Tetris", "NES"));
        assert_eq!(names(&build(&games).children), ["Mario", "By Console"]);
        assert_eq!(names(&child(&build(&games), "By Console").children), ["SNES", "Tetris"]);
        assert!(build(&[]).children.is_empty());
    }

    #[test]
    fn series_licenses_and_the_rest() {
        let mut games = vec![
            of("Super Mario World", &["Mario"], &[], &[]),
            of("Paper Mario 2", &["Mario"], &[("Mario", "Paper Mario")], &[]),
            of("Paper Mario", &["Mario"], &[("Mario", "Paper Mario")], &[]),
            of("Mario Kart", &["Mario"], &[("Mario", "Mario Kart")], &[]), // the only one of its subseries
            of("Aladdin", &["Aladdin"], &[], &["Disney"]), // of its series, too
            of("The Lion King", &[], &[], &["Disney"]),
            of("Batman", &[], &[], &["DC Comics"]),
            game("Gradius", "NES"),
        ];
        games.extend((1..=6).map(|i| Tags { publisher: Some("Konami".into()), ..game(&format!("Game {i}"), "SNES") }));
        games.push(game("Zoop", "SNES"));
        // One publisher alone is no category.
        assert_eq!(child(child(&build(&games), "By Console"), "SNES").children.len(), 14);
        games.extend((1..=5).map(|i| Tags { publisher: Some("Capcom".into()), ..game(&format!("Other {i}"), "SNES") }));
        let tree = build(&games);
        assert_eq!(names(&tree.children), ["Disney", "Mario", "By Console"]);
        assert_eq!(names(&child(&tree, "Mario").children), ["Paper Mario", "Mario Kart", "Super Mario World"]);
        assert_eq!(names(&child(child(&tree, "Mario"), "Paper Mario").children), ["Paper Mario", "Paper Mario 2"]);
        assert_eq!(names(&child(&tree, "Disney").children), ["Aladdin", "The Lion King"]);
        // Every game, also those of a series
        let consoles = child(&tree, "By Console");
        assert_eq!(names(&consoles.children), ["SNES", "Gradius"]);
        assert_eq!(names(&child(consoles, "SNES").children), ["Capcom", "Konami", "Aladdin", "Batman", "The Lion King", "Mario Kart", "Paper Mario", "Paper Mario 2", "Super Mario World", "Zoop"]);
        assert_eq!((child(consoles, "SNES").games().len(), consoles.games().len()), (19, 20));
        // Four of a publisher's are not enough.
        games.drain(9..11);
        assert_eq!(child(child(&build(&games), "By Console"), "SNES").children.len(), 17);
    }

    #[test]
    fn categories_of_one_entry() {
        // All of a console, and of a publisher
        let games: Vec<_> = (1..=9).map(|i| Tags { publisher: Some("Sega".into()), ..game(&format!("G{i}"), "Mega Drive") }).collect();
        assert_eq!(build(&games).children.len(), 9);
        // The one subseries stands for the whole series.
        let mut games: Vec<_> = (1..=5).map(|i| of(&format!("X{i}"), &["Mega Man"], &[("Mega Man", "Mega Man X")], &[])).collect();
        games.extend((1..=5).map(|i| game(&format!("G{i}"), "NES")));
        assert_eq!(names(&build(&games).children), ["Mega Man X", "By Console"]);
    }

    #[test]
    fn in_two_series() {
        let both = [("Mario", "Mario vs. Donkey Kong"), ("Donkey Kong", "Mario vs. Donkey Kong")];
        let mut games: Vec<_> = (1..=3).map(|i| of(&format!("Versus {i}"), &["Mario", "Donkey Kong"], &both, &[])).collect();
        games.extend((1..=3).map(|i| of(&format!("M{i}"), &["Mario"], &[], &[])));
        games.extend((1..=3).map(|i| of(&format!("D{i}"), &["Donkey Kong"], &[], &[])));
        let tree = build(&games);
        for name in ["Mario", "Donkey Kong"] {
            assert_eq!((child(&tree, name).children[0].name.as_str(), child(&tree, name).children.len()), ("Mario vs. Donkey Kong", 4));
        }
    }

    #[test]
    fn oldest_first() {
        let on = |title: &str, system: &str, date| Tags { launch: launch(system), date, ..game(title, system) };
        let mut games = vec![
            on("Contra", "nes", Some((1988, 2))), on("Zanac", "nes", Some((1986, 11))), on("A Hack", "nes", None), on("Mappy", "nes", Some((1984, 13))),
            on("Alien Soldier", "megadrive", Some((1995, 2))), on("Zoom!", "megadrive", Some((1990, 1))), on("B", "a2600", None), on("A", "a2600", None), on("Z", "arcade", None), on("Y", "arcade", None),
        ];
        let tree = build(&games);
        assert_eq!(names(&tree.children), ["a2600", "nes", "megadrive", "arcade"]);
        assert_eq!(names(&child(&tree, "nes").children), ["Mappy", "A Hack", "Zanac", "Contra"]);
        assert_eq!(names(&child(&tree, "a2600").children), ["A", "B"]);
        games.truncate(5);
        assert_eq!(names(&build(&games).children), ["Mappy", "A Hack", "Zanac", "Contra", "Alien Soldier"]);
    }

    #[test]
    fn sorting() {
        let mut all = ["Mega Man 10", "The Lion King", "mega man 9", "Mega Man", "1942", "Zelda", "Mega Man 9 Plus"];
        all.sort_by(|a, b| order(a, b));
        assert_eq!(all, ["1942", "The Lion King", "Mega Man", "mega man 9", "Mega Man 9 Plus", "Mega Man 10", "Zelda"]);
    }

    #[test]
    fn names_of_two_regions() {
        let tags = Tags { series: vec!["Mega Man | Rockman".into()], subseries: vec![("Mega Man | Rockman".into(), "Mega Man X".into())], ..Default::default() };
        assert_eq!((tags.named(false).series[0].as_str(), tags.named(true).subseries[0].0.as_str()), ("Mega Man", "Rockman"));
        assert_eq!((regional("EarthBound | Mother", false), regional("LucasArts | Lucasfilm", true), regional("Mario", true)), ("EarthBound".into(), "LucasArts".into(), "Mario".into()));
        let sega = |locale| console_name("Sega Mega Drive", locale);
        assert_eq!([sega("en_CA.UTF-8"), sega("en_US"), sega("en_GB.UTF-8"), sega("C")], ["Sega Genesis", "Sega Genesis", "Sega Mega Drive", "Sega Mega Drive"]);
        assert_eq!(console_name("SNES", "en_US"), "SNES");
        assert!(is_asian("ja_JP.UTF-8") && is_asian("en_SG") && !is_asian("en_US.UTF-8") && !is_asian("C"));
    }
}

//! With a server of our own, never the real one
use super::*;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};

thread_local! {
    /// The server of the test that this thread runs. No server has this port.
    pub static HOST: RefCell<String> = RefCell::new("http://127.0.0.1:9".into());
    static RAM: RefCell<Box<[u8; 0x800]>> = RefCell::new(Box::new([0; 0x800]));
}

/// What was asked for, without the first line
type Asked = Arc<Mutex<Vec<String>>>;

fn answer(post: &str) -> (u16, String) {
    let sets = r#"{"Success":true,"GameId":7,"Title":"Some Game","ConsoleId":7,"ImageIconUrl":"http://x/g.png","RichPresenceGameId":7,"RichPresencePatch":"Display:\nWorld @Number(0xH0020)\nFormat:Number\nFormatType=VALUE\n",
        "Sets":[{"AchievementSetId":1,"GameId":7,"Title":"Some Game","Type":"core","ImageIconUrl":"http://x/g.png","Achievements":[
        {"ID":1,"Title":"First","Description":"Do it","Flags":3,"Points":5,"MemAddr":"0xH0010=5","Author":"a","BadgeName":"1","Created":1,"Modified":1,"Type":"progression","Rarity":50.0,"RarityHardcore":20.0,"BadgeURL":"http://x/1.png","BadgeLockedURL":"http://x/1_lock.png"},
        {"ID":2,"Title":"Ten","Description":"Get ten","Flags":3,"Points":10,"MemAddr":"M:0xH0011>=10","Author":"a","BadgeName":"2","Created":1,"Modified":1,"Type":null,"Rarity":5.0,"RarityHardcore":2.0,"BadgeURL":"http://x/2.png","BadgeLockedURL":"http://x/2_lock.png"},
        {"ID":3,"Title":"Had it","Description":"Before","Flags":3,"Points":25,"MemAddr":"0xH0010=99","Author":"a","BadgeName":"3","Created":1,"Modified":1,"Type":"missable","Rarity":5.0,"RarityHardcore":2.0,"BadgeURL":"http://x/3.png","BadgeLockedURL":"http://x/3_lock.png"}],
        "Leaderboards":[{"ID":9,"Title":"Fastest","Description":"Be fast","Mem":"STA:0xH0012=1::CAN:0xH0012=2::SUB:0xH0012=3::VAL:0xH0013","Format":"VALUE","LowerIsBetter":true,"Hidden":false}]}]}"#;
    let of = |name: &str| post.split('&').find_map(|p| p.strip_prefix(name)?.strip_prefix('=')).unwrap_or_default();
    match of("r") {
        "login2" if of("p") == "right" || of("t") == "token" => (200, r#"{"Success":true,"User":"Someone","Token":"token","Score":1,"SoftcoreScore":2,"Messages":0}"#.into()),
        "login2" => (401, r#"{"Success":false,"Error":"Invalid user/password combination","Code":"invalid_credentials"}"#.into()),
        "achievementsets" if of("m") == "unknown" => (404, r#"{"Success":false,"Error":"Unknown game","Code":"not_found"}"#.into()),
        "achievementsets" => (200, sets.into()),
        "startsession" => (200, r#"{"Success":true,"Unlocks":[{"ID":3,"When":1700000000}],"HardcoreUnlocks":[],"ServerNow":1700000100}"#.into()),
        "unlocks" => (200, format!(r#"{{"Success":true,"UserUnlocks":[{}],"GameID":7,"HardcoreMode":false}}"#, if of("h") == "1" { "" } else { "3" })),
        "awardachievement" => (200, format!(r#"{{"Success":true,"Score":6,"SoftcoreScore":7,"AchievementID":{},"AchievementsRemaining":1}}"#, of("a"))),
        "lbinfo" => (200, r#"{"Success":true,"LeaderboardData":{"LBID":9,"LBFormat":"VALUE","LowerIsBetter":1,"LBTitle":"Fastest","LBDesc":"Be fast","LBMem":"","GameID":7,"LBAuthor":null,"LBCreated":"2013-10-20 22:12:21","LBUpdated":"2021-06-14 08:18:19",
            "Entries":[{"User":"Other","Rank":1,"Index":1,"Score":10,"DateSubmitted":1600000000},{"User":"Someone","Rank":2,"Index":2,"Score":12,"DateSubmitted":1600000001}],"TotalEntries":2}}"#.into()),
        _ => (200, r#"{"Success":true}"#.into()),
    }
}

fn serve() -> Asked {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    HOST.set(format!("http://{}", server.local_addr().unwrap()));
    let asked = Asked::default();
    let log = asked.clone();
    std::thread::spawn(move || {
        for connection in server.incoming() {
            let (mut connection, log) = (connection.unwrap(), log.clone());
            std::thread::spawn(move || {
                let (mut got, mut part) = (Vec::new(), [0; 4096]);
                let body = loop {
                    let n = connection.read(&mut part).unwrap_or(0);
                    got.extend_from_slice(&part[..n]);
                    let text = String::from_utf8_lossy(&got).into_owned();
                    let Some((head, body)) = text.split_once("\r\n\r\n") else {
                        if n == 0 { return } else { continue }
                    };
                    let length = head.to_lowercase().lines().find_map(|l| l.strip_prefix("content-length: ")?.parse().ok()).unwrap_or(0usize);
                    if body.len() >= length {
                        assert!(head.contains(USER_AGENT), "{head}");
                        break body.to_string();
                    }
                };
                let (status, text) = answer(&body);
                log.lock().unwrap().push(body);
                let _ = write!(connection, "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len());
            });
        }
    });
    asked
}

fn count(asked: &Asked, what: &str) -> usize {
    asked.lock().unwrap().iter().filter(|a| a.contains(what)).count()
}

#[test]
fn signing_in() {
    let asked = serve();
    let account = sign_in(" someone ", "right").ok().unwrap();
    assert_eq!((account.user.as_str(), account.token.as_str()), ("Someone", "token"));
    assert!(asked.lock().unwrap()[0].contains("u=someone&p=right"));
    assert_eq!(sign_in("someone", "wrong").err().unwrap(), "Invalid username or password.");

    let secrets = Secrets { path: std::env::temp_dir().join(format!("rfe-account-{}.json", std::process::id())) };
    assert!(Account::load(&secrets).is_none());
    account.save(&secrets).unwrap();
    assert!(!std::fs::read_to_string(&secrets.path).unwrap().contains("right"));
    assert!(Account::load(&secrets) == Some(account));
    Account::forget(&secrets).unwrap();
    assert!(Account::load(&secrets).is_none());
    std::fs::remove_file(&secrets.path).unwrap();
    HOST.set("http://127.0.0.1:9".into());
    assert!(sign_in("someone", "right").err().unwrap().starts_with("RetroAchievements: "));
}

#[test]
fn looking_without_playing() {
    let asked = serve();
    let account = Account { user: "Someone".into(), token: "token".into() };
    let file = std::env::temp_dir().join(format!("rfe-look-{}.nes", std::process::id()));
    std::fs::write(&file, [1; 0x4000]).unwrap();
    let listing = look_up(&account, "nes", &file, false).unwrap();
    assert_eq!((listing.title.as_str(), listing.counts(), listing.points()), ("Some Game", (1, 3), (25, 40)));
    assert_eq!(listing.achievements.iter().map(|a| a.id).collect::<Vec<_>>(), [1, 2, 3]);
    assert_eq!((listing.achievements[0].badge.as_str(), listing.achievements[2].badge.as_str()), ("http://x/1_lock.png", "http://x/3.png"));
    assert!(listing.achievements.iter().all(|a| !a.unsupported));
    assert_eq!(listing.leaderboards, [Leaderboard { id: 9, title: "Fastest".into(), about: "Be fast".into() }]);
    // Hardcore: what was unlocked without it does not count.
    assert_eq!(look_up(&account, "nes", &file, true).unwrap().counts(), (0, 3));
    assert_eq!((count(&asked, "r=startsession"), count(&asked, "r=ping")), (0, 0));
    let scores = scores(&account, 9).unwrap();
    assert_eq!(scores.iter().map(|s| (s.rank, s.user.as_str(), s.score.as_str())).collect::<Vec<_>>(), [(1, "Other", "10"), (2, "Someone", "12")]);
    let stranger = Account { user: "Someone".into(), token: "old".into() };
    assert!(look_up(&stranger, "nes", &file, false).is_err());
    std::fs::remove_file(&file).unwrap();
}

unsafe extern "C" fn ram(id: u32) -> *mut c_void {
    if id == 2 { RAM.with_borrow_mut(|r| r.as_mut_ptr().cast()) } else { std::ptr::null_mut() }
}

unsafe extern "C" fn ram_size(id: u32) -> usize {
    if id == 2 { 0x800 } else { 0 }
}

fn poke(at: usize, value: u8) {
    RAM.with_borrow_mut(|r| r[at] = value);
}

fn playing(hardcore: bool) -> Client {
    let client = Client::new(Some((ram, ram_size)));
    unsafe { rc_client_set_hardcore_enabled(client.raw, hardcore as c_int) };
    client.sign_in(&Account { user: "Someone".into(), token: "token".into() });
    client.wait(&client.shared.login).unwrap();
    client.load("0123456789abcdef0123456789abcdef");
    client.wait(&client.shared.load).unwrap();
    client.go_on(true);
    client.shared.news.take();
    client
}

fn settle(client: &Client) {
    let end = Instant::now() + Duration::from_secs(20);
    while client.shared.unlocks.get() > 0 && Instant::now() < end {
        client.go_on(false);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn unlocking() {
    let asked = serve();
    let client = playing(false);
    let listing = client.listing();
    assert_eq!((listing.counts(), listing.presence.as_str()), ((1, 3), "World 0"));

    poke(0x20, 4);
    poke(0x11, 3);
    client.go_on(true);
    let news = client.shared.news.take();
    assert!(matches!(&news[..], [News::Progress(Some((badge, text)))] if badge == "http://x/2_lock.png" && text == "3/10"), "{news:?}");
    // With what a state was saved with, all is as it was then.
    let mut saved = vec![0; unsafe { rc_client_progress_size(client.raw) }];
    assert_eq!(unsafe { rc_client_serialize_progress_sized(client.raw, saved.as_mut_ptr(), saved.len()) }, 0);
    assert_eq!(unsafe { rc_client_deserialize_progress_sized(client.raw, saved.as_ptr(), saved.len()) }, 0);

    poke(0x10, 5);
    client.go_on(true);
    let news = client.shared.news.take();
    assert!(news.iter().any(|n| matches!(n, News::Unlocked { title, points: 5, badge, .. } if title == "First" && badge == "http://x/1.png")), "{news:?}");
    settle(&client);
    assert_eq!(count(&asked, "r=awardachievement"), 1);
    assert!(asked.lock().unwrap().iter().any(|a| a.contains("r=awardachievement") && a.contains("a=1") && a.contains("h=0")));
    let listing = client.listing();
    assert_eq!((listing.counts(), listing.presence.as_str()), ((2, 3), "World 4"));
    // Softcore has no leaderboards.
    poke(0x12, 1);
    client.go_on(true);
    assert!(client.shared.news.take().iter().all(|n| !matches!(n, News::Attempt { .. })));
}

#[test]
fn hardcore() {
    let asked = serve();
    let client = playing(true);
    assert_eq!(client.listing().counts(), (0, 3));
    poke(0x12, 1);
    poke(0x13, 77);
    client.go_on(true);
    let news = client.shared.news.take();
    assert!(news.iter().any(|n| matches!(n, News::Attempt { title, .. } if title == "Fastest")), "{news:?}");
    assert!(news.iter().any(|n| matches!(n, News::Tracker(_, Some(value)) if value == "77")), "{news:?}");
    poke(0x12, 3);
    client.go_on(true);
    let news = client.shared.news.take();
    assert!(news.iter().any(|n| matches!(n, News::Submitted { score, .. } if score == "77")), "{news:?}");
    settle(&client);
    assert_eq!(count(&asked, "r=submitlbentry"), 1);
    // Off and on again: the game has to start anew.
    unsafe { rc_client_set_hardcore_enabled(client.raw, 0) };
    client.shared.news.take();
    unsafe { rc_client_set_hardcore_enabled(client.raw, 1) };
    assert!(client.shared.news.take().iter().any(|n| matches!(n, News::Reset)));
}

#[test]
fn core_rules() {
    unsafe {
        assert_eq!(rc_libretro_is_system_allowed(c("Mesen").as_ptr(), 7), 1);
    }
    assert!(!permits("Genesis Plus GX", 1, "genesis_plus_gx_lock_on", "game genie") && permits("Genesis Plus GX", 1, "genesis_plus_gx_lock_on", "disabled"));
    assert!(!permits("melonDS", 18, "melonds_console_mode", "dsi") && permits("melonDS", 18, "melonds_console_mode", "ds"));
    assert!(permits("Unheard Of", 7, "any", "thing"));
}

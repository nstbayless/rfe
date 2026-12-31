//! Tries netplay with real cores and games, each device a process of its own. Not among the usual tests, as it needs both:
//!   RFE_TRIAL_CORE=/path/x_libretro.so RFE_TRIAL_ROM=/path/game cargo test netplay::trial::devices -- --ignored --nocapture
//! RFE_TRIAL_HOW is "lockstep" (the usual) or "packets", RFE_TRIAL_TCP=1 is for TCP, RFE_TRIAL_SET="rollback,delay,late,steps,ms"
//! says how late turns come (ms) and how long a step takes. RFE_TRIAL_KEYS has a file for each device, "a,b": lines with a
//! step, how many steps it is held, and "buttons N", "touch X Y" or "picture FILE" (PPM).
use super::device::{mark, Emulated, Radio};
use super::link::{Incoming, Link};
use super::session::{Session, Tick};
use super::wire::{Message, Pad};
use crate::core::{state, Core, Point};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

fn var(name: &str) -> Option<String> {
    std::env::var(format!("RFE_TRIAL_{name}")).ok().filter(|v| !v.is_empty())
}

#[test]
#[ignore = "needs a core and a game"]
fn devices() {
    let port = Link::host(var("TCP").is_some(), 0).unwrap().port().unwrap();
    let run = |me: &str| {
        Command::new(std::env::current_exe().unwrap()).args(["--exact", "netplay::trial::device", "--ignored", "--nocapture"])
            .env("RFE_TRIAL_ME", me).env("RFE_TRIAL_PORT", port.to_string()).spawn().unwrap()
    };
    let mut all = [run("0"), run("1")];
    let ok = all.iter_mut().map(|c| c.wait().unwrap().success()).collect::<Vec<_>>();
    assert_eq!(ok, [true, true]);
}

/// Between the two, for UDP: what goes through is as late as the file says at that time, in milliseconds. Its port
fn relay(host: SocketAddr, file: String) -> SocketAddr {
    use std::net::UdpSocket;
    let [front, back] = [0, 1].map(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
    [&front, &back].iter().for_each(|s| s.set_nonblocking(true).unwrap());
    let at = front.local_addr().unwrap();
    std::thread::spawn(move || {
        let (mut client, mut late, mut looked) = (None, Duration::ZERO, None::<Instant>);
        let mut under_way = std::collections::VecDeque::new();
        let mut buf = [0u8; 1 << 16];
        loop {
            if looked.is_none_or(|l| l.elapsed() > Duration::from_millis(100)) {
                late = std::fs::read_to_string(&file).ok().and_then(|t| t.trim().parse().ok()).map_or(late, |ms: f64| Duration::from_secs_f64(ms / 1000.0));
                looked = Some(Instant::now());
            }
            while let Ok((n, from)) = front.recv_from(&mut buf) {
                client = Some(from);
                under_way.push_back((Instant::now() + late, true, buf[..n].to_vec()));
            }
            while let Ok((n, _)) = back.recv_from(&mut buf) {
                under_way.push_back((Instant::now() + late, false, buf[..n].to_vec()));
            }
            while let Some((_, to_host, data)) = under_way.pop_front_if(|m| m.0 <= Instant::now()) {
                let _ = if to_host { back.send_to(&data, host) } else { front.send_to(&data, client.expect("it asked")) };
            }
            std::thread::sleep(Duration::from_micros(300));
        }
    });
    at
}

/// Two of rfe's own windows play. RFE_TRIAL_EXE is rfe, RFE_TRIAL_ROMS "a,b" the game for each, RFE_TRIAL_HOMES two folders
/// for their XDG_CONFIG_HOME and so on, RFE_TRIAL_LATE a file for `relay`, RFE_TRIAL_START what else there is in `Start`, as JSON.
#[test]
#[ignore = "needs a display, a core and a game"]
fn windows() {
    use super::play::START;
    use std::os::unix::process::CommandExt;
    let tcp = var("TCP").is_some();
    let mut host = Link::host(tcp, 0).unwrap();
    let at = SocketAddr::new("127.0.0.1".parse().unwrap(), host.port().unwrap());
    let mut client = Link::join(tcp, var("LATE").map_or(at, |file| relay(at, file)), Vec::new()).unwrap();
    let mut welcome = false;
    while !welcome {
        for incoming in host.receive() {
            if let Incoming::Knock(addr, _) = incoming {
                host.accept(addr, 1, &[]);
            }
        }
        welcome = client.receive().iter().any(|i| matches!(i, Incoming::Welcome(..)));
    }
    let more: serde_json::Value = serde_json::from_str(&var("START").unwrap_or("{}".into())).unwrap();
    let (roms, homes) = (var("ROMS").unwrap(), var("HOMES").unwrap());
    let run = |me: usize, link: &Link| {
        let home = homes.split(',').nth(me).unwrap();
        let start = super::play::Start {
            me: me as u8, delay: 2, epoch: 1, link: link.describe(),
            players: (0..2).map(|id| super::play::Player { id, name: format!("Player{id}"), colour: [255, 0, 0], slots: 1 << id }).collect(), ..Default::default()
        };
        let mut start = start.json();
        more.as_object().unwrap().iter().for_each(|(k, v)| start[k] = v.clone());
        if me > 0 {
            start["saves"] = format!("{home}/session").into();
        }
        let file = format!("{home}/start.json");
        std::fs::write(&file, start.to_string()).unwrap();
        let files = Link::files(&link.describe());
        let mut command = Command::new(var("EXE").unwrap());
        command.args(["--big-picture", "--", roms.split(',').nth(me).unwrap()]).env(START, file);
        for (name, folder) in [("XDG_CONFIG_HOME", "config"), ("XDG_CACHE_HOME", "cache"), ("XDG_DATA_HOME", "data")] {
            command.env(name, format!("{home}/{folder}"));
        }
        if let Some(display) = var("DISPLAYS").and_then(|d| d.split(',').nth(me).map(String::from)) {
            command.env("DISPLAY", display);
        }
        unsafe {
            command.pre_exec(move || {
                files.iter().for_each(|f| {
                    libc::fcntl(*f, libc::F_SETFD, 0);
                });
                Ok(())
            });
        }
        command.spawn().unwrap()
    };
    let mut all = [run(0, &host), run(1, &client)];
    all.iter_mut().for_each(|c| drop(c.wait()));
}

struct Key {
    step: u64,
    held: u64,
    what: Vec<String>,
}

#[test]
#[ignore = "one of those of `devices`"]
fn device() {
    let me: u8 = var("ME").expect("started by `devices`").parse().unwrap();
    let (core, rom) = (PathBuf::from(var("CORE").unwrap()), PathBuf::from(var("ROM").unwrap()));
    let settings: Vec<u64> = var("SET").unwrap_or("8,0,30,900,5".into()).split(',').map(|n| n.parse().unwrap()).collect();
    let [rollback, delay, late, steps, ms] = settings[..] else { panic!("five numbers") };
    let keys: Vec<Key> = var("KEYS").and_then(|k| k.split(',').nth(me as usize).map(String::from)).map(|f| std::fs::read_to_string(f).unwrap()).unwrap_or_default().lines()
        .map(|l| l.split_whitespace().map(String::from).collect::<Vec<_>>()).filter(|l| l.len() > 2)
        .map(|l| Key { step: l[0].parse().unwrap(), held: l[1].parse().unwrap(), what: l[2..].to_vec() }).collect();
    let packets = var("HOW").as_deref() == Some("packets");

    let (root, dirs) = crate::warm::tests::dirs(&format!("trial-{me}"));
    for d in [&dirs.system, &dirs.saves] {
        std::fs::create_dir_all(d).unwrap();
    }
    {
        let mut s = state();
        s.username = Some(std::ffi::CString::new(format!("Player{me}")).unwrap());
        s.rolls_back = !packets;
    }
    let options = var("OPTIONS").unwrap_or_default().split(';').filter_map(|o| o.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut core = Core::open(&core, &dirs, options).unwrap();
    core.load_game(&rom).unwrap();
    eprintln!("{me}: {}, packets: {}, state: {:?} bytes", core.name, core.has_packets(), core.save_state().map(|s| s.len()));

    // As in a session with a core whose memory is random at first: all begin with the host's state.
    if let Some(file) = var("STATE").map(PathBuf::from) {
        if me == 0 {
            std::fs::write(file.with_extension("new"), core.save_state().unwrap()).unwrap();
            std::fs::rename(file.with_extension("new"), &file).unwrap();
        }
        let since = Instant::now();
        while !file.exists() {
            assert!(since.elapsed() < Duration::from_secs(20));
            std::thread::sleep(Duration::from_millis(5));
        }
        core.restore(&std::fs::read(&file).unwrap()).unwrap();
    }

    // Meet
    let tcp = var("TCP").is_some();
    let port: u16 = var("PORT").unwrap().parse().unwrap();
    let mut link = if me == 0 { Link::host(tcp, port).unwrap() } else {
        let host = SocketAddr::new("127.0.0.1".parse().unwrap(), port);
        (0..100).find_map(|_| Link::join(tcp, host, Vec::new()).map_err(|_| std::thread::sleep(Duration::from_millis(50))).ok()).unwrap()
    };
    let started = Instant::now();
    let (mut met, mut early) = (false, Vec::new());
    while !met {
        for incoming in link.receive() {
            match incoming {
                Incoming::Knock(addr, _) => {
                    link.accept(addr, 1, &[]);
                    met = true;
                }
                Incoming::Welcome(..) => met = true,
                // Over TCP it does not come again.
                Incoming::Message(from, m) => early.push((from, m)),
                other => panic!("{me}: {other:?}"),
            }
        }
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(2));
    }

    let pad = |step: u64| {
        let mut pad = Pad::default();
        for k in keys.iter().filter(|k| (k.step..k.step + k.held).contains(&step)) {
            let n = |i: usize| k.what[i].parse::<i32>().unwrap();
            match k.what[0].as_str() {
                "buttons" => pad.buttons |= n(1) as u16,
                "touch" => pad.point = Point { at: Some((n(1) as i16, n(2) as i16)), left: true, ..Point::default() },
                _ => {}
            }
        }
        if keys.is_empty() && !packets {
            // Something different every few steps, and not the same as the other
            pad.buttons = ((step / 7).wrapping_mul(0x9E37_79B9 + me as u64 * 77) >> 9) as u16 & 0x0FFF;
        }
        pad
    };
    let picture = |step: u64| {
        for k in keys.iter().filter(|k| k.what[0] == "picture" && k.step == step) {
            let s = state();
            let f = &s.frame;
            let mut out = format!("P6 {} {} 255\n", f.width, f.height).into_bytes();
            out.extend(f.rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]));
            std::fs::write(&k.what[1], out).unwrap();
        }
    };

    if packets {
        assert!(core.has_packets(), "this core does not talk to others");
        static COUNTS: std::sync::Mutex<(u64, u64)> = std::sync::Mutex::new((0, 0));
        /// Also holds back what comes, for `late` ms
        struct Counted(Radio, u64, std::collections::VecDeque<(Instant, (u16, Vec<u8>))>);
        impl crate::core::Carrier for Counted {
            fn send(&mut self, flags: u8, data: &[u8], to: u16) {
                self.0.send(flags, data, to);
                *COUNTS.lock().unwrap() = self.0.packets;
            }
            fn receive(&mut self) -> Vec<(u16, Vec<u8>)> {
                let due = Instant::now() + Duration::from_millis(self.1);
                self.2.extend(self.0.receive().into_iter().map(|p| (due, p)));
                *COUNTS.lock().unwrap() = self.0.packets;
                let ready = self.2.iter().take_while(|p| p.0 <= Instant::now()).count();
                self.2.drain(..ready).map(|p| p.1).collect()
            }
        }
        let other = 1 - me;
        assert!(core.start_packets(me as u16, &[other as u16], Box::new(Counted(Radio::new(link, me, vec![other]), late, Default::default()))));
        let begun = Instant::now();
        let mut took = Vec::new();
        for step in 1..=steps {
            let p = pad(step);
            {
                let mut s = state();
                (s.input.buttons[0], s.input.points[0]) = (p.buttons, p.point);
                s.audio.clear();
            }
            let start = Instant::now();
            core.poll_packets();
            core.run();
            took.push(start.elapsed().as_secs_f64() * 1000.0);
            picture(step);
            if step % 600 == 0 {
                eprintln!("{me}: step {step}, packets in/out {:?}, frames: half below {:.1} ms, slowest {:.1} ms, {} over 16.7 ms, {:.1} s behind", COUNTS.lock().unwrap(), {
                    took.sort_by(f64::total_cmp);
                    took[took.len() / 2]
                }, took[took.len() - 1], took.iter().filter(|t| **t > 16.7).count(), begun.elapsed().as_secs_f64() - step as f64 * 0.016_715);
                took.clear();
            }
            let due = begun + Duration::from_micros(16_715 * step);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
        core.stop_packets();
    } else {
        let mut session = Session::new(me, &[(0, 1), (1, 2)], (rollback, delay), link.is_stream(), (1, 0));
        let mut machine = Emulated { core: &core, settles: var("SETTLES").is_some(), consoles: None };
        let mut on_the_way: Vec<(Instant, u8, Message)> = early.into_iter().map(|(from, m)| (Instant::now(), from, m)).collect();
        let (begun, mut waited, mut ticks) = (Instant::now(), 0, 0u32);
        let mut spent = Duration::ZERO;
        while session.now() < steps {
            assert!(begun.elapsed() < Duration::from_secs(100), "{me}: stuck in step {}", session.now());
            for incoming in link.receive() {
                match incoming {
                    Incoming::Message(from, m) => on_the_way.push((Instant::now(), from, m)),
                    Incoming::Welcome(..) => {}
                    other => panic!("{me}: {other:?} in step {}", session.now()),
                }
            }
            while on_the_way.first().is_some_and(|m| m.0.elapsed() >= Duration::from_millis(late)) {
                let (_, from, m) = on_the_way.remove(0);
                session.receive(from, &m).unwrap();
            }
            let step = session.now() + 1;
            let start = Instant::now();
            state().audio.clear();
            match session.tick(&mut machine, |_| pad(step + delay)).unwrap() {
                Tick::Waiting(_) => waited += 1,
                _ => {
                    ticks += 1;
                    spent += start.elapsed();
                    picture(step);
                }
            }
            for (to, m) in session.send() {
                link.send(to, &m);
            }
            std::thread::sleep(Duration::from_millis(ms).saturating_sub(start.elapsed()));
        }
        // The other may still need what was said last.
        let end = Instant::now();
        while end.elapsed() < Duration::from_millis(1500) {
            for incoming in link.receive() {
                if let Incoming::Message(from, m) = incoming {
                    session.receive(from, &m).unwrap();
                }
            }
            for (to, m) in session.send() {
                link.send(to, &m);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        eprintln!(
            "{me}: {ticks} steps, {} of them again, {waited} waits, {:.2} ms a step with all that, compared {} times, drifted: {:?}", session.again, spent.as_secs_f64() * 1000.0 / ticks as f64,
            session.agreed, session.drifted
        );
        assert_eq!(session.drifted, None);
        assert!(session.agreed >= steps / super::session::COMPARED / 2);
    }
    std::mem::forget(core);
    let _ = std::fs::remove_dir_all(root);
}

/// Does a reset lead to the same whatever was loaded and run again before and after? If not, it says which bytes of the RAM and of
/// the state differ how many steps later.
#[test]
#[ignore = "needs a core and a game"]
fn resets() {
    let (core, rom) = (PathBuf::from(var("CORE").unwrap()), PathBuf::from(var("ROM").unwrap()));
    let (root, dirs) = crate::warm::tests::dirs("trial-resets");
    for d in [&dirs.system, &dirs.saves] {
        std::fs::create_dir_all(d).unwrap();
    }
    state().rolls_back = true;
    let mut core = Core::open(&core, &dirs, Default::default()).unwrap();
    core.load_game(&rom).unwrap();
    use super::session::Machine;
    let mut m = Emulated { core: &core, settles: false, consoles: None };
    let pads = [Pad::default(); super::wire::SLOT_COUNT];
    (0..300).for_each(|_| _ = m.run(&pads, false, 0));
    let start = m.save().unwrap();
    let mut results = Vec::new();
    for again in [0, 0, 1, 3] {
        m.load(&start).unwrap();
        for step in 0..60 {
            m.run(&pads, false, 0);
            if again > 0 && step % 7 == 0 {
                let state = m.save().unwrap();
                (0..again).for_each(|_| _ = m.run(&pads, false, 0));
                m.load(&state).unwrap();
            }
        }
        // All of it, if it is not very large
        let ram = || (0..64).fold(0, |all, n| super::session::mixed(all, mark(&core, n)));
        let before = (ram(), m.save().unwrap());
        core.reset();
        let mut all = vec![before];
        for _ in 0..200 {
            if again > 0 {
                let state = m.save().unwrap();
                (0..again).for_each(|_| _ = m.run(&pads, false, 0));
                m.load(&state).unwrap();
            }
            m.run(&pads, false, 0);
            all.push((ram(), m.save().unwrap()));
        }
        results.push((again, all));
    }
    for (again, all) in &results[1..] {
        let first = |what: &dyn Fn(usize) -> bool| (0..all.len()).find(|i| what(*i));
        let usual = &results[0].1;
        let ram = first(&|i| all[i].0 != usual[i].0);
        let state = first(&|i| all[i].1 != usual[i].1);
        let bytes = state.map(|i| (0..all[i].1.len()).filter(|b| all[i].1[*b] != usual[i].1[*b]).take(12).collect::<Vec<_>>());
        eprintln!("again {again}: RAM differs from step {ram:?}, state from {state:?} at {bytes:?}; RAM differs in {} steps", (0..all.len()).filter(|i| all[*i].0 != usual[*i].0).count());
    }
    drop(core);
    let _ = std::fs::remove_dir_all(root);
}

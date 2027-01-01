//! Hosting a libretro core: loading it, and answering its calls.
//!
//! The API passes no user pointer to callbacks, and cores may call some of them (logging,
//! variables) from their own threads, so what they touch is one global behind a mutex. It is
//! never held while calling into the core.
use crate::video::{HwTarget, ProcAddress};
use libloading::Library;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_void, CStr, CString};
use std::path::Path;
use std::sync::{LazyLock, Mutex, MutexGuard};

pub const PORTS: usize = 12;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Geometry {
    pub base_width: c_uint,
    pub base_height: c_uint,
    pub max_width: c_uint,
    pub max_height: c_uint,
    pub aspect_ratio: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Timing {
    pub fps: f64,
    pub sample_rate: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct AvInfo {
    pub geometry: Geometry,
    pub timing: Timing,
}

#[repr(C)]
struct SystemInfo {
    library_name: *const c_char,
    library_version: *const c_char,
    valid_extensions: *const c_char,
    need_fullpath: bool,
    block_extract: bool,
}

#[repr(C)]
struct GameInfo {
    path: *const c_char,
    data: *const c_void,
    size: usize,
    meta: *const c_char,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HwRender {
    pub context_type: c_uint,
    pub context_reset: Option<unsafe extern "C" fn()>,
    get_current_framebuffer: Option<unsafe extern "C" fn() -> usize>,
    get_proc_address: Option<unsafe extern "C" fn(*const c_char) -> *const c_void>,
    pub depth: bool,
    pub stencil: bool,
    pub bottom_left_origin: bool,
    pub version_major: c_uint,
    pub version_minor: c_uint,
    cache_context: bool,
    pub context_destroy: Option<unsafe extern "C" fn()>,
    pub debug_context: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FrameTime {
    pub callback: Option<unsafe extern "C" fn(i64)>,
    pub reference: i64,
}

#[repr(C)]
struct Variable {
    key: *const c_char,
    value: *const c_char,
}

const OPTION_VALUES: usize = 128;

#[repr(C)]
struct OptionValue {
    value: *const c_char,
    label: *const c_char,
}

#[repr(C)]
struct OptionV1 {
    key: *const c_char,
    desc: *const c_char,
    info: *const c_char,
    values: [OptionValue; OPTION_VALUES],
    default_value: *const c_char,
}

#[repr(C)]
struct OptionV2 {
    key: *const c_char,
    desc: *const c_char,
    desc_categorized: *const c_char,
    info: *const c_char,
    info_categorized: *const c_char,
    category_key: *const c_char,
    values: [OptionValue; OPTION_VALUES],
    default_value: *const c_char,
}

#[repr(C)]
struct OptionCategory {
    key: *const c_char,
    desc: *const c_char,
    info: *const c_char,
}

#[repr(C)]
struct OptionVisible {
    key: *const c_char,
    visible: bool,
}

#[repr(C)]
struct OptionsV2 {
    categories: *const OptionCategory,
    definitions: *const OptionV2,
}

/// For both versions: the untranslated definitions come first.
#[repr(C)]
struct Intl<T> {
    us: *const T,
    local: *const T,
}

#[repr(C)]
struct MessageExt {
    msg: *const c_char,
}

#[repr(C)]
struct LogCallback {
    log: unsafe extern "C" fn(level: c_uint, fmt: *const c_char, ...),
}

#[repr(C)]
struct RawDescriptor {
    port: c_uint,
    device: c_uint,
    index: c_uint,
    id: c_uint,
    description: *const c_char,
}

#[repr(C)]
struct ControllerDescription {
    name: *const c_char,
    id: c_uint,
}

#[repr(C)]
struct ControllerInfo {
    types: *const ControllerDescription,
    count: c_uint,
}

/// Where the console's memory is
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MemoryDescriptor {
    pub flags: u64,
    pub data: *mut c_void,
    pub offset: usize,
    pub start: usize,
    pub select: usize,
    pub disconnect: usize,
    pub len: usize,
    /// Not kept
    space: *const c_char,
}

// The core's memory is only read by the thread that runs the core.
unsafe impl Send for MemoryDescriptor {}

#[repr(C)]
struct MemoryMap {
    descriptors: *const MemoryDescriptor,
    count: c_uint,
}

/// What the core calls a button or an axis of an emulated pad.
#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    pub port: u32,
    /// RETRO_DEVICE_*: 1 for buttons, 5 for sticks
    pub device: u32,
    pub index: u32,
    pub id: u32,
    pub name: String,
}

/// Something about the core that can be changed
#[derive(Clone, Debug, PartialEq)]
pub struct CoreOption {
    pub key: String,
    pub name: String,
    pub about: String,
    /// The key of one of `State::categories`, or empty
    pub category: String,
    /// For the core, and for people
    pub values: Vec<(String, String)>,
    /// One of the values
    pub usual: String,
    /// Some only matter with others set in some way.
    pub visible: bool,
}

unsafe fn string(p: *const c_char) -> String {
    if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().trim().to_string() }
}

extern "C" {
    fn rfe_log(level: c_uint, fmt: *const c_char, ...);
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum PixelFormat {
    Rgb1555,
    Xrgb8888,
    Rgb565,
}

#[derive(Default)]
pub struct Frame {
    /// Tightly packed RGBA; unused if `hw`.
    pub rgba: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The picture is in the hardware render target.
    pub hw: bool,
    /// Set by the core, cleared when shown.
    pub fresh: bool,
}

/// A mouse, a touch or a light gun
#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// Position on the game's picture, -0x7fff..=0x7fff.
    pub at: Option<(i16, i16)>,
    pub moved: (i16, i16),
    pub left: bool,
    pub right: bool,
}

/// How a core talks to the same core on other devices, for consoles that do that by themselves (retro_netpacket_callback)
#[repr(C)]
#[derive(Clone, Copy)]
struct Packets {
    start: Option<unsafe extern "C" fn(u16, unsafe extern "C" fn(c_int, *const c_void, usize, u16), unsafe extern "C" fn())>,
    receive: Option<unsafe extern "C" fn(*const c_void, usize, u16)>,
    stop: Option<unsafe extern "C" fn()>,
    poll: Option<unsafe extern "C" fn()>,
    connected: Option<unsafe extern "C" fn(u16) -> bool>,
    disconnected: Option<unsafe extern "C" fn(u16)>,
    protocol_version: *const c_char,
}

// Functions of the core, and a text of its own
unsafe impl Send for Packets {}

/// Brings them there.
pub trait Carrier: Send {
    /// To this device, or `TO_ALL`. `flags`: RETRO_NETPACKET_*
    fn send(&mut self, flags: u8, data: &[u8], to: u16);
    /// What came since, and from whom
    fn receive(&mut self) -> Vec<(u16, Vec<u8>)>;
}

pub const TO_ALL: u16 = 0xFFFF;
static CARRIERS: [Mutex<Option<Box<dyn Carrier>>>; CONSOLES] = [const { Mutex::new(None) }; CONSOLES];

fn carrier() -> MutexGuard<'static, Option<Box<dyn Carrier>>> {
    CARRIERS[CONSOLE.get()].lock().unwrap_or_else(|e| e.into_inner())
}

fn with_carrier<T: Default>(act: impl FnOnce(&mut dyn Carrier) -> T) -> T {
    carrier().as_mut().map(|c| act(c.as_mut())).unwrap_or_default()
}

unsafe extern "C" fn send_packet(flags: c_int, data: *const c_void, size: usize, to: u16) {
    if !data.is_null() && size > 0 {
        let data = std::slice::from_raw_parts(data as *const u8, size);
        with_carrier(|c| c.send(flags as u8, data, to));
    }
}

/// The core calls this again and again while it waits for something, and may send from within.
unsafe extern "C" fn receive_packets() {
    // Thousands of times in a frame there is nothing.
    let came = with_carrier(|c| c.receive());
    if came.is_empty() {
        return;
    }
    let Some(receive) = state().packets.and_then(|p| p.receive) else { return };
    for (from, data) in came {
        receive(data.as_ptr().cast(), data.len(), from);
    }
}

#[derive(Default, Clone, Debug)]
pub struct Input {
    /// RETRO_DEVICE_ID_JOYPAD_* bits.
    pub buttons: [u16; PORTS],
    /// Per port: left x, left y, right x, right y.
    pub sticks: [[i16; 4]; PORTS],
    /// How far L2 and R2 are pressed. 0 with their button down: all the way
    pub triggers: [[i16; 2]; PORTS],
    pub points: [Point; PORTS],
}

/// Frames without the mouse or a finger, after which a stick counts
const RESTED: u32 = 15;

/// Who uses the console's touch screen
#[derive(Default)]
struct Stylus {
    by_stick: bool,
    /// Where the mouse or finger was
    at: Option<(i16, i16)>,
    rested: u32,
}

pub struct State {
    pub frame: Frame,
    /// Interleaved stereo.
    pub audio: Vec<i16>,
    pub av: AvInfo,
    /// The core changed its frame rate or sample rate.
    pub timing_changed: bool,
    /// Quarter turns counter-clockwise.
    pub rotation: u32,
    pub hw: Option<HwRender>,
    pub hw_target: Option<HwTarget>,
    pub input: Input,
    pub frame_time: Option<FrameTime>,
    pub buffer_status: Option<unsafe extern "C" fn(bool, c_uint, bool)>,
    pub min_latency_ms: u32,
    pub shutdown: bool,
    /// The last errors and messages, for when loading fails.
    pub messages: Vec<String>,
    pub descriptors: Vec<Descriptor>,
    /// For each port, what can be plugged in: the core's number and name for it.
    pub controllers: Vec<Vec<(u32, String)>>,
    pub display_hz: f64,
    /// Finds OpenGL functions; set with the window.
    pub gl_functions: Option<ProcAddress>,
    /// What the core says about its memory, and how often it has
    pub memory_maps: (Vec<MemoryDescriptor>, u32),
    pub option_list: Vec<CoreOption>,
    /// Keys and names
    pub categories: Vec<(String, String)>,
    /// What the user has set, which goes before the core's defaults
    chosen: HashMap<String, String>,
    /// For a console with two screens, which rfe places instead of the core
    pub dual: Option<&'static crate::dual::Rules>,
    /// Asks the core to say anew which options are visible.
    options_display: Option<unsafe extern "C" fn() -> bool>,
    format: PixelFormat,
    options: HashMap<CString, CString>,
    options_changed: bool,
    /// See `follow_stylus`.
    stylus: Stylus,
    packets: Option<Packets>,
    /// The player's name, where a console has one. None: whatever is usual there
    pub username: Option<CString>,
    /// The core only catches up: nobody sees or hears this.
    pub unseen: bool,
    /// Its states are for going back in a game with others.
    pub rolls_back: bool,
    /// There are several consoles, and OpenGL is only for one: the core must not draw with it.
    pub only_software: bool,
    /// It wanted to.
    refused: bool,
    system_dir: CString,
    save_dir: CString,
    core_path: CString,
}

/// So many consoles there can be in one process, see `netplay::consoles`.
pub const CONSOLES: usize = 4;
static STATES: [LazyLock<Mutex<State>>; CONSOLES] = [const { LazyLock::new(|| Mutex::new(State::new())) }; CONSOLES];

// Which of the consoles this thread runs. All but the first, which is this device's own, have a thread for themselves.
thread_local!(static CONSOLE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) });

/// This thread is for that console from now on.
pub fn be_console(n: usize) {
    CONSOLE.set(n);
}

pub fn this_console() -> usize {
    CONSOLE.get()
}

pub fn state() -> MutexGuard<'static, State> {
    state_of(CONSOLE.get())
}

/// Of the console that is run by another thread. That thread must not be at it.
pub fn state_of(n: usize) -> MutexGuard<'static, State> {
    STATES[n].lock().unwrap_or_else(|e| e.into_inner())
}

impl State {
    fn new() -> State {
        State {
            frame: Frame::default(), audio: Vec::new(), av: AvInfo::default(), timing_changed: false, rotation: 0,
            hw: None, hw_target: None, input: Input::default(), frame_time: None, buffer_status: None, min_latency_ms: 0,
            shutdown: false, messages: Vec::new(), descriptors: Vec::new(), controllers: Vec::new(), display_hz: 60.0, gl_functions: None, format: PixelFormat::Rgb1555, options: HashMap::new(),
            memory_maps: (Vec::new(), 0), option_list: Vec::new(), categories: Vec::new(), chosen: HashMap::new(), dual: None, options_display: None,
            options_changed: false, stylus: Stylus::default(), packets: None, username: None, unseen: false, rolls_back: false, only_software: false, refused: false, system_dir: CString::default(), save_dir: CString::default(), core_path: CString::default(),
        }
    }

    fn message(&mut self, text: String) {
        if self.messages.len() >= 20 {
            self.messages.remove(0);
        }
        self.messages.push(text);
    }

    /// Before each frame: was the console's touch screen used by a mouse or a finger, or by a stick?
    fn follow_stylus(&mut self) {
        let Some(cursor) = self.dual.and_then(|d| d.cursor.as_ref()) else { return };
        let (point, stick) = (self.input.points[0], self.input.sticks[0]);
        let s = &mut self.stylus;
        let points = point.at.is_some() && (point.left || point.at != s.at);
        (s.at, s.rested) = (point.at, if points { 0 } else { s.rested.saturating_add(1) });
        // Each change has the core read all of its options: not all the time, if both are used at once.
        let by_stick = !points && (s.by_stick || s.rested > RESTED && cursor.is_moved((stick[2], stick[3])));
        if std::mem::replace(&mut s.by_stick, by_stick) != by_stick && !self.rolls_back && self.options.get(&cursor.option) == Some(&cursor.value) {
            self.options_changed = true;
        }
    }

    /// What the core is told instead of that this option has this value. The user's choice stays what it is.
    fn hides_cursor(&self, key: &CStr, value: &CStr) -> Option<&'static CStr> {
        let cursor = self.dual?.cursor.as_ref()?;
        // In netplay with rollback the core's options must not depend on what was done here.
        (!self.stylus.by_stick && !self.rolls_back && *key == *cursor.option && *value == *cursor.value).then_some(&*cursor.instead)
    }

    fn set_option(&mut self, key: &CStr, value: &CStr) {
        // The core may still hold a pointer to the old value, so that is never freed.
        if let Some(old) = self.options.insert(key.into(), value.into()) {
            std::mem::forget(old);
        }
    }

    /// Adds one, or replaces it: some cores define theirs again once they know the game.
    fn define(&mut self, mut option: CoreOption) {
        if let Some(usual) = crate::overrides::usual(&option.key).filter(|u| option.values.iter().any(|v| v.0 == **u)) {
            option.usual = usual.into();
        }
        let known = |v: &&String| option.values.iter().any(|o| o.0 == **v);
        let ours = self.dual.and_then(|d| d.option(&option.key));
        let wanted = match ours {
            Some(value) => value.map(String::from),
            None => self.chosen.get(&option.key).cloned(),
        };
        let value = wanted.as_ref().filter(known).unwrap_or(&option.usual).clone();
        if let (Ok(key), Ok(value)) = (CString::new(option.key.as_str()), CString::new(value)) {
            self.set_option(&key, &value);
        }
        if ours.is_some() {
            return;
        }
        match self.option_list.iter_mut().find(|o| o.key == option.key) {
            Some(old) => *old = option,
            None => self.option_list.push(option),
        }
    }

    unsafe fn define_from(&mut self, key: *const c_char, names: [*const c_char; 3], values: &[OptionValue; OPTION_VALUES], usual: *const c_char) {
        let values: Vec<_> = values.iter().take_while(|v| !v.value.is_null()).map(|v| {
            // As it is: the core compares it.
            let value = CStr::from_ptr(v.value).to_string_lossy().into_owned();
            (value.clone(), if v.label.is_null() { value } else { string(v.label) })
        }).collect();
        let usual = if usual.is_null() { String::new() } else { CStr::from_ptr(usual).to_string_lossy().into_owned() };
        let usual = values.iter().find(|v| v.0 == usual).or(values.first()).map(|v| v.0.clone());
        if let Some(usual) = usual {
            let [name, about, category] = names.map(|n| string(n));
            self.define(CoreOption { key: CStr::from_ptr(key).to_string_lossy().into_owned(), name, about, category, values, usual, visible: true });
        }
    }

    unsafe fn define_v1(&mut self, mut d: *const OptionV1) {
        while !d.is_null() && !(*d).key.is_null() {
            let o = &*d;
            self.define_from(o.key, [o.desc, o.info, std::ptr::null()], &o.values, o.default_value);
            d = d.add(1);
        }
    }

    unsafe fn define_v2(&mut self, options: *const OptionsV2) {
        if options.is_null() {
            return;
        }
        let mut category = (*options).categories;
        self.categories.clear();
        while !category.is_null() && !(*category).key.is_null() {
            self.categories.push((string((*category).key), string((*category).desc)));
            category = category.add(1);
        }
        let mut d = (*options).definitions;
        while !d.is_null() && !(*d).key.is_null() {
            let o = &*d;
            // The first of each pair says which category it is in, for lists without them.
            let short = |short: *const c_char, long| if short.is_null() || *short == 0 { long } else { short };
            self.define_from(o.key, [short(o.desc_categorized, o.desc), short(o.info_categorized, o.info), o.category_key], &o.values, o.default_value);
            d = d.add(1);
        }
    }

    pub fn option_value(&self, key: &str) -> String {
        CString::new(key).ok().and_then(|k| self.options.get(&k)).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default()
    }

    /// What the user has set an option to, if anything
    pub fn chosen_option(&self, key: &str) -> Option<String> {
        self.chosen.get(key).cloned()
    }

    /// Changes an option for the user. None: back to what is usual.
    pub fn choose_option(&mut self, key: &str, value: Option<&str>) {
        let Some(option) = self.option_list.iter().find(|o| o.key == key) else { return };
        let new = value.unwrap_or(&option.usual).to_string();
        match value {
            Some(v) => drop(self.chosen.insert(key.into(), v.into())),
            None => drop(self.chosen.remove(key)),
        }
        if let (Ok(key), Ok(value)) = (CString::new(key), CString::new(new)) {
            self.set_option(&key, &value);
            self.options_changed = true;
        }
    }
}

/// `key`: "Name; usual|other|..."
fn old_option(key: &str, definition: &str) -> Option<CoreOption> {
    let (name, values) = definition.split_once(';')?;
    let values: Vec<_> = values.trim_start().split('|').map(|v| (v.to_string(), v.to_string())).collect();
    let usual = values.first()?.0.clone();
    Some(CoreOption { key: key.into(), name: name.trim().into(), about: String::new(), category: String::new(), values, usual, visible: true })
}

#[no_mangle]
extern "C" fn rfe_log_line(level: c_uint, line: *const c_char) {
    let line = unsafe { CStr::from_ptr(line) }.to_string_lossy();
    let line = line.trim_end();
    if line.is_empty() {
        return;
    }
    if level >= 2 || std::env::var_os("RFE_VERBOSE").is_some() {
        eprintln!("[core] {line}");
    }
    if level >= 3 {
        state().message(line.to_string());
    }
}

unsafe extern "C" fn current_framebuffer() -> usize {
    state().hw_target.as_ref().map_or(0, |t| t.framebuffer_id() as usize)
}

unsafe extern "C" fn proc_address(name: *const c_char) -> *const c_void {
    let find = state().gl_functions;
    find.map_or(std::ptr::null(), |f| f(name))
}

unsafe extern "C" fn environment(cmd: c_uint, data: *mut c_void) -> bool {
    const EXPERIMENTAL: c_uint = 0x10000;
    let mut s = state();
    // Queries that carry an argument; the others are matched below.
    macro_rules! answer {
        ($t:ty, $v:expr) => {{
            if data.is_null() {
                return false;
            }
            *(data as *mut $t) = $v;
            true
        }};
    }
    macro_rules! argument {
        ($t:ty) => {{
            if data.is_null() {
                return false;
            }
            &*(data as *const $t)
        }};
    }
    const AUDIO_VIDEO_ENABLE: c_uint = 47 | EXPERIMENTAL;
    const FASTFORWARDING: c_uint = 49 | EXPERIMENTAL;
    const SAVESTATE_CONTEXT: c_uint = 72 | EXPERIMENTAL;
    const TARGET_REFRESH_RATE: c_uint = 50 | EXPERIMENTAL;
    const INPUT_BITMASKS: c_uint = 51 | EXPERIMENTAL;
    const MEMORY_MAPS: c_uint = 36 | EXPERIMENTAL;
    const ACHIEVEMENTS: c_uint = 42 | EXPERIMENTAL;
    const HW_SHARED_CONTEXT: c_uint = 44 | EXPERIMENTAL;
    const TARGET_SAMPLE_RATE: c_uint = 81 | EXPERIMENTAL;
    const VFS: c_uint = 45 | EXPERIMENTAL;
    match cmd {
        // SET_ROTATION
        1 => {
            s.rotation = *argument!(c_uint) % 4;
            true
        }
        // GET_OVERSCAN, GET_CAN_DUPE
        2 => answer!(bool, false),
        3 => answer!(bool, true),
        // SET_MESSAGE, SET_MESSAGE_EXT: both start with the text
        6 | 60 => {
            let text = argument!(MessageExt).msg;
            if !text.is_null() {
                let text = CStr::from_ptr(text).to_string_lossy().trim().to_string();
                // melonDS DS says the same in every frame.
                static LAST: Mutex<String> = Mutex::new(String::new());
                let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
                if *last != text {
                    eprintln!("[core] {text}");
                    last.clone_from(&text);
                }
                s.message(text);
            }
            true
        }
        // SHUTDOWN
        7 => {
            s.shutdown = true;
            true
        }
        // Directories
        9 | 30 => answer!(*const c_char, s.system_dir.as_ptr()),
        31 => answer!(*const c_char, s.save_dir.as_ptr()),
        19 => answer!(*const c_char, s.core_path.as_ptr()),
        // SET_PIXEL_FORMAT
        10 => {
            s.format = match *argument!(c_uint) {
                0 => PixelFormat::Rgb1555,
                1 => PixelFormat::Xrgb8888,
                2 => PixelFormat::Rgb565,
                _ => return false,
            };
            true
        }
        // SET_HW_RENDER: OpenGL and OpenGL ES; cores with a choice then fall back to these
        14 => {
            if data.is_null() {
                return false;
            }
            if s.only_software {
                s.refused = true;
                return false;
            }
            let hw = &mut *(data as *mut HwRender);
            if !(1..=5).contains(&hw.context_type) {
                return false;
            }
            hw.get_current_framebuffer = Some(current_framebuffer);
            hw.get_proc_address = Some(proc_address);
            s.hw = Some(*hw);
            true
        }
        // GET_VARIABLE
        15 => {
            if data.is_null() {
                return false;
            }
            let v = &mut *(data as *mut Variable);
            let value = (!v.key.is_null()).then(|| s.options.get(CStr::from_ptr(v.key))).flatten();
            let held = value.and_then(|_| s.dual?.while_held(CStr::from_ptr(v.key), s.input.buttons[0]));
            let held = held.or_else(|| value.and_then(|x| s.hides_cursor(CStr::from_ptr(v.key), x)));
            v.value = held.or(value.map(|x| x.as_c_str())).map_or(std::ptr::null(), |x| x.as_ptr());
            value.is_some()
        }
        // SET_VARIABLES
        16 => {
            let mut v = data as *const Variable;
            while !v.is_null() && !(*v).key.is_null() {
                if !(*v).value.is_null() {
                    if let Some(option) = old_option(&string((*v).key), &CStr::from_ptr((*v).value).to_string_lossy()) {
                        s.define(option);
                    }
                }
                v = v.add(1);
            }
            true
        }
        // GET_VARIABLE_UPDATE
        17 => {
            let changed = std::mem::take(&mut s.options_changed);
            answer!(bool, changed)
        }
        // SET_FRAME_TIME_CALLBACK
        21 => {
            let f = *argument!(FrameTime);
            s.frame_time = f.callback.is_some().then_some(f);
            true
        }
        // GET_INPUT_DEVICE_CAPABILITIES: joypad, mouse, light gun, analog, pointer
        24 => answer!(u64, 1 << 1 | 1 << 2 | 1 << 4 | 1 << 5 | 1 << 6),
        // GET_LOG_INTERFACE
        // GET_VFS_INTERFACE
        VFS => !data.is_null() && crate::vfs::offer(&mut *(data as *mut crate::vfs::Info)),
        27 => answer!(LogCallback, LogCallback { log: rfe_log }),
        // SET_SYSTEM_AV_INFO
        32 => {
            let av = *argument!(AvInfo);
            s.timing_changed |= av.timing.fps != s.av.timing.fps || av.timing.sample_rate != s.av.timing.sample_rate;
            s.av = av;
            if let Some(t) = &mut s.hw_target {
                // This is only called from retro_run, where the core's context is current.
                if let Err(e) = t.resize(av.geometry.max_width, av.geometry.max_height) {
                    eprintln!("{e}");
                    return false;
                }
            }
            true
        }
        // SET_GEOMETRY: may not change the maximum
        37 => {
            let g = *argument!(Geometry);
            s.av.geometry = Geometry { max_width: s.av.geometry.max_width, max_height: s.av.geometry.max_height, ..g };
            true
        }
        // GET_LANGUAGE: English
        39 => answer!(c_uint, 0),
        // Core options
        52 => answer!(c_uint, 2),
        53 => {
            s.define_v1(data as *const OptionV1);
            true
        }
        54 => {
            s.define_v1(argument!(Intl<OptionV1>).us);
            true
        }
        67 => {
            s.define_v2(data as *const OptionsV2);
            true
        }
        68 => {
            s.define_v2(argument!(Intl<OptionsV2>).us);
            true
        }
        // SET_VARIABLE; without data it asks whether this is supported
        70 => {
            if !data.is_null() {
                let v = &*(data as *const Variable);
                if v.key.is_null() || v.value.is_null() {
                    return false;
                }
                if s.dual.is_some_and(|d| CStr::from_ptr(v.key).to_str().is_ok_and(|k| d.option(k).is_some())) {
                    return true;
                }
                s.set_option(CStr::from_ptr(v.key), CStr::from_ptr(v.value));
                s.options_changed = true;
            }
            true
        }
        // GET_PREFERRED_HW_RENDER: OpenGL core profile
        56 => answer!(c_uint, 3),
        // GET_DISK_CONTROL_INTERFACE_VERSION, GET_MESSAGE_INTERFACE_VERSION, GET_INPUT_MAX_USERS
        57 | 59 => answer!(c_uint, 1),
        61 => answer!(c_uint, PORTS as c_uint),
        // SET_AUDIO_BUFFER_STATUS_CALLBACK
        62 => {
            s.buffer_status = if data.is_null() { None } else { *(data as *const Option<unsafe extern "C" fn(bool, c_uint, bool)>) };
            true
        }
        // SET_MINIMUM_AUDIO_LATENCY, at most RetroArch's 512 ms
        63 => {
            s.min_latency_ms = if data.is_null() { 0 } else { (*(data as *const c_uint)).min(512) };
            true
        }
        // GET_JIT_CAPABLE
        74 => answer!(bool, true),
        AUDIO_VIDEO_ENABLE => answer!(c_uint, if s.unseen { 0 } else { 3 }),
        // RETRO_SAVESTATE_CONTEXT_ROLLBACK_NETPLAY
        SAVESTATE_CONTEXT if s.rolls_back => answer!(c_uint, 3),
        // GET_USERNAME
        38 if s.username.is_some() => answer!(*const c_char, s.username.as_ref().map_or(std::ptr::null(), |n| n.as_ptr())),
        // SET_NETPACKET_INTERFACE; without data it is taken back
        78 => {
            s.packets = if data.is_null() { None } else { Some(*argument!(Packets)) };
            true
        }
        FASTFORWARDING => answer!(bool, false),
        TARGET_REFRESH_RATE => answer!(f32, s.display_hz as f32),
        TARGET_SAMPLE_RATE => answer!(c_uint, crate::audio::DEVICE_RATE as c_uint),
        INPUT_BITMASKS => true,
        // SET_INPUT_DESCRIPTORS; one without a name ends the list
        11 => {
            let mut d = data as *const RawDescriptor;
            s.descriptors.clear();
            while !d.is_null() && !(*d).description.is_null() {
                let name = CStr::from_ptr((*d).description).to_string_lossy().trim().to_string();
                let device = (*d).device & 0xff;
                let name = match s.dual {
                    Some(rules) if device != 1 => Some(rules.name(&name).into()),
                    Some(rules) => rules.button((*d).id, &name).map(String::from),
                    None => Some(name),
                };
                if let Some(name) = name {
                    s.descriptors.push(Descriptor { port: (*d).port, device, index: (*d).index, id: (*d).id, name });
                }
                d = d.add(1);
            }
            true
        }
        // SET_CONTROLLER_INFO; one without types ends the list
        35 => {
            let mut port = data as *const ControllerInfo;
            s.controllers.clear();
            while !port.is_null() && !(*port).types.is_null() {
                let types = std::slice::from_raw_parts((*port).types, (*port).count as usize);
                let name = |t: &ControllerDescription| if t.name.is_null() { String::new() } else { CStr::from_ptr(t.name).to_string_lossy().trim().to_string() };
                s.controllers.push(types.iter().map(|t| (t.id, name(t))).collect());
                port = port.add(1);
            }
            true
        }
        // SET_CORE_OPTIONS_DISPLAY
        55 => {
            let v = argument!(OptionVisible);
            let key = string(v.key);
            if let Some(option) = s.option_list.iter_mut().find(|o| o.key == key) {
                option.visible = v.visible;
            }
            true
        }
        // SET_CORE_OPTIONS_UPDATE_DISPLAY_CALLBACK
        69 => {
            s.options_display = if data.is_null() { None } else { *(data as *const Option<unsafe extern "C" fn() -> bool>) };
            true
        }
        // Told, but nothing to do: performance level, disk control, no-game
        // support, subsystems, serialization quirks.
        8 | 13 | 18 | 34 | 44 | 58 => true,
        // The core always gets a context of its own, sharing with the window's.
        ACHIEVEMENTS | HW_SHARED_CONTEXT => true,
        MEMORY_MAPS => {
            let map = data as *const MemoryMap;
            s.memory_maps.0 = if map.is_null() || (*map).descriptors.is_null() { Vec::new() } else { std::slice::from_raw_parts((*map).descriptors, (*map).count as usize).to_vec() };
            s.memory_maps.0.iter_mut().for_each(|d| d.space = std::ptr::null());
            s.memory_maps.1 += 1;
            true
        }
        _ => false,
    }
}

unsafe extern "C" fn video_refresh(data: *const c_void, width: c_uint, height: c_uint, pitch: usize) {
    let mut s = state();
    // NULL repeats the last frame.
    if data.is_null() || width == 0 || height == 0 || s.unseen {
        return;
    }
    let format = s.format;
    let f = &mut s.frame;
    (f.width, f.height, f.fresh) = (width, height, true);
    f.hw = data as usize == usize::MAX;
    if !f.hw {
        let bytes = if format == PixelFormat::Xrgb8888 { 4 } else { 2 };
        // The last row may end at its last pixel.
        let len = pitch * (height as usize - 1) + width as usize * bytes;
        convert(std::slice::from_raw_parts(data as *const u8, len), pitch, width as usize, format, &mut f.rgba);
    }
}

fn convert(src: &[u8], pitch: usize, width: usize, format: PixelFormat, out: &mut Vec<u8>) {
    let wide5 = |v: u16| ((v & 31) << 3 | (v & 31) >> 2) as u8;
    out.clear();
    for row in src.chunks(pitch) {
        match format {
            PixelFormat::Xrgb8888 => out.extend(row[..width * 4].chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255])),
            PixelFormat::Rgb565 => out.extend(row[..width * 2].chunks_exact(2).flat_map(|p| {
                let v = u16::from_ne_bytes([p[0], p[1]]);
                let g = v >> 5 & 63;
                [wide5(v >> 11), (g << 2 | g >> 4) as u8, wide5(v), 255]
            })),
            PixelFormat::Rgb1555 => out.extend(row[..width * 2].chunks_exact(2).flat_map(|p| {
                let v = u16::from_ne_bytes([p[0], p[1]]);
                [wide5(v >> 10), wide5(v >> 5), wide5(v), 255]
            })),
        }
    }
}

unsafe extern "C" fn audio_sample(left: i16, right: i16) {
    let mut s = state();
    if !s.unseen {
        s.audio.extend([left, right]);
    }
}

unsafe extern "C" fn audio_batch(data: *const i16, frames: usize) -> usize {
    let mut s = state();
    if !data.is_null() && !s.unseen {
        s.audio.extend_from_slice(std::slice::from_raw_parts(data, frames * 2));
    }
    frames
}

unsafe extern "C" fn input_poll() {}

unsafe extern "C" fn input_state(port: c_uint, device: c_uint, index: c_uint, id: c_uint) -> i16 {
    let s = state();
    let (i, port) = (&s.input, port as usize);
    if port >= PORTS {
        return 0;
    }
    let point = i.points[port];
    let buttons = i.buttons[port] & !s.dual.map_or(0, |d| d.withheld);
    let pressed = |id: u32| buttons >> id & 1 != 0;
    // The upper bits are a subclass of the device.
    match (device & 0xff, index, id) {
        (1, _, 256) => buttons as i16,
        (1, _, 0..=15) => (buttons >> id & 1) as i16,
        (5, 0 | 1, 0 | 1) => i.sticks[port][(index * 2 + id) as usize],
        (5, 2, 12 | 13) if i.triggers[port][id as usize - 12] > 0 && s.dual.is_none_or(|d| d.withheld >> id & 1 == 0) => i.triggers[port][id as usize - 12],
        (5, 2, 0..=15) => (buttons >> id & 1) as i16 * 0x7fff,
        (2, _, _) => match id {
            0 => point.moved.0,
            1 => point.moved.1,
            2 => point.left as i16,
            3 => point.right as i16,
            _ => 0,
        },
        (6, 0, _) => match (id, point.at) {
            (0, Some((x, _))) => x,
            (1, Some((_, y))) => y,
            (2, Some(_)) | (3, Some(_)) => point.left as i16,
            (15, at) => at.is_none() as i16,
            _ => 0,
        },
        // A light gun: aux A and B, start, select and reload are buttons of the pad.
        (4, _, _) => match (id, point.at) {
            (13, Some((x, _))) => x,
            (14, Some((_, y))) => y,
            (15, at) => at.is_none() as i16,
            (0, _) => point.moved.0,
            (1, _) => point.moved.1,
            (2, _) => point.left as i16,
            (3, _) => (point.right || pressed(8)) as i16,
            (4, _) => pressed(1) as i16,
            (6, _) => pressed(3) as i16,
            (7, _) => pressed(2) as i16,
            (16, _) => pressed(9) as i16,
            _ => 0,
        },
        _ => 0,
    }
}

macro_rules! api {
    ($($name:ident: fn($($arg:ty),*) $(-> $ret:ty)?;)*) => {
        struct Api { $($name: unsafe extern "C" fn($($arg),*) $(-> $ret)?),* }
        impl Api {
            unsafe fn load(lib: &Library) -> Result<Api, libloading::Error> {
                Ok(Api { $($name: *lib.get(concat!("retro_", stringify!($name), "\0").as_bytes())?),* })
            }
        }
    };
}

api! {
    api_version: fn() -> c_uint;
    set_environment: fn(unsafe extern "C" fn(c_uint, *mut c_void) -> bool);
    set_video_refresh: fn(unsafe extern "C" fn(*const c_void, c_uint, c_uint, usize));
    set_audio_sample: fn(unsafe extern "C" fn(i16, i16));
    set_audio_sample_batch: fn(unsafe extern "C" fn(*const i16, usize) -> usize);
    set_input_poll: fn(unsafe extern "C" fn());
    set_input_state: fn(unsafe extern "C" fn(c_uint, c_uint, c_uint, c_uint) -> i16);
    set_controller_port_device: fn(c_uint, c_uint);
    init: fn();
    deinit: fn();
    get_system_info: fn(*mut SystemInfo);
    get_system_av_info: fn(*mut AvInfo);
    load_game: fn(*const GameInfo) -> bool;
    unload_game: fn();
    run: fn();
    reset: fn();
    get_memory_data: fn(c_uint) -> *mut c_void;
    get_memory_size: fn(c_uint) -> usize;
    serialize_size: fn() -> usize;
    serialize: fn(*mut c_void, usize) -> bool;
    unserialize: fn(*const c_void, usize) -> bool;
    cheat_reset: fn();
    cheat_set: fn(c_uint, bool, *const c_char);
}

const SAVE_RAM: c_uint = 0;

pub struct Core {
    api: Api,
    pub name: String,
    pub version: String,
    /// Lower case, without dots.
    pub extensions: Vec<String>,
    pub need_fullpath: bool,
    pub block_extract: bool,
    loaded: bool,
    /// Kept alive while the core uses it.
    content: Vec<u8>,
}

impl Core {
    /// `chosen`: what the user has set its options to
    pub fn open(path: &Path, dirs: &crate::cores::Dirs, chosen: HashMap<String, String>) -> Result<Core, String> {
        let cstring = |p: &Path| CString::new(p.as_os_str().as_encoded_bytes()).unwrap_or_default();
        {
            let mut s = state();
            *s = State { display_hz: s.display_hz, username: s.username.take(), rolls_back: s.rolls_back, only_software: s.only_software, ..State::new() };
            s.system_dir = cstring(&dirs.system);
            s.save_dir = cstring(&dirs.saves);
            s.core_path = cstring(path);
            s.chosen = chosen;
            s.dual = crate::dual::Rules::of(path);
        }
        unsafe {
            let lib = Library::new(path).map_err(|e| t!("cannot load the core: {e}", e))?;
            let api = Api::load(&lib).map_err(|e| t!("not a libretro core: {e}", e))?;
            crate::netplay::clock::give(api.init as *const c_void);
            crate::dns::give(api.init as *const c_void, &dirs.settings);
            crate::unlock::give(api.init as *const c_void, path);
            // Never unloaded: cores leave threads and thread-local destructors behind.
            std::mem::forget(lib);
            if (api.api_version)() != 1 {
                return Err(t!("unsupported libretro API version").into());
            }
            let mut info: SystemInfo = std::mem::zeroed();
            (api.get_system_info)(&mut info);
            let text = |p: *const c_char| if p.is_null() { String::new() } else { CStr::from_ptr(p).to_string_lossy().into_owned() };
            let core = Core {
                name: text(info.library_name),
                version: text(info.library_version),
                extensions: text(info.valid_extensions).to_lowercase().split('|').map(String::from).collect(),
                need_fullpath: info.need_fullpath, block_extract: info.block_extract,
                api, loaded: false, content: Vec::new(),
            };
            // In RetroArch's order: some cores create what the other callbacks are kept in here.
            (core.api.set_environment)(environment);
            (core.api.init)();
            (core.api.set_video_refresh)(video_refresh);
            (core.api.set_audio_sample)(audio_sample);
            (core.api.set_audio_sample_batch)(audio_batch);
            (core.api.set_input_poll)(input_poll);
            (core.api.set_input_state)(input_state);
            Ok(core)
        }
    }

    pub fn load_game(&mut self, path: &Path) -> Result<(), String> {
        let c_path = CString::new(path.as_os_str().as_encoded_bytes()).map_err(|e| e.to_string())?;
        if !self.need_fullpath {
            self.content = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let info = GameInfo {
            path: c_path.as_ptr(),
            data: if self.need_fullpath { std::ptr::null() } else { self.content.as_ptr().cast() },
            size: self.content.len(),
            meta: std::ptr::null(),
        };
        self.loaded = unsafe { (self.api.load_game)(&info) };
        if !self.loaded {
            if state().refused {
                return Err(t!("{core} needs OpenGL, and can only run one console at a time.", core = self.name));
            }
            return Err(t!("{core} could not load this game.", core = self.name));
        }
        let mut av = AvInfo::default();
        unsafe { (self.api.get_system_av_info)(&mut av) };
        state().av = av;
        Ok(())
    }

    /// What is plugged into a port of the console: 0 for nothing, 1 for the usual pad, or one of
    /// `State::controllers`. For after loading a game.
    pub fn connect(&self, port: usize, device: u32) {
        unsafe { (self.api.set_controller_port_device)(port as c_uint, device) }
    }

    pub fn run(&self) {
        state().follow_stylus();
        unsafe { (self.api.run)() }
    }

    /// Does it talk to other devices itself?
    pub fn has_packets(&self) -> bool {
        state().packets.is_some_and(|p| p.start.is_some() && p.receive.is_some())
    }

    /// `me`: 0 for the host, for which `others` are those that are there. False: the core does not take one of them.
    pub fn start_packets(&self, me: u16, others: &[u16], carrier: Box<dyn Carrier>) -> bool {
        *self::carrier() = Some(carrier);
        let Some(p) = state().packets else { return false };
        let Some(start) = p.start else { return false };
        unsafe {
            start(me, send_packet, receive_packets);
            me != 0 || others.iter().all(|o| p.connected.is_none_or(|f| f(*o)))
        }
    }

    /// Between two frames
    pub fn poll_packets(&self) {
        unsafe {
            receive_packets();
            let poll = state().packets.and_then(|p| p.poll);
            poll.into_iter().for_each(|f| f());
        }
    }

    /// For the host
    pub fn lost_player(&self, id: u16) {
        let lost = state().packets.and_then(|p| p.disconnected);
        lost.into_iter().for_each(|f| unsafe { f(id) });
    }

    pub fn stop_packets(&self) {
        let stop = state().packets.and_then(|p| p.stop);
        stop.into_iter().for_each(|f| unsafe { f() });
        carrier().take();
    }

    pub fn reset(&self) {
        unsafe { (self.api.reset)() }
    }

    /// These codes and no others are in effect from now on.
    pub fn set_cheats(&self, codes: &[String]) {
        unsafe { (self.api.cheat_reset)() };
        for (i, code) in codes.iter().filter_map(|c| CString::new(c.as_str()).ok()).enumerate() {
            unsafe { (self.api.cheat_set)(i as c_uint, true, code.as_ptr()) };
        }
    }

    /// Lets the core say which options are visible now.
    pub fn refresh_options(&self) {
        let callback = state().options_display;
        if let Some(callback) = callback {
            unsafe { callback() };
        }
    }

    /// The state of the whole machine. Its OpenGL context must be current, if it has one; so too
    /// for `restore`.
    pub fn save_state(&self) -> Result<Vec<u8>, String> {
        let size = unsafe { (self.api.serialize_size)() };
        if size == 0 {
            return Err(t!("{core} cannot save states of this game.", core = self.name));
        }
        let mut data = vec![0u8; size];
        if unsafe { (self.api.serialize)(data.as_mut_ptr().cast(), size) } { Ok(data) } else { Err(t!("{core} could not save the state.", core = self.name)) }
    }

    pub fn restore(&self, data: &[u8]) -> Result<(), String> {
        if unsafe { (self.api.unserialize)(data.as_ptr().cast(), data.len()) } {
            Ok(())
        } else {
            Err(t!("{core} rejected this state. It may be from another core version.", core = self.name))
        }
    }

    /// The functions that say where the kinds of memory are, and how large they are
    pub fn memory(&self) -> (unsafe extern "C" fn(c_uint) -> *mut c_void, unsafe extern "C" fn(c_uint) -> usize) {
        (self.api.get_memory_data, self.api.get_memory_size)
    }

    /// Battery-backed memory; empty if the game has none.
    pub fn save_ram(&mut self) -> &mut [u8] {
        unsafe {
            let (data, size) = ((self.api.get_memory_data)(SAVE_RAM), (self.api.get_memory_size)(SAVE_RAM));
            if data.is_null() || size == 0 { &mut [] } else { std::slice::from_raw_parts_mut(data.cast(), size) }
        }
    }
}

impl Drop for Core {
    fn drop(&mut self) {
        unsafe {
            if self.loaded {
                (self.api.unload_game)();
            }
            (self.api.deinit)();
        }
    }
}

/// Cores say what their options are only when they are loaded, and are not made to be loaded one after
/// the other. So another process of rfe does that, with this argument and the core's name.
pub const OPTIONS_OF: &str = "--options-of-core";
/// Before what it says, as cores may say something as well
const SAYS: &str = "rfe-options:";

pub fn print_options(id: String) -> std::process::ExitCode {
    let opened = crate::cores::Dirs::from_env().and_then(|dirs| Core::open(&dirs.cores.join(format!("{id}_libretro.so")), &dirs, HashMap::new()));
    match opened {
        Ok(core) => {
            let s = state();
            let options: Vec<_> = s.option_list.iter().filter(|o| o.visible).map(|o| serde_json::json!([o.key, o.name, o.about, o.usual, o.category, o.values])).collect();
            println!("\n{SAYS}{}", serde_json::json!({ "options": options, "categories": s.categories, "version": core.version }));
            // Without the core's end, which comes too early for some.
            std::mem::forget(core);
            unsafe { libc::fflush(std::ptr::null_mut()) };
            let _ = std::io::Write::flush(&mut std::io::stdout());
            unsafe { libc::_exit(0) }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// The options that a core has, and their categories
#[derive(Clone, Debug, Default)]
pub struct Options {
    pub all: Vec<CoreOption>,
    pub categories: Vec<(String, String)>,
    /// What the core calls its version
    pub version: String,
}

/// Asks for them. It can take a second.
pub fn options_of(id: &str) -> Result<Options, String> {
    use std::process::{Command, Stdio};
    let failed = |e: std::io::Error| t!("cannot read core options: {e}", e);
    let exe = crate::cores::program().map_err(failed)?;
    let mut child = Command::new(exe).args([OPTIONS_OF, id]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(failed)?;
    let mut out = child.stdout.take().ok_or(t!("cannot read core options"))?;
    let reader = std::thread::spawn(move || {
        let mut said = Vec::new();
        let _ = std::io::Read::read_to_end(&mut out, &mut said);
        said
    });
    let start = std::time::Instant::now();
    while child.try_wait().map_err(failed)?.is_none() {
        if start.elapsed() > std::time::Duration::from_secs(20) {
            let _ = child.kill();
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let said = reader.join().unwrap_or_default();
    parse_options(&String::from_utf8_lossy(&said)).ok_or_else(|| t!("the core reported no options").into())
}

fn parse_options(said: &str) -> Option<Options> {
    let said: serde_json::Value = serde_json::from_str(said.lines().rev().find_map(|l| l.strip_prefix(SAYS))?).ok()?;
    let text = |v: &serde_json::Value| v.as_str().unwrap_or_default().to_string();
    let pairs = |v: &serde_json::Value| v.as_array().into_iter().flatten().map(|p| (text(&p[0]), text(&p[1]))).collect::<Vec<_>>();
    let all = said["options"].as_array()?.iter().map(|o| CoreOption {
        key: text(&o[0]), name: text(&o[1]), about: text(&o[2]), usual: text(&o[3]), category: text(&o[4]), values: pairs(&o[5]), visible: true,
    }).filter(|o| o.values.len() > 1).collect();
    Some(Options { all, categories: pairs(&said["categories"]), version: text(&said["version"]) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options() {
        let region = old_option("region", "Region; auto|ntsc|pal").unwrap();
        assert_eq!((region.name.as_str(), region.usual.as_str(), region.values.len()), ("Region", "auto", 3));
        assert_eq!(old_option("x", "no choices"), None);
        let mut s = State::new();
        s.chosen = HashMap::from([("region".into(), "pal".into()), ("speed".into(), "gone".into())]);
        s.define(region.clone());
        s.define(old_option("speed", "Speed; slow|fast").unwrap());
        assert_eq!((s.option_value("region"), s.option_value("speed"), s.options_changed), ("pal".into(), "slow".into(), false));
        s.choose_option("speed", Some("fast"));
        s.choose_option("region", None);
        // Defined again, as some cores do: the user's choice stays.
        s.define(old_option("speed", "Speed; slow|fast").unwrap());
        s.define(region);
        assert_eq!((s.option_value("region"), s.option_value("speed"), s.options_changed), ("auto".into(), "fast".into(), true));
        assert_eq!(s.option_list.len(), 2);
    }

    #[test]
    fn the_cursor_is_for_sticks() {
        let mut s = State::new();
        s.dual = crate::dual::Rules::of(Path::new("melondsds_libretro.so"));
        s.define(old_option("melonds_show_cursor", "Cursor; disabled|touching|timeout|always").unwrap());
        let told = |s: &State| s.hides_cursor(c"melonds_show_cursor", &s.options[c"melonds_show_cursor"]).is_none();
        let frame = |s: &mut State, at, left, x| {
            (s.input.points[0].at, s.input.points[0].left, s.input.sticks[0][2]) = (at, left, x);
            s.follow_stylus();
            (told(s), std::mem::take(&mut s.options_changed))
        };
        assert_eq!(frame(&mut s, None, false, 0), (false, false));
        (0..RESTED).for_each(|_| assert_eq!(frame(&mut s, None, false, 8000), (false, false)));
        // Beyond a quarter, and it stays when the stick is released
        assert_eq!(frame(&mut s, None, false, 8300), (true, true));
        assert_eq!(frame(&mut s, None, false, 0), (true, false));
        assert_eq!(frame(&mut s, Some((5, 5)), true, 0), (false, true));
        assert_eq!(frame(&mut s, Some((5, 5)), false, 0), (false, false));
        // A mouse that only lies there does not matter.
        (0..RESTED).for_each(|_| { frame(&mut s, Some((5, 5)), false, 9000); });
        assert_eq!(frame(&mut s, Some((5, 5)), false, 9000).0, true);
        assert_eq!(s.option_value("melonds_show_cursor"), "timeout");
        // What else the user chooses counts as it is.
        s.choose_option("melonds_show_cursor", Some("touching"));
        assert_eq!(frame(&mut s, Some((9, 5)), true, 0).0, true);
    }

    #[test]
    fn pixel_formats() {
        let mut out = Vec::new();
        convert(&0x001fu16.to_ne_bytes(), 2, 1, PixelFormat::Rgb565, &mut out);
        assert_eq!(out, [0, 0, 255, 255]);
        convert(&0x7c00u16.to_ne_bytes(), 2, 1, PixelFormat::Rgb1555, &mut out);
        assert_eq!(out, [255, 0, 0, 255]);
        // two rows with padding, the second ending at its last pixel
        convert(&[1, 2, 3, 0, 9, 9, 9, 9, 4, 5, 6, 0], 8, 1, PixelFormat::Xrgb8888, &mut out);
        assert_eq!(out, [3, 2, 1, 255, 6, 5, 4, 255]);
    }
}

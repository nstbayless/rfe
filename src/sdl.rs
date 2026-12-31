//! What is used of SDL 3: gamepads, and sound. The window is Qt's.
//!
//! SDL itself is built by the sdl3-sys crate as it comes. Nothing here second-guesses it; what
//! rfe knows beyond SDL is in `input::Model`.
use sdl3_sys::everything as sys;
use crate::masking::Filler;
use std::cell::UnsafeCell;
use std::path::Path;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::rc::Rc;

fn error() -> String {
    text(sys::SDL_GetError())
}

fn text(p: *const c_char) -> String {
    // SAFETY: SDL's strings end with a zero, and are copied before anything can change them.
    if p.is_null() { String::new() } else { unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned() }
}

struct Library;

impl Drop for Library {
    fn drop(&mut self) {
        // On Android the window is SDL's too, and stays for as long as the process does (android.rs).
        #[cfg(target_os = "android")]
        unsafe { sys::SDL_QuitSubSystem(sys::SDL_INIT_GAMEPAD | sys::SDL_INIT_EVENTS | sys::SDL_WasInit(sys::SDL_INIT_AUDIO)) }
        #[cfg(not(target_os = "android"))]
        unsafe { sys::SDL_Quit() }
    }
}

/// SDL, for as long as anything of it is in use. Only for the main thread.
#[derive(Clone)]
pub struct Sdl(#[allow(dead_code)] Rc<Library>); // held so that SDL stays

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// Also from SIGINT and SIGTERM
    Quit,
    Added(u32),
    Removed(u32),
    /// Steam has said since, or anew, which gamepad this copy of its stands for.
    Renamed(u32),
    Button(u32, Button),
    Axis(u32, Axis, i16),
}

impl Sdl {
    pub fn new() -> Result<Sdl, String> {
        // Its window is not SDL's, so to SDL it never has the focus.
        for (hint, value) in [(sys::SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, c"1"), (sys::SDL_HINT_AUDIO_DEVICE_SAMPLE_FRAMES, c"512")] {
            unsafe { sys::SDL_SetHint(hint, value.as_ptr()) };
        }
        if unsafe { sys::SDL_Init(sys::SDL_INIT_GAMEPAD | sys::SDL_INIT_EVENTS) } { Ok(Sdl(Rc::new(Library))) } else { Err(error()) }
    }

    pub fn poll(&self) -> Option<Event> {
        #[cfg(feature = "fake-pads")]
        crate::fakepads::step();
        loop {
            let mut e = sys::SDL_Event::default();
            if !next_event(&mut e) {
                return None;
            }
            // SAFETY: the type says which part is filled in.
            let event = unsafe {
                match sys::SDL_EventType(e.r#type) {
                    sys::SDL_EVENT_QUIT => Some(Event::Quit),
                    sys::SDL_EVENT_GAMEPAD_ADDED => Some(Event::Added(e.gdevice.which.0)),
                    sys::SDL_EVENT_GAMEPAD_REMOVED => Some(Event::Removed(e.gdevice.which.0)),
                    sys::SDL_EVENT_GAMEPAD_STEAM_HANDLE_UPDATED => Some(Event::Renamed(e.gdevice.which.0)),
                    sys::SDL_EVENT_GAMEPAD_BUTTON_DOWN => Button::of(e.gbutton.button.into()).map(|b| Event::Button(e.gbutton.which.0, b)),
                    sys::SDL_EVENT_GAMEPAD_AXIS_MOTION => Axis::of(e.gaxis.axis.into()).map(|a| Event::Axis(e.gaxis.which.0, a, e.gaxis.value)),
                    _ => None,
                }
            };
            if event.is_some() {
                return event;
            }
        }
    }
}

/// The next event that is of gamepads. On Android SDL also has the window, whose events are
/// src/android.rs's: those are left for it.
#[cfg(not(target_os = "android"))]
fn next_event(e: &mut sys::SDL_Event) -> bool {
    unsafe { sys::SDL_PollEvent(e) }
}

#[cfg(target_os = "android")]
fn next_event(e: &mut sys::SDL_Event) -> bool {
    unsafe {
        sys::SDL_PumpEvents();
        let (first, last) = (sys::SDL_EVENT_JOYSTICK_AXIS_MOTION.0, sys::SDL_EVENT_FINGER_DOWN.0 - 1);
        sys::SDL_PeepEvents(e, 1, sys::SDL_GETEVENT, first, last) == 1
    }
}

macro_rules! numbered {
    ($(#[$doc:meta])* $name:ident { $($item:ident),* }, $raw:ident, $to:ident, $from:ident) => {
        $(#[$doc])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($item),* }

        impl $name {
            pub const ALL: &[$name] = &[$($name::$item),*];

            fn of(number: c_int) -> Option<$name> {
                usize::try_from(number).ok().and_then(|n| $name::ALL.get(n)).copied()
            }

            fn raw(self) -> sys::$raw {
                sys::$raw(self as c_int)
            }

            /// SDL's name for it, as in its mappings
            pub fn string(self) -> String {
                text(unsafe { sys::$to(self.raw()) })
            }

            pub fn from_string(name: &str) -> Option<$name> {
                let name = CString::new(name).ok()?;
                $name::of(unsafe { sys::$from(name.as_ptr()) }.0)
            }
        }
    };
}

numbered!(
    /// Those of the diamond by their place, whatever is printed on them. SDL's order.
    Button {
        South, East, West, North, Back, Guide, Start, LeftStick, RightStick, LeftShoulder, RightShoulder, DPadUp, DPadDown, DPadLeft, DPadRight,
        Misc1, RightPaddle1, LeftPaddle1, RightPaddle2, LeftPaddle2, Touchpad, Misc2, Misc3, Misc4, Misc5, Misc6
    }, SDL_GamepadButton, SDL_GetGamepadStringForButton, SDL_GetGamepadButtonFromString
);
numbered!(
    Axis { LeftX, LeftY, RightX, RightY, TriggerLeft, TriggerRight }, SDL_GamepadAxis, SDL_GetGamepadStringForAxis, SDL_GetGamepadAxisFromString
);

pub type GamepadType = sys::SDL_GamepadType;
pub type ButtonLabel = sys::SDL_GamepadButtonLabel;

/// An opened one
pub struct Gamepad {
    raw: *mut sys::SDL_Gamepad,
    pub id: u32,
    /// It is part of the device that this runs on, as far as the system knows.
    pub is_fixed: bool,
    _sdl: Sdl,
}

/// Is what SDL calls this path on a USB port that nothing can be unplugged from? `sys`: /sys
fn is_fixed(path: &str, sys: &Path) -> bool {
    let name = path.rsplit('/').next().unwrap_or_default();
    let place = match name {
        n if n.starts_with("event") || n.starts_with("js") => sys.join("class/input").join(n),
        n if n.starts_with("hidraw") => sys.join("class/hidraw").join(n),
        // "3-1:1.2" is an interface of the device "3-1".
        n => sys.join("bus/usb/devices").join(n.split(':').next().unwrap_or(n)),
    };
    // The nearest one: what it is plugged into may well be fixed.
    let device = place.canonicalize().ok();
    let known = device.iter().flat_map(|d| d.ancestors()).find_map(|d| std::fs::read_to_string(d.join("removable")).ok());
    known.is_some_and(|k| k.trim() == "fixed")
}

impl Gamepad {
    pub fn open(sdl: &Sdl, id: u32) -> Result<Gamepad, String> {
        let raw = unsafe { sys::SDL_OpenGamepad(sys::SDL_JoystickID(id)) };
        if raw.is_null() {
            return Err(error());
        }
        let is_fixed = is_fixed(&text(unsafe { sys::SDL_GetGamepadPath(raw) }), Path::new("/sys"));
        Ok(Gamepad { raw, id, is_fixed, _sdl: sdl.clone() })
    }

    /// Tells SDL which of a device's buttons is which; `fields` as in its gamepad mappings.
    pub fn describe(&self, fields: &str) {
        let Ok(text) = CString::new(format!("*,*,{fields}")) else { return };
        if !unsafe { sys::SDL_SetGamepadMapping(sys::SDL_JoystickID(self.id), text.as_ptr()) } {
            eprintln!("cannot describe a gamepad to SDL: {}", error());
        }
    }

    /// Whether there is such a button at all, as far as SDL knows
    pub fn has_button(&self, button: Button) -> bool {
        unsafe { sys::SDL_GamepadHasButton(self.raw, button.raw()) }
    }

    pub fn has_axis(&self, axis: Axis) -> bool {
        unsafe { sys::SDL_GamepadHasAxis(self.raw, axis.raw()) }
    }

    /// The type in SDL's mapping, which can be finer than `kind`: "saturn", "wiiupro"
    pub fn described_as(&self) -> String {
        let raw = unsafe { sys::SDL_GetGamepadMapping(self.raw) };
        let mapping = text(raw);
        unsafe { sys::SDL_free(raw.cast()) };
        mapping.split(',').find_map(|f| f.strip_prefix("type:")).unwrap_or_default().to_lowercase()
    }

    /// Does SDL drive it by itself, instead of through the system's driver?
    pub fn by_hid(&self) -> bool {
        unsafe { sys::SDL_GetJoystickGUID(sys::SDL_GetGamepadJoystick(self.raw)) }.data[14] == b'h'
    }

    pub fn name(&self) -> String {
        text(unsafe { sys::SDL_GetGamepadName(self.raw) })
    }

    /// Its own: `name` is the mapping's, which gamepads of the same kind share.
    pub fn own_name(&self) -> String {
        text(unsafe { sys::SDL_GetJoystickName(sys::SDL_GetGamepadJoystick(self.raw)) })
    }

    pub fn serial(&self) -> String {
        text(unsafe { sys::SDL_GetGamepadSerial(self.raw) })
    }

    /// The maker's number and the product's; 0 if unknown
    pub fn ids(&self) -> (u16, u16) {
        unsafe { (sys::SDL_GetGamepadVendor(self.raw), sys::SDL_GetGamepadProduct(self.raw)) }
    }

    /// Is it Steam Input's copy of a real one? `ids` are those of the real one then.
    pub fn is_steams(&self) -> bool {
        self.steam_handle() != 0
    }

    /// Steam's number for the real one, 0 if this is no copy
    pub fn steam_handle(&self) -> u64 {
        unsafe { sys::SDL_GetGamepadSteamHandle(self.raw) }
    }

    /// What Linux calls the way it is connected: 3 for USB, 5 for Bluetooth
    pub fn bus(&self) -> u16 {
        let guid = unsafe { sys::SDL_GetJoystickGUID(sys::SDL_GetGamepadJoystick(self.raw)) };
        u16::from_le_bytes([guid.data[0], guid.data[1]])
    }

    /// Through Steam Input, that of the real one
    pub fn kind(&self) -> GamepadType {
        unsafe { sys::SDL_GetGamepadType(self.raw) }
    }

    /// What is printed on a button of the diamond
    pub fn label(&self, button: Button) -> ButtonLabel {
        unsafe { sys::SDL_GetGamepadButtonLabel(self.raw, button.raw()) }
    }

    pub fn button(&self, button: Button) -> bool {
        unsafe { sys::SDL_GetGamepadButton(self.raw, button.raw()) }
    }

    pub fn axis(&self, axis: Axis) -> i16 {
        unsafe { sys::SDL_GetGamepadAxis(self.raw, axis.raw()) }
    }
}

impl Drop for Gamepad {
    fn drop(&mut self) {
        unsafe { sys::SDL_CloseGamepad(self.raw) }
    }
}

/// The numbers of the buttons that src/mappings.rs (`TOUCH`) has for the first targets; the triggers are none.
pub const BUTTONS: [Option<Button>; 16] = [
    Some(Button::South), Some(Button::West), Some(Button::Back), Some(Button::Start), Some(Button::DPadUp), Some(Button::DPadDown), Some(Button::DPadLeft), Some(Button::DPadRight),
    Some(Button::East), Some(Button::North), Some(Button::LeftShoulder), Some(Button::RightShoulder), None, None, Some(Button::LeftStick), Some(Button::RightStick),
];

/// A gamepad of buttons on a touch screen, which SDL takes for a real one
pub struct Virtual {
    pub id: u32,
    joystick: *mut sys::SDL_Joystick,
}

impl Virtual {
    /// `ids`: the maker's number and the product's
    pub fn attach(name: &str, ids: (u16, u16)) -> Result<Virtual, String> {
        let name = CString::new(name).unwrap_or_default();
        let desc = sys::SDL_VirtualJoystickDesc {
            r#type: sys::SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16, vendor_id: ids.0, product_id: ids.1, naxes: 6, nbuttons: 15, name: name.as_ptr(), ..Default::default()
        };
        let id = unsafe { sys::SDL_AttachVirtualJoystick(&desc) };
        if id.0 == 0 {
            return Err(error());
        }
        let joystick = unsafe { sys::SDL_OpenJoystick(id) };
        if joystick.is_null() {
            let e = error();
            unsafe { sys::SDL_DetachVirtualJoystick(id) };
            return Err(e);
        }
        Ok(Virtual { id: id.0, joystick })
    }

    /// SDL ends them all when the last of rfe that uses gamepads does.
    pub fn is_there(&self) -> bool {
        unsafe { sys::SDL_GetJoystickFromID(sys::SDL_JoystickID(self.id)) == self.joystick }
    }

    pub fn press(&self, held: &crate::touchpad::Held) {
        let held = &held.0;
        for (target, button) in BUTTONS.iter().enumerate() {
            if let Some(button) = button {
                unsafe { sys::SDL_SetJoystickVirtualButton(self.joystick, *button as c_int, held[target] > 0.5) };
            }
        }
        let way = |first: usize| ((held[first + 1] - held[first]) * i16::MAX as f32) as i16;
        // All of the axis is its way.
        let trigger = |target: usize| (held[target].clamp(0.0, 1.0) * 65535.0 - 32768.0) as i16;
        for (axis, value) in [way(16), way(18), way(20), way(22), trigger(12), trigger(13)].into_iter().enumerate() {
            unsafe { sys::SDL_SetJoystickVirtualAxis(self.joystick, axis as c_int, value) };
        }
    }
}

impl Drop for Virtual {
    fn drop(&mut self) {
        if self.is_there() {
            unsafe {
                sys::SDL_CloseJoystick(self.joystick);
                sys::SDL_DetachVirtualJoystick(sys::SDL_JoystickID(self.id));
            }
        }
    }
}

fn spec(format: sys::SDL_AudioFormat, channels: c_int, freq: c_int) -> sys::SDL_AudioSpec {
    sys::SDL_AudioSpec { format, channels, freq }
}

/// The default sound device, as everything here opens it. SDL moves along when the user changes it.
struct Speaker {
    id: sys::SDL_AudioDeviceID,
    _sdl: Sdl,
}

impl Speaker {
    fn open(sdl: &Sdl) -> Result<Speaker, String> {
        let wanted = spec(sys::SDL_AUDIO_F32, 2, crate::audio::DEVICE_RATE);
        unsafe {
            if !sys::SDL_InitSubSystem(sys::SDL_INIT_AUDIO) {
                return Err(error());
            }
            let id = sys::SDL_OpenAudioDevice(sys::SDL_AUDIO_DEVICE_DEFAULT_PLAYBACK, &wanted);
            if id.0 == 0 { Err(error()) } else { Ok(Speaker { id, _sdl: sdl.clone() }) }
        }
    }

    fn stream(&self, from: sys::SDL_AudioSpec) -> Result<Stream, String> {
        unsafe {
            let raw = sys::SDL_CreateAudioStream(&from, std::ptr::null());
            if raw.is_null() {
                return Err(error());
            }
            let stream = Stream(raw);
            if sys::SDL_BindAudioStream(self.id, raw) { Ok(stream) } else { Err(error()) }
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        unsafe { sys::SDL_CloseAudioDevice(self.id) }
    }
}

struct Stream(*mut sys::SDL_AudioStream);

impl Stream {
    fn put<T: Copy>(&self, samples: &[T]) -> Result<(), String> {
        let size = std::mem::size_of_val(samples) as c_int;
        if unsafe { sys::SDL_PutAudioStreamData(self.0, samples.as_ptr().cast(), size) } { Ok(()) } else { Err(error()) }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { sys::SDL_DestroyAudioStream(self.0) }
    }
}

/// Stereo sound that is made as it plays, at `audio::DEVICE_RATE`
pub struct Queue {
    // In this order: a stream goes before its device.
    stream: Stream,
    _speaker: Speaker,
    /// Only used while SDL's lock of the stream is held
    filler: Box<UnsafeCell<Filler>>,
}

/// On SDL's thread, with its lock: so many bytes more are needed right now.
unsafe extern "C" fn fill(filler: *mut c_void, stream: *mut sys::SDL_AudioStream, needed: c_int, _: c_int) {
    let filler = &mut *filler.cast::<Filler>();
    if needed <= 0 || !filler.on || !filler.has_heard() {
        return;
    }
    let mut out = Vec::new();
    filler.fill((needed as usize).div_ceil(8), &mut out);
    sys::SDL_PutAudioStreamData(stream, out.as_ptr().cast(), std::mem::size_of_val(&out[..]) as c_int);
}

impl Queue {
    pub fn open(sdl: &Sdl) -> Result<Queue, String> {
        let speaker = Speaker::open(sdl)?;
        let queue = Queue { stream: speaker.stream(spec(sys::SDL_AUDIO_F32, 2, crate::audio::DEVICE_RATE))?, _speaker: speaker, filler: Default::default() };
        // The stream goes before the filler.
        if unsafe { sys::SDL_SetAudioStreamGetCallback(queue.stream.0, Some(fill), queue.filler.get().cast()) } { Ok(queue) } else { Err(error()) }
    }

    /// `what` is not to call this again. No sound is taken meanwhile.
    pub fn with_filler<T>(&self, what: impl FnOnce(&mut Filler) -> T) -> T {
        unsafe {
            sys::SDL_LockAudioStream(self.stream.0);
            // SAFETY: whoever else uses it needs the lock for that.
            let result = what(&mut *self.filler.get());
            sys::SDL_UnlockAudioStream(self.stream.0);
            result
        }
    }

    pub fn put(&self, samples: &[f32]) -> Result<(), String> {
        self.stream.put(samples)
    }

    pub fn clear(&self) {
        unsafe { sys::SDL_ClearAudioStream(self.stream.0) };
    }

    /// In frames
    pub fn queued(&self) -> usize {
        unsafe { sys::SDL_GetAudioStreamQueued(self.stream.0) }.max(0) as usize / 8
    }
}

/// Short sounds, of which a few can overlap
pub struct Effects {
    streams: Vec<Stream>,
    next: std::cell::Cell<usize>,
    _speaker: Speaker,
}

impl Effects {
    pub fn open(sdl: &Sdl, rate: u32) -> Result<Effects, String> {
        let speaker = Speaker::open(sdl)?;
        let streams: Vec<Stream> = (0..6).map(|_| speaker.stream(spec(sys::SDL_AUDIO_F32, 1, rate as c_int))).collect::<Result<_, _>>()?;
        Ok(Effects { streams, next: Default::default(), _speaker: speaker })
    }

    /// Ends those that are still heard.
    pub fn stop(&self) {
        for stream in &self.streams {
            unsafe { sys::SDL_ClearAudioStream(stream.0) };
        }
    }

    pub fn play(&self, mono: &[f32], volume: f32) {
        if volume <= 0.0 {
            return;
        }
        let stream = &self.streams[self.next.get()];
        self.next.set((self.next.get() + 1) % self.streams.len());
        unsafe { sys::SDL_ClearAudioStream(stream.0) };
        unsafe { sys::SDL_SetAudioStreamGain(stream.0, volume) };
        let _ = stream.put(mono);
        unsafe { sys::SDL_FlushAudioStream(stream.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The numbers must be SDL's.
    #[test]
    fn names() {
        for (button, name) in [(Button::South, "a"), (Button::North, "y"), (Button::Start, "start"), (Button::LeftPaddle2, "paddle4"), (Button::Misc6, "misc6")] {
            assert_eq!((button.string().as_str(), Button::from_string(name)), (name, Some(button)));
        }
        assert_eq!((Axis::TriggerRight.string().as_str(), Axis::from_string("leftx")), ("righttrigger", Some(Axis::LeftX)));
        assert_eq!((Button::from_string("nonsense"), Axis::from_string("")), (None, None));
        assert_eq!((Button::ALL.len() as c_int, Axis::ALL.len() as c_int), (sys::SDL_GamepadButton::COUNT.0, sys::SDL_GamepadAxis::COUNT.0));
    }

    #[test]
    fn built_in() {
        let root = std::env::temp_dir().join(format!("rfe-sys-{}", std::process::id()));
        for (port, is) in [("3-1", "fixed"), ("5-1", "removable")] {
            let device = root.join("devices/usb").join(port);
            std::fs::create_dir_all(device.join("if/hid")).unwrap();
            std::fs::create_dir_all(root.join("devices/usb/removable-not")).unwrap();
            std::fs::write(device.join("removable"), format!("{is}\n")).unwrap();
            for (class, name) in [("class/hidraw", format!("hidraw{}", &port[..1])), ("class/input", format!("event{}", &port[..1])), ("bus/usb/devices", port.to_string())] {
                std::fs::create_dir_all(root.join(class)).unwrap();
                std::os::unix::fs::symlink(if class.starts_with("bus") { device.clone() } else { device.join("if/hid") }, root.join(class).join(name)).unwrap();
            }
        }
        for (path, is) in [("/dev/hidraw3", true), ("/dev/input/event3", true), ("3-1:1.2", true), ("/dev/hidraw5", false), ("/dev/input/event5", false), ("5-1:1.0", false), ("", false), ("/dev/input/event9", false)] {
            assert_eq!(is_fixed(path, &root), is, "{path}");
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}

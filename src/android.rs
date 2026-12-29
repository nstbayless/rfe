//! The Android app. SDL's Java activity (android/) loads rfe as a library and calls `SDL_main`; SDL
//! has the window, OpenGL ES, gamepads and sound. What qt.cpp is on the desktop is here, for big
//! picture mode, the only one there is on Android: its menus are drawn by `menu` as on the desktop,
//! and only shown here. The desktop window's parts do nothing.
//!
//! A process has one game, as everywhere (main.rs): `start_game` has another activity show it, in a
//! process of its own; and processes that only help rfe (`program`
//! in cores.rs) run librfe_helper.so, a little program that loads this library.
use crate::qt::ZqEvents;
use sdl3_sys::everything as sys;
use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::{c_char, c_int, c_void, CStr, CString, OsString};
use std::os::unix::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::ExitCode;
use std::os::android::net::SocketAddrExt;
use std::os::fd::AsRawFd;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};

extern "C" {
    /// SDL's own, renamed by .cargo/config.toml as only what Rust defines is exported.
    fn rfe_sdl_JNI_OnLoad(vm: *mut c_void, reserved: *mut c_void) -> c_int;
    fn __android_log_write(priority: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

/// Registers SDL's Java methods.
#[no_mangle]
pub extern "C" fn JNI_OnLoad(vm: *mut c_void, reserved: *mut c_void) -> c_int {
    unsafe { rfe_sdl_JNI_OnLoad(vm, reserved) }
}

fn arguments(argc: c_int, argv: *mut *mut c_char) -> Vec<OsString> {
    // SAFETY: argc strings, as C has them
    let one = |i: usize| unsafe { argv.add(i).read().as_ref().map(|a| CStr::from_ptr(a).to_bytes().to_vec()) };
    (0..argc.max(0) as usize).filter_map(one).map(OsString::from_vec).collect()
}

/// The activity's: what it was started with is in `argv`, after the program's name.
#[no_mangle]
pub extern "C" fn SDL_main(argc: c_int, argv: *mut *mut c_char) -> c_int {
    to_log();
    prepare();
    let mut args = arguments(argc, argv);
    if args.len() < 2 {
        args.truncate(1);
        args.push("--big-picture".into());
    }
    eprintln!("rfe: started with {:?}", &args[1..]);
    // A game rests while it is not in view. The main screen goes on: it may have a lobby, or a game in front of it. SDL
    // wants to know before it is asked for anything.
    let rests = if std::env::var_os(crate::cover::LINE).is_some() { c"1" } else { c"0" };
    unsafe { sys::SDL_SetHint(sys::SDL_HINT_ANDROID_BLOCK_ON_PAUSE, rests.as_ptr()) };
    exit_code(crate::start(args))
}

/// A helper process's, which librfe_helper.so starts: as rfe's on the desktop.
#[no_mangle]
pub extern "C" fn rfe_helper_main(argc: c_int, argv: *mut *mut c_char) -> c_int {
    prepare();
    exit_code(crate::start(arguments(argc, argv)))
}

fn exit_code(code: ExitCode) -> c_int {
    if code == ExitCode::SUCCESS { 0 } else { 1 }
}

/// What the desktop has and Android has not.
fn prepare() {
    // OpenSSL is rfe's own, and knows nothing of Android's certificates: these are where they are, in
    // the form it reads.
    if std::env::var_os("SSL_CERT_DIR").is_none() {
        std::env::set_var("SSL_CERT_DIR", "/apex/com.android.conscrypt/cacerts:/system/etc/security/cacerts");
    }
}

/// What rfe says goes to Android's log: for the activity, which has no terminal.
fn to_log() {
    let mut fds = [0; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return;
    }
    unsafe {
        libc::dup2(fds[1], 1);
        libc::dup2(fds[1], 2);
        libc::close(fds[1]);
    }
    let from = fds[0];
    std::thread::spawn(move || {
        use std::io::BufRead;
        let file = unsafe { <std::fs::File as std::os::fd::FromRawFd>::from_raw_fd(from) };
        for line in std::io::BufReader::new(file).split(b'\n').map_while(Result::ok) {
            let line = CString::new(line.into_iter().filter(|&b| b != 0).collect::<Vec<_>>()).unwrap_or_default();
            // 4: info
            unsafe { __android_log_write(4, c"rfe".as_ptr(), line.as_ptr()) };
        }
    });
}

/// The activity sets this to where Android put the app's libraries, which is the only place an app
/// may run programs from.
const LIBRARIES: &str = "RFE_NATIVE_LIBRARIES";

pub fn helper_program() -> std::io::Result<PathBuf> {
    let folder = std::env::var_os(LIBRARIES).ok_or_else(|| std::io::Error::other(format!("{LIBRARIES} is not set")))?;
    Ok(PathBuf::from(folder).join("librfe_helper.so"))
}

// The main screen and a game, as cover.rs has them on the desktop: Rfe is the main screen's activity and stays, and RfeB, in
// a process of its own, is put on top of it for each game. Processes of an app cannot inherit files from each other here, so
// the game connects to a socket whose name it is told, and is sent them there.

/// The process of a game
pub struct Game(i32);

/// That of the game before. Android would use it for the next one, too, and it ends any moment.
static BEFORE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

impl Game {
    pub fn id(&self) -> u32 {
        self.0 as u32
    }

    /// Some: it is gone.
    pub fn try_wait(&mut self) -> std::io::Result<Option<()>> {
        Ok((unsafe { libc::kill(self.0, 0) } != 0).then_some(()))
    }

    pub fn kill(&mut self) -> std::io::Result<()> {
        unsafe { libc::kill(self.0, libc::SIGKILL) };
        Ok(())
    }
}

/// How long a game's process may take to come
const COMING: Duration = Duration::from_secs(20);

fn pump() {
    with(|w| w.pump());
}

/// Has Android start a game with the arguments and variables of `command`; `line` is the variable for the socket's name.
pub fn start_game(command: std::process::Command, line: &str, files: &[i32]) -> std::io::Result<(UnixStream, Game)> {
    let before = BEFORE.swap(0, Relaxed);
    let since = Instant::now();
    while before > 1 && unsafe { libc::kill(before, 0) } == 0 {
        if since.elapsed() > Duration::from_secs(4) {
            unsafe { libc::kill(before, libc::SIGKILL) };
        }
        pump();
        std::thread::sleep(Duration::from_millis(10));
    }
    let name = format!("rfe-{}-{:x}", std::process::id(), crate::netplay::link::random());
    let listener = UnixListener::bind_addr(&SocketAddr::from_abstract_name(&name)?)?;
    listener.set_nonblocking(true)?;
    let text = |s: &std::ffi::OsStr| s.to_string_lossy().into_owned();
    let arguments: Vec<String> = command.get_args().map(text).collect();
    let mut set: Vec<String> = command.get_envs().filter_map(|(name, value)| Some(format!("{}={}", text(name), text(value?)))).collect();
    set.push(format!("{line}={name}"));
    call_activity("play", &[&arguments, &set]).map_err(std::io::Error::other)?;
    let since = Instant::now();
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                let Some(pid) = peer(&stream) else { continue };
                stream.set_nonblocking(false)?;
                send_files(&stream, files)?;
                BEFORE.store(pid, Relaxed);
                return Ok((stream, Game(pid)));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock && since.elapsed() < COMING => {
                // Android waits for this one to let go of its window.
                pump();
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(e),
        }
    }
}

/// The process at the other end, if it is of this app: anybody can connect to a name.
fn peer(stream: &UnixStream) -> Option<i32> {
    let mut who: libc::ucred = unsafe { std::mem::zeroed() };
    let mut size = std::mem::size_of_val(&who) as libc::socklen_t;
    let got = unsafe { libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut who).cast(), &mut size) };
    (got == 0 && who.uid == unsafe { libc::getuid() } && who.pid > 1).then_some(who.pid)
}

/// The most files that go to a game: one for each device, and the socket for all
const MOST_FILES: usize = 64;

/// Space for a message's files, aligned as it has to be
#[repr(C, align(16))]
struct Control([u8; 512]);

/// The files, and what they are called here
fn send_files(stream: &UnixStream, files: &[i32]) -> std::io::Result<()> {
    if files.len() > MOST_FILES {
        return Err(std::io::Error::other("too many files"));
    }
    let mut names = vec![files.len() as u8];
    files.iter().for_each(|f| names.extend(f.to_le_bytes()));
    names.resize(1 + 4 * MOST_FILES, 0);
    let mut part = libc::iovec { iov_base: names.as_mut_ptr().cast(), iov_len: names.len() };
    let mut control = Control([0; 512]);
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    (message.msg_iov, message.msg_iovlen) = (&mut part, 1);
    if !files.is_empty() {
        let size = std::mem::size_of_val(files) as u32;
        // SAFETY: there is space for MOST_FILES of them.
        unsafe {
            message.msg_control = control.0.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE(size) as _;
            let head = libc::CMSG_FIRSTHDR(&message);
            ((*head).cmsg_level, (*head).cmsg_type, (*head).cmsg_len) = (libc::SOL_SOCKET, libc::SCM_RIGHTS, libc::CMSG_LEN(size) as _);
            std::ptr::copy_nonoverlapping(files.as_ptr().cast::<u8>(), libc::CMSG_DATA(head), size as usize);
        }
    }
    let sent = unsafe { libc::sendmsg(stream.as_raw_fd(), &message, libc::MSG_NOSIGNAL) };
    if sent == names.len() as isize { Ok(()) } else { Err(std::io::Error::last_os_error()) }
}

/// What `send_files` sent: each file's number there and here
fn receive_files(stream: &UnixStream) -> std::io::Result<Vec<(i64, i32)>> {
    let mut names = [0u8; 1 + 4 * MOST_FILES];
    let mut part = libc::iovec { iov_base: names.as_mut_ptr().cast(), iov_len: names.len() };
    let mut control = Control([0; 512]);
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    (message.msg_iov, message.msg_iovlen) = (&mut part, 1);
    (message.msg_control, message.msg_controllen) = (control.0.as_mut_ptr().cast(), control.0.len() as _);
    let got = unsafe { libc::recvmsg(stream.as_raw_fd(), &mut message, libc::MSG_CMSG_CLOEXEC | libc::MSG_WAITALL) };
    if got != names.len() as isize {
        return Err(if got < 0 { std::io::Error::last_os_error() } else { std::io::Error::other("cut short") });
    }
    let mut files = Vec::new();
    // SAFETY: the kernel has filled it in.
    unsafe {
        let head = libc::CMSG_FIRSTHDR(&message);
        if !head.is_null() && (*head).cmsg_type == libc::SCM_RIGHTS {
            let count = ((*head).cmsg_len as usize - libc::CMSG_LEN(0) as usize) / 4;
            files.extend((0..count).map(|i| libc::CMSG_DATA(head).cast::<i32>().add(i).read_unaligned()));
        }
    }
    let there = names[1..].chunks_exact(4).take(names[0] as usize).map(|n| i32::from_le_bytes(n.try_into().expect("they are 4")) as i64);
    if files.len() != names[0] as usize { Err(std::io::Error::other("files are missing")) } else { Ok(there.zip(files).collect()) }
}

/// The game's side: connects to the main screen and takes the files, for netplay (`START`), which have other numbers here.
pub fn answer_menu(name: &str) -> std::io::Result<UnixStream> {
    use crate::netplay::play::START;
    let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(name)?)?;
    peer(&stream).ok_or_else(|| std::io::Error::other("it is not this app"))?;
    stream.set_read_timeout(Some(COMING))?;
    let files = receive_files(&stream)?;
    stream.set_read_timeout(None)?;
    if let Some(file) = std::env::var_os(START).filter(|f| !f.is_empty() && !files.is_empty()) {
        let mut start: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?).map_err(std::io::Error::other)?;
        let number = |v: &mut serde_json::Value| {
            if let Some((_, here)) = v["file"].as_i64().and_then(|n| files.iter().find(|f| f.0 == n)) {
                v["file"] = (*here).into();
            }
        };
        number(&mut start["link"]);
        start["link"]["peers"].as_array_mut().into_iter().flatten().for_each(number);
        std::fs::write(&file, start.to_string())?;
    }
    Ok(stream)
}

/// Waits until the activity is in view again, after a game was in front of it.
pub fn wait_for_view() {
    let since = Instant::now();
    // It may not have heard yet that it was not.
    pump();
    while with(|w| w.away) && since.elapsed() < Duration::from_secs(10) {
        pump();
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Calls a method of the activity that takes arrays of strings and returns nothing.
fn call_activity(method: &str, arrays: &[&[String]]) -> Result<(), String> {
    use jni::objects::{JObject, JValue};
    let failed = |e: jni::errors::Error| format!("{method}: {e}");
    let mut env = unsafe { jni::JNIEnv::from_raw(sys::SDL_GetAndroidJNIEnv().cast()) }.map_err(failed)?;
    let activity = unsafe { JObject::from_raw(sys::SDL_GetAndroidActivity().cast()) };
    let mut values = Vec::new();
    for strings in arrays {
        let array = env.new_object_array(strings.len() as i32, "java/lang/String", JObject::null()).map_err(failed)?;
        for (i, s) in strings.iter().enumerate() {
            let s = env.new_string(s).map_err(failed)?;
            env.set_object_array_element(&array, i as i32, &s).map_err(failed)?;
        }
        values.push(JObject::from(array));
    }
    let signature = format!("({})V", "[Ljava/lang/String;".repeat(arrays.len()));
    let args: Vec<JValue> = values.iter().map(JValue::Object).collect();
    let result = env.call_method(&activity, method, signature, &args).map(drop).map_err(failed);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(activity);
    result
}

/// Asks Near.java, from any thread.
pub fn ask_near(what: &[&str]) -> Result<String, String> {
    use jni::objects::{JObject, JString, JValue};
    let failed = |e: jni::errors::Error| format!("near: {e}");
    let mut env = unsafe { jni::JNIEnv::from_raw(sys::SDL_GetAndroidJNIEnv().cast()) }.map_err(failed)?;
    let activity = unsafe { JObject::from_raw(sys::SDL_GetAndroidActivity().cast()) };
    let result = env.with_local_frame(16, |env| {
        let array = env.new_object_array(what.len() as i32, "java/lang/String", JObject::null())?;
        for (i, s) in what.iter().enumerate() {
            let s = env.new_string(s)?;
            env.set_object_array_element(&array, i as i32, &s)?;
        }
        let answer = env.call_method(&activity, "near", "([Ljava/lang/String;)Ljava/lang/String;", &[JValue::Object(&array)])?.l()?;
        let answer = JString::from(answer);
        let text: String = env.get_string(&answer)?.into();
        Ok(text)
    }).map_err(failed);
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
    let _ = env.delete_local_ref(activity);
    result
}

// What follows is qt.cpp's part, as far as big picture mode uses it.

/// What `rfq_menu_input` hands on, as qt.cpp numbers it
#[derive(Clone, Copy)]
enum MenuInput {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Hover,
    Click,
    Type,
    Erase,
    Release,
}

/// Qt's number for a key, which rfe keeps in its layouts (input.rs: KEYS). 0: none
fn qt_key(key: sys::SDL_Keycode) -> i32 {
    const SPECIAL: i32 = 0x0100_0000;
    match key {
        sys::SDLK_ESCAPE => SPECIAL,
        sys::SDLK_TAB => SPECIAL + 1,
        sys::SDLK_BACKSPACE => SPECIAL + 3,
        sys::SDLK_RETURN => SPECIAL + 4,
        sys::SDLK_KP_ENTER => SPECIAL + 5,
        sys::SDLK_LEFT => SPECIAL + 0x12,
        sys::SDLK_UP => SPECIAL + 0x13,
        sys::SDLK_RIGHT => SPECIAL + 0x14,
        sys::SDLK_DOWN => SPECIAL + 0x15,
        sys::SDLK_LSHIFT => SPECIAL + 0x20,
        sys::SDLK_RSHIFT => crate::input::RIGHT_SHIFT,
        sys::SDLK_LCTRL | sys::SDLK_RCTRL => SPECIAL + 0x21,
        sys::SDLK_LALT | sys::SDLK_RALT => SPECIAL + 0x23,
        // Letters are capitals there, and the rest of ASCII as it is.
        k if (0x21..0x7f).contains(&k.0) => (k.0 as u8).to_ascii_uppercase() as i32,
        sys::SDLK_SPACE => 0x20,
        _ => 0,
    }
}

/// Pages of the pause menu, as in qt.cpp
const PAGE_MAIN: c_int = 1;

/// What is drawn with, for the menus
struct Painter {
    gl: glow::Context,
    program: glow::Program,
    texture: glow::Texture,
    size: (u32, u32),
}

struct Window {
    window: *mut sys::SDL_Window,
    /// For the menus. The game's are its own, as qt.cpp's are, so that neither disturbs the other.
    menu: sys::SDL_GLContext,
    painter: Option<Painter>,
    /// While a game is open, its context, and the core's if it has one
    view: Option<(sys::SDL_GLContext, Option<sys::SDL_GLContext>)>,
    input: VecDeque<(MenuInput, c_int, c_int)>,
    held: c_int,
    events: ZqEvents,
    /// A menu is shown (and gets what is touched or pressed), not the game.
    in_menu: bool,
    /// Fingers on the screen, the first first
    fingers: Vec<sys::SDL_FingerID>,
    /// The keyboard player's keys, as Qt numbers them: each with its target, and whether it is down
    keys: Vec<(i32, i32, bool)>,
    /// A key that is pressed is only to be told of, in `events.captured`.
    capturing: bool,
    /// The keyboard player's keys are followed without a game.
    watching: bool,
    /// Another activity is in front, so that there is nothing to draw on.
    away: bool,
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

fn with<T: Default>(f: impl FnOnce(&mut Window) -> T) -> T {
    WINDOW.with_borrow_mut(|w| w.as_mut().map(f).unwrap_or_default())
}

fn no_events() -> ZqEvents {
    ZqEvents {
        keys: 0, mouse_x: 0, mouse_y: 0, moved_x: 0, moved_y: 0, mouse_inside: false, mouse_left: false, mouse_right: false, quit: false, retime: false,
        reset: false, paused: false, gamepads: false, captured: 0, page: 0, open: std::ptr::null(), add_folder: std::ptr::null(),
        remove_folder: std::ptr::null(), add_server: false, netplay: false, cache: -1.0, game_action: 0, game: std::ptr::null(), reserve: -1.0, small: -1.0,
        scan_at_start: -1, rescan: false,
    }
}

fn sdl_error() -> String {
    unsafe { CStr::from_ptr(sys::SDL_GetError()) }.to_string_lossy().into_owned()
}

/// OpenGL ES of this version, for the contexts made from now on
fn want_es(major: c_int, minor: c_int) {
    unsafe {
        sys::SDL_GL_SetAttribute(sys::SDL_GL_CONTEXT_PROFILE_MASK, sys::SDL_GL_CONTEXT_PROFILE_ES.0 as c_int);
        sys::SDL_GL_SetAttribute(sys::SDL_GL_CONTEXT_MAJOR_VERSION, major);
        sys::SDL_GL_SetAttribute(sys::SDL_GL_CONTEXT_MINOR_VERSION, minor);
    }
}

const VERTEX: &str = "#version 300 es
out vec2 at;
void main() {
    vec2 p = vec2[4](vec2(-1.0, -1.0), vec2(1.0, -1.0), vec2(-1.0, 1.0), vec2(1.0, 1.0))[gl_VertexID];
    at = vec2(p.x + 1.0, 1.0 - p.y) * 0.5;
    gl_Position = vec4(p, 0.0, 1.0);
}";
const FRAGMENT: &str = "#version 300 es
precision mediump float;
in vec2 at;
uniform sampler2D picture;
out vec4 colour;
void main() { colour = vec4(texture(picture, at).rgb, 1.0); }";

impl Painter {
    fn new() -> Result<Painter, String> {
        use glow::HasContext;
        let gl = unsafe { glow::Context::from_loader_function_cstr(|name| proc_address(name.as_ptr()).cast_mut()) };
        unsafe {
            let program = gl.create_program()?;
            for (kind, source) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, FRAGMENT)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, source);
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(gl.get_shader_info_log(shader));
                }
                gl.attach_shader(program, shader);
            }
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(gl.get_program_info_log(program));
            }
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (what, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, what, value as i32);
            }
            Ok(Painter { gl, program, texture, size: (0, 0) })
        }
    }

    /// Fills the window with the picture.
    fn show(&mut self, rgba: &[u8], (width, height): (u32, u32), window: (u32, u32)) {
        use glow::HasContext;
        let gl = &self.gl;
        unsafe {
            gl.viewport(0, 0, window.0 as i32, window.1 as i32);
            gl.disable(glow::BLEND);
            gl.disable(glow::SCISSOR_TEST);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            let pixels = glow::PixelUnpackData::Slice(Some(rgba));
            if self.size == (width, height) {
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, width as i32, height as i32, glow::RGBA, glow::UNSIGNED_BYTE, pixels);
            } else {
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA8 as i32, width as i32, height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, pixels);
                self.size = (width, height);
            }
            gl.use_program(Some(self.program));
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
        }
    }
}

impl Window {
    fn pixels(&self) -> (u32, u32) {
        let (mut w, mut h) = (1, 1);
        unsafe { sys::SDL_GetWindowSizeInPixels(self.window, &mut w, &mut h) };
        (w.max(1) as u32, h.max(1) as u32)
    }

    /// As qt.cpp's useKey
    fn use_key(&mut self, code: i32, down: bool) {
        self.events.keys = 0;
        for (c, target, is_down) in &mut self.keys {
            if *c == code {
                *is_down = down;
            }
            self.events.keys |= (*is_down as u32) << *target;
        }
    }

    fn release_keys(&mut self) {
        self.keys.iter_mut().for_each(|k| k.2 = false);
        self.events.keys = 0;
    }

    fn key(&mut self, key: sys::SDL_Keycode, down: bool, repeat: bool) {
        let code = qt_key(key);
        if self.capturing {
            if down && !repeat && code != 0 {
                self.events.captured = code;
            }
            return;
        }
        // Android's back button, or a keyboard's Escape: back in a menu, and to the pause menu in a game.
        let back = key == sys::SDLK_AC_BACK || key == sys::SDLK_ESCAPE;
        // A gamepad's Home (RfeActivity): to the pause menu in a game, and nothing in a menu
        if key == sys::SDLK_MENU {
            if down && !repeat && !self.in_menu {
                self.events.page = PAGE_MAIN;
            }
            return;
        }
        if (self.watching || !self.in_menu) && !back {
            if !repeat {
                self.use_key(code, down);
            }
            return;
        }
        let arrow = match key {
            sys::SDLK_UP => Some(MenuInput::Up),
            sys::SDLK_DOWN => Some(MenuInput::Down),
            sys::SDLK_LEFT => Some(MenuInput::Left),
            sys::SDLK_RIGHT => Some(MenuInput::Right),
            _ => None,
        };
        if !down {
            if arrow.is_some_and(|a| a as c_int == self.held) {
                self.held = -1;
            }
            return;
        }
        if repeat {
            return;
        }
        if !self.in_menu {
            self.events.page = PAGE_MAIN;
            return;
        }
        let what = match key {
            _ if back => Some(MenuInput::Back),
            sys::SDLK_RETURN | sys::SDLK_KP_ENTER => Some(MenuInput::Accept),
            sys::SDLK_BACKSPACE => Some(MenuInput::Erase),
            _ => arrow,
        };
        if let Some(what) = what {
            if arrow.is_some() {
                self.held = what as c_int;
            }
            self.input.push_back((what, 0, 0));
        }
    }

    fn finger(&mut self, kind: sys::SDL_EventType, f: &sys::SDL_TouchFingerEvent) {
        let (w, h) = self.pixels();
        let (x, y) = ((f.x * w as f32) as c_int, (f.y * h as f32) as c_int);
        let first = self.fingers.first() == Some(&f.fingerID) || self.fingers.is_empty();
        match kind {
            sys::SDL_EVENT_FINGER_DOWN => {
                self.fingers.push(f.fingerID);
                // Two fingers on a game open the pause menu, for when no button is at hand.
                if self.fingers.len() == 2 && !self.in_menu {
                    self.events.page = PAGE_MAIN;
                }
            }
            sys::SDL_EVENT_FINGER_UP | sys::SDL_EVENT_FINGER_CANCELED => self.fingers.retain(|&i| i != f.fingerID),
            _ => {}
        }
        if !first {
            return;
        }
        if self.in_menu {
            let what = match kind {
                sys::SDL_EVENT_FINGER_DOWN => MenuInput::Click,
                sys::SDL_EVENT_FINGER_UP | sys::SDL_EVENT_FINGER_CANCELED => MenuInput::Release,
                _ => MenuInput::Hover,
            };
            if matches!(what, MenuInput::Click) {
                self.input.push_back((MenuInput::Hover, x, y));
            }
            self.input.push_back((what, x, y));
        } else {
            // As a mouse, for the cores' pointers and light guns, and the touch screens of handhelds
            let e = &mut self.events;
            e.moved_x += x - e.mouse_x;
            e.moved_y += y - e.mouse_y;
            (e.mouse_x, e.mouse_y) = (x, y);
            e.mouse_inside = true;
            e.mouse_left = !matches!(kind, sys::SDL_EVENT_FINGER_UP | sys::SDL_EVENT_FINGER_CANCELED);
        }
    }

    fn event(&mut self, e: &sys::SDL_Event) {
        let kind = sys::SDL_EventType(unsafe { e.r#type });
        match kind {
            sys::SDL_EVENT_QUIT | sys::SDL_EVENT_TERMINATING => self.events.quit = true,
            sys::SDL_EVENT_WILL_ENTER_BACKGROUND | sys::SDL_EVENT_DID_ENTER_BACKGROUND => self.away = true,
            sys::SDL_EVENT_DID_ENTER_FOREGROUND => (self.away, self.events.retime) = (false, true),
            sys::SDL_EVENT_WINDOW_RESIZED | sys::SDL_EVENT_WINDOW_PIXEL_SIZE_CHANGED
            | sys::SDL_EVENT_WINDOW_DISPLAY_CHANGED | sys::SDL_EVENT_WINDOW_EXPOSED => self.events.retime = true,
            sys::SDL_EVENT_KEY_DOWN | sys::SDL_EVENT_KEY_UP => {
                let k = unsafe { e.key };
                self.key(k.key, k.down, k.repeat);
            }
            sys::SDL_EVENT_TEXT_INPUT if self.in_menu => {
                let text = unsafe { CStr::from_ptr(e.text.text) }.to_string_lossy().into_owned();
                self.input.extend(text.chars().map(|c| (MenuInput::Type, c as c_int, 0)));
            }
            sys::SDL_EVENT_FINGER_DOWN | sys::SDL_EVENT_FINGER_UP | sys::SDL_EVENT_FINGER_MOTION | sys::SDL_EVENT_FINGER_CANCELED => {
                let f = unsafe { e.tfinger };
                self.finger(kind, &f);
            }
            _ => {}
        }
    }

    /// Takes what SDL has for the window, and leaves gamepads to sdl.rs.
    fn pump(&mut self) {
        unsafe { sys::SDL_PumpEvents() };
        let ranges = [(0, sys::SDL_EVENT_JOYSTICK_AXIS_MOTION.0 - 1), (sys::SDL_EVENT_FINGER_DOWN.0, u32::MAX)];
        for (first, last) in ranges {
            let mut e = sys::SDL_Event::default();
            while unsafe { sys::SDL_PeepEvents(&mut e, 1, sys::SDL_GETEVENT, first, last) } == 1 {
                self.event(&e);
            }
        }
    }
}

#[no_mangle]
pub extern "C" fn rfq_init(_bios_folder: *const c_char, _game_folder: *const c_char, _big_picture: bool) {
    // SDL has one window there, which stays while a game's activity is in front.
    let again = with(|w| {
        (w.input, w.held, w.events, w.in_menu, w.fingers) = (VecDeque::new(), -1, no_events(), true, Vec::new());
        (w.keys, w.capturing, w.watching) = (Vec::new(), false, false);
        true
    });
    if again {
        return;
    }
    let made = (|| unsafe {
        for (hint, value) in [
            // A finger is not a mouse here: rfq_poll sees to it.
            (sys::SDL_HINT_TOUCH_MOUSE_EVENTS, c"0"),
            (sys::SDL_HINT_MOUSE_TOUCH_EVENTS, c"0"),
            (sys::SDL_HINT_ORIENTATIONS, c"LandscapeLeft LandscapeRight"),
            // Android's back button is a key, not the end.
            (sys::SDL_HINT_ANDROID_TRAP_BACK_BUTTON, c"1"),
        ] {
            sys::SDL_SetHint(hint, value.as_ptr());
        }
        if !sys::SDL_InitSubSystem(sys::SDL_INIT_VIDEO) {
            return Err(sdl_error());
        }
        want_es(3, 0);
        let flags = sys::SDL_WINDOW_OPENGL | sys::SDL_WINDOW_FULLSCREEN | sys::SDL_WINDOW_HIGH_PIXEL_DENSITY;
        let window = sys::SDL_CreateWindow(c"ReallyFriendlyEmulator".as_ptr(), 0, 0, flags);
        if window.is_null() {
            return Err(sdl_error());
        }
        let menu = sys::SDL_GL_CreateContext(window);
        if menu.is_null() {
            return Err(sdl_error());
        }
        sys::SDL_GL_MakeCurrent(window, menu);
        let painter = Painter::new().map_err(|e| eprintln!("rfe: cannot draw the menus: {e}")).ok();
        Ok(Window { window, menu, painter, view: None, input: VecDeque::new(), held: -1, events: no_events(), in_menu: true, fingers: Vec::new(), keys: Vec::new(), capturing: false, watching: false, away: false })
    })();
    match made {
        Ok(window) => WINDOW.with_borrow_mut(|w| *w = Some(window)),
        Err(e) => {
            eprintln!("rfe: cannot open the window: {e}");
            std::process::exit(1);
        }
    }
}

#[no_mangle]
pub extern "C" fn rfq_menu_size(width: *mut u32, height: *mut u32) {
    let (w, h) = with(|w| w.pixels());
    unsafe { (*width, *height) = (w.max(1), h.max(1)) };
}

#[no_mangle]
pub extern "C" fn rfq_menu_show(rgba: *const u8, width: u32, height: u32) {
    with(|w| {
        if !w.in_menu {
            w.input.clear();
            w.held = -1;
            w.in_menu = true;
            w.release_keys();
        }
        if w.away {
            return;
        }
        let pixels = w.pixels();
        unsafe { sys::SDL_GL_MakeCurrent(w.window, w.menu) };
        if let Some(painter) = &mut w.painter {
            painter.show(unsafe { std::slice::from_raw_parts(rgba, width as usize * height as usize * 4) }, (width, height), pixels);
        }
        unsafe { sys::SDL_GL_SwapWindow(w.window) };
    })
}

#[no_mangle]
pub extern "C" fn rfq_menu_held() -> c_int {
    WINDOW.with_borrow(|w| w.as_ref().map_or(-1, |w| w.held))
}

#[no_mangle]
pub extern "C" fn rfq_menu_alt() -> bool {
    false
}

#[no_mangle]
pub extern "C" fn rfq_menu_input(what: *mut c_int, x: *mut c_int, y: *mut c_int) -> bool {
    with(|w| {
        let Some((kind, at_x, at_y)) = w.input.pop_front() else { return false };
        unsafe { (*what, *x, *y) = (kind as c_int, at_x, at_y) };
        true
    })
}

#[no_mangle]
pub extern "C" fn rfq_menu_close(_title: *const c_char) {
    with(|w| {
        w.release_keys();
        w.in_menu = false;
        w.input.clear();
        w.held = -1;
    })
}

/// api: 0 compatible, 1 core profile, 2 ES; only ES is there.
#[no_mangle]
pub extern "C" fn rfq_view_open(_title: *const c_char, _aspect: f32, api: c_int, major: c_int, minor: c_int, debug: bool, for_core: bool) -> bool {
    with(|w| unsafe {
        let (major, minor) = if api == 2 { (major, minor) } else { (3, 0) };
        want_es(major, minor);
        sys::SDL_GL_SetAttribute(sys::SDL_GL_CONTEXT_FLAGS, if debug { sys::SDL_GL_CONTEXT_DEBUG_FLAG.0 as c_int } else { 0 });
        sys::SDL_GL_SetAttribute(sys::SDL_GL_SHARE_WITH_CURRENT_CONTEXT, 0);
        let core = if for_core {
            let core = sys::SDL_GL_CreateContext(w.window);
            if core.is_null() {
                eprintln!("rfe: OpenGL ES {major}.{minor}: {}", sdl_error());
                return false;
            }
            // The game's context shares the core's textures.
            sys::SDL_GL_SetAttribute(sys::SDL_GL_SHARE_WITH_CURRENT_CONTEXT, 1);
            Some(core)
        } else {
            None
        };
        let view = sys::SDL_GL_CreateContext(w.window);
        sys::SDL_GL_SetAttribute(sys::SDL_GL_SHARE_WITH_CURRENT_CONTEXT, 0);
        if view.is_null() {
            eprintln!("rfe: OpenGL ES {major}.{minor}: {}", sdl_error());
            core.inspect(|&c| _ = sys::SDL_GL_DestroyContext(c));
            return false;
        }
        w.view = Some((view, core));
        w.in_menu = false;
        true
    })
}

#[no_mangle]
pub extern "C" fn rfq_view_close() {
    with(|w| unsafe {
        let Some((view, core)) = w.view.take() else { return };
        sys::SDL_GL_MakeCurrent(w.window, w.menu);
        sys::SDL_GL_DestroyContext(view);
        if let Some(core) = core {
            sys::SDL_GL_DestroyContext(core);
        }
        w.in_menu = true;
    })
}

#[no_mangle]
pub extern "C" fn rfq_make_current(core: bool) -> bool {
    with(|w| {
        let Some((view, core_context)) = w.view else { return false };
        let context = if core { core_context.unwrap_or(view) } else { view };
        unsafe { sys::SDL_GL_GetCurrentContext() == context || sys::SDL_GL_MakeCurrent(w.window, context) }
    })
}

#[no_mangle]
pub extern "C" fn rfq_swap() {
    with(|w| _ = unsafe { sys::SDL_GL_SwapWindow(w.window) })
}

#[no_mangle]
pub extern "C" fn rfq_size(width: *mut u32, height: *mut u32) {
    rfq_menu_size(width, height)
}

#[no_mangle]
pub extern "C" fn rfq_display_hz() -> f64 {
    with(|w| unsafe {
        let mode = sys::SDL_GetCurrentDisplayMode(sys::SDL_GetDisplayForWindow(w.window));
        mode.as_ref().map_or(0.0, |m| m.refresh_rate as f64)
    })
}

#[no_mangle]
pub extern "C" fn rfq_proc_address(name: *const c_char) -> *const c_void {
    proc_address(name)
}

fn proc_address(name: *const c_char) -> *const c_void {
    unsafe { sys::SDL_GL_GetProcAddress(name) }.map_or(std::ptr::null(), |f| f as *const c_void)
}

#[no_mangle]
pub extern "C" fn rfq_swap_interval(interval: c_int) {
    unsafe { sys::SDL_GL_SetSwapInterval(interval) };
}

#[no_mangle]
pub extern "C" fn rfq_poll(out: *mut ZqEvents) {
    let events = with(|w| {
        w.pump();
        let e = w.events;
        let keep = &mut w.events;
        (keep.moved_x, keep.moved_y) = (0, 0);
        (keep.quit, keep.retime, keep.reset, keep.gamepads, keep.page, keep.captured) = (false, false, false, false, 0, 0);
        if !keep.mouse_left {
            keep.mouse_inside = false;
        }
        Some(e)
    });
    unsafe { out.write(events.unwrap_or_else(no_events)) };
}

// The desktop window's, which big picture mode does not use, or has nothing to do on Android

#[no_mangle]
pub extern "C" fn rfq_warn(text: *const c_char) {
    eprintln!("rfe: {}", unsafe { CStr::from_ptr(text) }.to_string_lossy());
}

#[no_mangle]
pub extern "C" fn rfq_capture_key(on: bool) {
    with(|w| (w.capturing, w.events.captured) = (on, 0))
}

#[no_mangle]
pub extern "C" fn rfq_watch_keys(on: bool) {
    with(|w| {
        if on || w.watching {
            w.release_keys();
        }
        w.watching = on;
    })
}

#[no_mangle]
pub extern "C" fn rfq_set_keys(codes: *const i32, targets: *const i32, n: c_int) {
    let n = n.max(0) as usize;
    // SAFETY: n of each
    let (codes, targets) = unsafe { (std::slice::from_raw_parts(codes, n), std::slice::from_raw_parts(targets, n)) };
    with(|w| {
        w.keys = codes.iter().zip(targets).map(|(&c, &t)| (c, t, false)).collect();
        w.events.keys = 0;
    })
}

#[no_mangle]
pub extern "C" fn rfq_key_name(_code: i32) -> *const c_char {
    c"".as_ptr()
}

#[no_mangle]
pub extern "C" fn rfq_answer() -> c_int {
    -1
}

#[no_mangle]
pub extern "C" fn rfq_selected() -> c_int {
    0
}

#[no_mangle]
pub extern "C" fn rfq_ask_text(_title: *const c_char, _note: *const c_char, _typed: *const c_char) -> *const c_char {
    std::ptr::null()
}

#[no_mangle]
pub extern "C" fn rfq_pads_input(_what: *mut c_int, _row: *mut c_int, _value: *mut c_int) -> bool {
    false
}

macro_rules! nothing {
    ($($name:ident($($arg:ty),*);)*) => {
        $(
            #[no_mangle]
            pub extern "C" fn $name($(_: $arg),*) {}
        )*
    };
}

nothing! {
    rfq_select(c_int);
    rfq_turns(bool);
    rfq_checks(*const c_char, bool, *const c_char);
    rfq_places(*const c_char);
    rfq_check(c_int, bool);
    rfq_about(c_int, *const c_char, bool);
    rfq_integrations(bool);
    rfq_open_settings();
    rfq_edits(bool);
    rfq_waiting(*const c_char);
    rfq_glyph_font(*const u8, c_int);
    rfq_pads_show(*const c_char, *const c_char, bool);
    rfq_pads_rows(c_int);
    rfq_pads_row(c_int, *const c_char, *const c_char, *const u8, c_int, *const c_char, c_int, *const c_char, c_int, *const c_char, c_int, *const c_char);
    rfq_pads_taps(*const c_char, c_int);
    rfq_pads_light(c_int);
    rfq_pads_others(*const c_char, *const c_char, bool);
    rfq_text(*const c_char, *const c_char);
    rfq_hold_back();
    rfq_reveal();
    rfq_hide();
    rfq_item_picture(c_int, *const c_char);
    rfq_set_pause_on_blur(bool);
    rfq_library_show(*const c_char);
    rfq_library_begin();
    rfq_library_add(c_int, *const c_char, *const c_char, *const c_char, *const c_char, *const c_char, *const c_char, c_int, c_int);
    rfq_library_end();
    rfq_library_say(*const c_char, *const c_char);
    rfq_set_folders(*const c_char);
    rfq_set_cache(f64, f64, f64, bool);
    rfq_set_cached(*const f64, c_int);
    rfq_set_place_icon(c_int, c_int, *const u8);
    rfq_ask(*const c_char, *const c_char, *const c_char, *const c_char, c_int, *const *const c_char, *const *const c_char, *const *const c_char, *const c_char);
    rfq_open_file(*const c_char);
    rfq_open_bios_folder();
    rfq_mono(bool);
    rfq_rename(*const c_char);
    rfq_offer(*const c_char);
    rfq_progress(*const c_char, f64);
}

// The second screen: the AYN Thor's lower one, or any other that Android has for presentations.
// RfeActivity.java shows a SurfaceView there and passes its surface here; the game's thread draws on
// it with the window's OpenGL context (video.rs: `split`).

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_fromSurface(env: *mut jni::sys::JNIEnv, surface: jni::sys::jobject) -> *mut c_void;
    fn ANativeWindow_acquire(window: *mut c_void);
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_setBuffersGeometry(window: *mut c_void, width: i32, height: i32, format: i32) -> i32;
}

type EglDisplay = *mut c_void;
type EglSurface = *mut c_void;
type EglContext = *mut c_void;
const EGL_NO_SURFACE: EglSurface = std::ptr::null_mut();
const EGL_DRAW: i32 = 0x3059;
const EGL_READ: i32 = 0x305A;
const EGL_WIDTH: i32 = 0x3057;
const EGL_HEIGHT: i32 = 0x3056;
const EGL_NATIVE_VISUAL_ID: i32 = 0x302E;

#[link(name = "EGL")]
extern "C" {
    fn eglGetCurrentDisplay() -> EglDisplay;
    fn eglGetCurrentContext() -> EglContext;
    fn eglGetCurrentSurface(which: i32) -> EglSurface;
    fn eglCreateWindowSurface(display: EglDisplay, config: *mut c_void, window: *mut c_void, attributes: *const i32) -> EglSurface;
    fn eglDestroySurface(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglMakeCurrent(display: EglDisplay, draw: EglSurface, read: EglSurface, context: EglContext) -> u32;
    fn eglSwapBuffers(display: EglDisplay, surface: EglSurface) -> u32;
    fn eglSwapInterval(display: EglDisplay, interval: i32) -> u32;
    fn eglQuerySurface(display: EglDisplay, surface: EglSurface, attribute: i32, value: *mut i32) -> u32;
    fn eglGetConfigAttrib(display: EglDisplay, config: *mut c_void, attribute: i32, value: *mut i32) -> u32;
    fn eglGetError() -> i32;
}

/// What Java's thread tells the game's
struct Shared {
    /// The second screen's ANativeWindow, which this holds a reference to; 0 if there is none.
    window: usize,
    /// Where a finger is on it, in pixels
    touch: Option<(f32, f32)>,
}

static SHARED: std::sync::Mutex<Shared> = std::sync::Mutex::new(Shared { window: 0, touch: None });

/// What the game's thread has made of `Shared::window`
struct Second {
    window: usize,
    surface: EglSurface,
    /// What was current before `begin_second`: the window's draw and read surfaces
    before: (EglSurface, EglSurface),
}

thread_local! {
    static SECOND: RefCell<Second> = const { RefCell::new(Second { window: 0, surface: EGL_NO_SURFACE, before: (EGL_NO_SURFACE, EGL_NO_SURFACE) }) };
}

fn shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|e| e.into_inner())
}

/// Called by Java when the second screen's surface comes, changes or goes (null).
#[no_mangle]
pub extern "system" fn Java_io_github_nstbayless_rfe_RfeActivity_secondSurface(env: jni::JNIEnv, _class: jni::objects::JClass, surface: jni::objects::JObject) {
    let window = if surface.is_null() { 0 } else { unsafe { ANativeWindow_fromSurface(env.get_raw(), surface.as_raw()) as usize } };
    let mut s = shared();
    let old = std::mem::replace(&mut s.window, window);
    s.touch = None;
    drop(s);
    // The game's thread holds its own reference while it uses one.
    if old != 0 {
        unsafe { ANativeWindow_release(old as *mut c_void) };
    }
}

/// Called by Java when a finger is put on the second screen or moved there, or lifted.
#[no_mangle]
pub extern "system" fn Java_io_github_nstbayless_rfe_RfeActivity_secondTouch(_env: jni::JNIEnv, _class: jni::objects::JClass, down: jni::sys::jboolean, x: f32, y: f32) {
    shared().touch = (down != 0).then_some((x, y));
}

/// Where a finger is on the second screen, in pixels
pub fn second_touch() -> Option<(f32, f32)> {
    shared().touch
}

/// The second screen's size, making its EGL surface first if it is new; with the window's context
/// current.
pub fn second_size() -> Option<(u32, u32)> {
    let display = unsafe { eglGetCurrentDisplay() };
    if display.is_null() {
        return None;
    }
    let s = shared();
    SECOND.with_borrow_mut(|second| {
        if second.window != s.window {
            if !second.surface.is_null() {
                unsafe { eglDestroySurface(display, second.surface) };
                second.surface = EGL_NO_SURFACE;
            }
            if second.window != 0 {
                unsafe { ANativeWindow_release(second.window as *mut c_void) };
            }
            second.window = 0;
            if s.window != 0 {
                let window = s.window as *mut c_void;
                // SAFETY: the shared reference is held while the lock is.
                unsafe { ANativeWindow_acquire(window) };
                second.window = s.window;
                let config = unsafe { sys::SDL_EGL_GetCurrentConfig() };
                let mut format = 0;
                unsafe {
                    eglGetConfigAttrib(display, config, EGL_NATIVE_VISUAL_ID, &mut format);
                    ANativeWindow_setBuffersGeometry(window, 0, 0, format);
                    second.surface = eglCreateWindowSurface(display, config, window, std::ptr::null());
                }
                if second.surface.is_null() {
                    eprintln!("no surface for the second screen: EGL error {:#x}", unsafe { eglGetError() });
                } else {
                    let (before, context) = unsafe { ((eglGetCurrentSurface(EGL_DRAW), eglGetCurrentSurface(EGL_READ)), eglGetCurrentContext()) };
                    unsafe {
                        // Its own pace (60 Hz on the Thor) must not hold up the window's.
                        eglMakeCurrent(display, second.surface, second.surface, context);
                        eglSwapInterval(display, 0);
                        eglMakeCurrent(display, before.0, before.1, context);
                    }
                }
            }
        }
        if second.surface.is_null() {
            return None;
        }
        let (mut w, mut h) = (0, 0);
        unsafe {
            eglQuerySurface(display, second.surface, EGL_WIDTH, &mut w);
            eglQuerySurface(display, second.surface, EGL_HEIGHT, &mut h);
        }
        (w > 0 && h > 0).then_some((w as u32, h as u32))
    })
}

pub fn begin_second() -> bool {
    SECOND.with_borrow_mut(|second| {
        let (display, context) = unsafe { (eglGetCurrentDisplay(), eglGetCurrentContext()) };
        if second.surface.is_null() || display.is_null() {
            return false;
        }
        second.before = unsafe { (eglGetCurrentSurface(EGL_DRAW), eglGetCurrentSurface(EGL_READ)) };
        unsafe { eglMakeCurrent(display, second.surface, second.surface, context) != 0 }
    })
}

pub fn end_second() {
    SECOND.with_borrow(|second| {
        let (display, context) = unsafe { (eglGetCurrentDisplay(), eglGetCurrentContext()) };
        unsafe {
            eglSwapBuffers(display, second.surface);
            eglMakeCurrent(display, second.before.0, second.before.1, context);
        }
    })
}

/// The desktop window's page of save states
#[no_mangle]
pub extern "C" fn rfq_saves(_title: *const c_char, _problem: *const c_char, _chosen: *mut c_int) -> bool {
    false
}

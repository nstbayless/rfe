//! Putting a picture into a window with OpenGL. The window itself belongs to the user interface.
//!
//! Cores that render with OpenGL get a context of their own, so that neither side disturbs the
//! other's state. They draw into a texture that the window's context shares (RetroArch's
//! "shared context" arrangement); framebuffer objects are not shareable, so that one belongs to
//! the core's context.
use crate::webpad::stream::Raw;
use crate::webpad::Pictures;
use crate::core::{Frame, HwRender, State};
use crate::dual::{self, Area, Arrangement, Console, Layout, Placed, Second};
use crate::shader::{Chain, Destination, Parameter, Preset};
use glow::HasContext;
use std::collections::HashMap;
use std::ffi::{c_char, c_void, CString};
use std::sync::Arc;

pub type ProcAddress = unsafe extern "C" fn(*const c_char) -> *const c_void;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Api {
    /// As RetroArch when nothing is asked for: no version, the driver's compatibility context.
    Compatible,
    Core(u32, u32),
    Es(u32, u32),
}

/// What contexts to create.
#[derive(Clone, Copy, Debug)]
pub struct GlRequest {
    pub api: Api,
    pub debug: bool,
    /// A second one is needed, for a core.
    pub for_core: bool,
}

impl GlRequest {
    pub fn new(hw: Option<&HwRender>) -> GlRequest {
        let api = hw.map_or(Api::Compatible, |hw| match hw.context_type {
            2 => Api::Es(2, 0),
            3 => {
                let v = (hw.version_major, hw.version_minor).max((3, 2));
                Api::Core(v.0, v.1)
            }
            4 => Api::Es(3, 0),
            5 => Api::Es(hw.version_major, hw.version_minor),
            _ => Api::Compatible,
        });
        // Android has OpenGL ES only, which its cores are made for.
        #[cfg(target_os = "android")]
        let api = match api {
            Api::Compatible => Api::Es(3, 0),
            Api::Core(..) => Api::Es(3, 2),
            es => es,
        };
        GlRequest { api, debug: hw.is_some_and(|hw| hw.debug_context), for_core: hw.is_some() }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Context {
    Window,
    Core,
}

/// A window with one or two OpenGL contexts that share their textures.
pub trait Surface {
    fn make_current(&self, context: Context) -> Result<(), String>;
    /// For the window's context, which must be current; so too for `set_swap_interval`.
    fn swap(&self);
    fn set_swap_interval(&self, interval: u32);
    /// In pixels.
    fn size(&self) -> (u32, u32);
    /// The current display's refresh rate; 0 if unknown.
    fn display_hz(&self) -> f64;
    fn proc_address(&self) -> ProcAddress;
    /// The size in pixels of a second screen to draw on, as on dual-screen handhelds; with the
    /// window's context current.
    fn second(&self) -> Option<(u32, u32)> {
        None
    }
    /// Is it larger than the window's, as far as one knows?
    fn is_second_larger(&self) -> bool {
        self.second().is_some_and(|(w, h)| (w as u64 * h as u64) > { let (w, h) = self.size(); w as u64 * h as u64 })
    }
    /// Some: only one of the two is known to feel fingers, and it is the second, or it is not.
    fn is_second_touched(&self) -> Option<bool> {
        None
    }
    /// Has the window's context draw on the second screen; false if it cannot.
    fn begin_second(&self) -> bool {
        false
    }
    /// Shows what was drawn on the second screen, and has the context draw on the window again.
    fn end_second(&self) {}
    /// Nothing more is shown there for now.
    fn leave_second(&self) {}
}

fn load(surface: &dyn Surface) -> glow::Context {
    let address = surface.proc_address();
    unsafe { glow::Context::from_loader_function(|name| address(CString::new(name).unwrap().as_ptr())) }
}

/// Where a core renders to.
pub struct HwTarget {
    gl: glow::Context,
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    depth: Option<(glow::Renderbuffer, u32, u32)>,
    es: bool,
    width: u32,
    height: u32,
}

// Only used with the core's context current, on the main thread. It is in the global state
// because cores ask for the framebuffer and resize it from within callbacks.
unsafe impl Send for HwTarget {}

impl HwTarget {
    /// The core's context must be current, here and in `resize`.
    fn new(gl: glow::Context, hw: &HwRender, width: u32, height: u32) -> Result<HwTarget, String> {
        unsafe {
            let depth = if hw.depth {
                let (format, attachment) = if hw.stencil {
                    (glow::DEPTH24_STENCIL8, glow::DEPTH_STENCIL_ATTACHMENT)
                } else {
                    (glow::DEPTH_COMPONENT16, glow::DEPTH_ATTACHMENT)
                };
                Some((gl.create_renderbuffer()?, format, attachment))
            } else {
                None
            };
            let mut target = HwTarget {
                texture: gl.create_texture()?, framebuffer: gl.create_framebuffer()?, depth,
                es: matches!(hw.context_type, 2 | 4 | 5), width: 0, height: 0, gl,
            };
            target.resize(width, height)?;
            Ok(target)
        }
    }

    pub fn framebuffer_id(&self) -> u32 {
        self.framebuffer.0.get()
    }

    /// Makes room for at least this size; the names of the objects stay the same.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<(), String> {
        if width <= self.width && height <= self.height {
            return Ok(());
        }
        let (width, height) = (width.max(self.width).max(1), height.max(self.height).max(1));
        let gl = &self.gl;
        unsafe {
            let bound = |what| std::num::NonZeroU32::new(gl.get_parameter_i32(what) as u32);
            let old_texture = bound(glow::TEXTURE_BINDING_2D).map(glow::NativeTexture);
            let old_framebuffer = bound(glow::FRAMEBUFFER_BINDING).map(glow::NativeFramebuffer);
            let old_renderbuffer = bound(glow::RENDERBUFFER_BINDING).map(glow::NativeRenderbuffer);

            let format = if self.es { glow::RGBA } else { glow::RGBA8 };
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.tex_image_2d(glow::TEXTURE_2D, 0, format as i32, width as i32, height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            for (key, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(self.texture), 0);
            if let Some((buffer, format, attachment)) = self.depth {
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(buffer));
                gl.renderbuffer_storage(glow::RENDERBUFFER, format, width as i32, height as i32);
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, attachment, glow::RENDERBUFFER, Some(buffer));
            }
            let status = gl.check_framebuffer_status(glow::FRAMEBUFFER);

            gl.bind_texture(glow::TEXTURE_2D, old_texture);
            gl.bind_framebuffer(glow::FRAMEBUFFER, old_framebuffer);
            gl.bind_renderbuffer(glow::RENDERBUFFER, old_renderbuffer);
            if status != glow::FRAMEBUFFER_COMPLETE {
                return Err(format!("cannot create a {width}x{height} render target (0x{status:04x})"));
            }
        }
        (self.width, self.height) = (width, height);
        Ok(())
    }
}

/// What to show and how.
pub struct Picture<'a> {
    /// RGBA rows from the top; None if it is in the hardware render target, or to show the last again.
    pub rgba: Option<&'a [u8]>,
    pub width: u32,
    pub height: u32,
    /// Width by height as displayed, before rotation; 0 for square pixels.
    pub aspect: f32,
    pub rotation: u32,
    pub hw: Option<&'a HwTarget>,
    pub bottom_left_origin: bool,
    /// If the console has two screens, are they one above the other here?
    pub split: bool,
    /// It is not the same as the last one.
    pub fresh: bool,
}

impl<'a> Picture<'a> {
    /// The core's last frame; `fresh` if it has not been shown yet.
    pub fn of(s: &'a State, frame: &'a Frame, fresh: bool) -> Picture<'a> {
        Picture {
            rgba: (fresh && !frame.hw).then_some(&frame.rgba[..]), width: frame.width, height: frame.height,
            aspect: s.av.geometry.aspect_ratio, rotation: s.rotation, hw: s.hw_target.as_ref().filter(|_| frame.hw),
            bottom_left_origin: s.hw.is_some_and(|h| h.bottom_left_origin),
            fresh,
            split: s.dual.is_none_or(|d| d.is_split(|key| s.option_value(key))),
        }
    }
}

impl Picture<'_> {
    /// Its width by its height, as it is to be seen
    fn shape(&self) -> f32 {
        let shape = if self.aspect > 0.0 { self.aspect } else { self.width as f32 / self.height.max(1) as f32 };
        if self.rotation % 2 == 1 { 1.0 / shape } else { shape }
    }
}

/// Something over the picture
pub struct Layer {
    /// Another picture has another one.
    pub id: u64,
    pub size: (u32, u32),
    /// RGBA lines from the top, multiplied by their alpha
    pub pixels: Arc<Vec<u8>>,
    /// In the window, from its top left
    pub at: (i32, i32),
    pub alpha: f32,
}

pub struct Video {
    layers: Vec<Layer>,
    /// A page of the pause menu next to which the game is seen, instead of the layers
    page: Option<Layer>,
    /// The buttons on a touch screen, and what they leave of the window: its left and top edge, width and height
    touchpad: Vec<Layer>,
    room: Option<(i32, i32, u32, u32)>,
    /// Those of the layers, by their ids
    layer_textures: HashMap<u64, glow::Texture>,
    layer_program: Option<glow::Program>,
    gl: glow::Context,
    surface: Box<dyn Surface>,
    has_core_context: bool,
    program: glow::Program,
    vertices: glow::Buffer,
    texture: glow::Texture,
    texture_size: (u32, u32),
    /// The shader, once for each of a console's screens that was shown: they are not equally large, and it may look at
    /// earlier pictures.
    chains: Vec<Chain>,
    /// The line that shaders start with in this context, or empty
    version: &'static str,
    es: bool,
    /// x, y, width, height of the picture in the window, from its top left, in pixels.
    pub viewport: (i32, i32, i32, i32),
    /// The console has two screens, one above the other in the picture.
    pub dual: Option<&'static Console>,
    /// How they are to be placed
    pub arrangement: Arrangement,
    /// The screen that somebody's phone has (true: the upper one), which the automatic arrangement leaves out here
    pub elsewhere: Option<bool>,
    /// What of the picture the window shows where
    shown: Vec<Placed>,
    /// The same for the second screen
    shown_second: Option<Placed>,
    /// Where else the game is seen (src/webpad.rs), and what of that is under way
    pub stream: Option<Pictures>,
    reading: Vec<Reading>,
    small: [Option<(glow::Texture, glow::Framebuffer, (u32, u32))>; 2],
    /// Buffers can be read from later, and fences say when.
    can_wait: bool,
    /// The last picture: whether it was two screens, and its width by its height
    seen: (Option<&'static Console>, f32),
}

/// A picture on its way from the graphics card: waiting for it would hold up the game.
struct Reading {
    display: usize,
    buffer: glow::Buffer,
    fence: glow::Fence,
    size: (u32, u32),
    rotation: u32,
}

const VERTEX: &str = "
IN vec2 position;
IN vec2 texel;
OUT vec2 at;
void main() { at = texel; gl_Position = vec4(position, 0.0, 1.0); }";

/// Enlarges in sharp whole pixels, blending only where one ends between two of the screen's.
const FRAGMENT: &str = "
IN vec2 at;
uniform sampler2D picture;
uniform vec4 part;
uniform vec2 texture_size;
uniform vec2 scale;
void main() {
    vec2 reach = 0.5 - 0.5 / scale;
    vec2 centre = fract(at) - 0.5;
    vec2 blend = (centre - clamp(centre, -reach, reach)) * scale + 0.5;
    vec2 texel = clamp(floor(at) + blend, part.xy + 0.5, part.zw - 0.5);
    COLOR = vec4(SAMPLE(picture, texel / texture_size).rgb, 1.0);
}";

const LAYER: &str = "
IN vec2 at;
uniform sampler2D picture;
uniform float alpha;
void main() { COLOR = SAMPLE(picture, at) * alpha; }";

impl Video {
    pub fn new(surface: Box<dyn Surface>, request: &GlRequest) -> Result<Video, String> {
        surface.make_current(Context::Window)?;
        let gl = load(&*surface);
        let (es, modern) = match request.api {
            Api::Es(major, _) => (true, major >= 3),
            Api::Core(..) => (false, true),
            Api::Compatible => (false, false),
        };
        let header = match (es, modern) {
            (true, true) => "#version 300 es\nprecision highp float;\n",
            (true, false) => "#version 100\nprecision highp float;\n",
            (false, true) => "#version 150\n",
            (false, false) => "#version 120\n",
        };
        let defines = |vertex: bool| match (modern, vertex) {
            (true, true) => "#define IN in\n#define OUT out\n",
            (true, false) => "#define IN in\n#define SAMPLE texture\nout vec4 COLOR;\n",
            (false, true) => "#define IN attribute\n#define OUT varying\n",
            (false, false) => "#define IN varying\n#define SAMPLE texture2D\n#define COLOR gl_FragColor\n",
        };
        let build = |fragment: &str| unsafe {
            let program = gl.create_program()?;
            for (kind, body) in [(glow::VERTEX_SHADER, VERTEX), (glow::FRAGMENT_SHADER, fragment)] {
                let shader = gl.create_shader(kind)?;
                gl.shader_source(shader, &format!("{header}{}{body}", defines(kind == glow::VERTEX_SHADER)));
                gl.compile_shader(shader);
                if !gl.get_shader_compile_status(shader) {
                    return Err(format!("shader: {}", gl.get_shader_info_log(shader)));
                }
                gl.attach_shader(program, shader);
            }
            gl.bind_attrib_location(program, 0, "position");
            gl.bind_attrib_location(program, 1, "texel");
            gl.link_program(program);
            if !gl.get_program_link_status(program) {
                return Err(format!("shader: {}", gl.get_program_info_log(program)));
            }
            Ok(program)
        };
        // Without it there are just no notices.
        let layer_program = build(LAYER).map_err(|e| eprintln!("{e}")).ok();
        let (program, vertices, texture) = unsafe {
            let program = build(FRAGMENT)?;
            gl.use_program(Some(program));
            // This context is ours alone, so all of this stays bound.
            if modern {
                gl.bind_vertex_array(Some(gl.create_vertex_array()?));
            }
            let vertices = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vertices));
            for i in 0..2 {
                gl.enable_vertex_attrib_array(i);
                gl.vertex_attrib_pointer_f32(i, 2, glow::FLOAT, false, 16, i as i32 * 8);
            }
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            for (key, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
            }
            (program, vertices, texture)
        };
        Ok(Video { layers: Vec::new(), page: None, touchpad: Vec::new(), room: None, layer_textures: HashMap::new(), layer_program, gl, surface, has_core_context: request.for_core, program, vertices, texture, texture_size: (0, 0), chains: Vec::new(), version: header.lines().next().filter(|_| es || modern).unwrap_or(""), es, viewport: (0, 0, 1, 1), dual: None, arrangement: Arrangement::default(), elsewhere: None, shown: Vec::new(), shown_second: None, stream: None, reading: Vec::new(), small: [None; 2], can_wait: modern, seen: (None, 1.0) })
    }

    /// Leaves the core's context current.
    pub fn create_hw_target(&self, hw: &HwRender, width: u32, height: u32) -> Result<HwTarget, String> {
        self.enter_core()?;
        HwTarget::new(load(&*self.surface), hw, width, height)
    }

    /// Makes the core's context current, if it has one.
    pub fn enter_core(&self) -> Result<(), String> {
        if self.has_core_context { self.surface.make_current(Context::Core) } else { Ok(()) }
    }

    pub fn proc_address(&self) -> ProcAddress {
        self.surface.proc_address()
    }

    pub fn display_hz(&self) -> f64 {
        self.surface.display_hz()
    }

    pub fn set_swap_interval(&self, interval: u32) {
        // It belongs to the context that swaps.
        if self.surface.make_current(Context::Window).is_ok() {
            self.surface.set_swap_interval(interval);
        }
    }

    /// Err: this graphics card or driver cannot do it, and there is none now. None: no shader.
    pub fn set_shader(&mut self, preset: Option<Preset>) -> Result<(), String> {
        self.surface.make_current(Context::Window)?;
        self.chains.drain(..).for_each(|mut old| old.delete(&self.gl));
        let made = preset.map(|p| Chain::new(&self.gl, p, self.version, self.es)).transpose();
        self.restore();
        self.chains.extend(made?);
        Ok(())
    }

    /// What can be changed about the shader
    pub fn parameters(&mut self) -> &mut [Parameter] {
        self.chains.first_mut().map_or(&mut [], |c| &mut c.preset.parameters)
    }

    /// What this file's own drawing expects to be bound
    fn restore(&self) {
        unsafe {
            self.gl.active_texture(glow::TEXTURE0);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.vertices));
            self.gl.use_program(Some(self.program));
        }
    }

    /// `again`: the game is paused, and so is what the shader does over time.
    pub fn show(&mut self, p: &Picture, again: bool) -> Result<(), String> {
        self.finish_core(p)?;
        let (shown, second) = self.places(p, self.room());
        self.upload(p);
        self.paint(p, self.surface.size(), &shown, None, again);
        self.viewport = dual::around(&shown);
        self.shown = shown;
        self.paint_layers(self.surface.size());
        self.give_away(p);
        self.surface.swap();
        let was_there = self.shown_second.take().is_some();
        match second {
            Some(place) => {
                if let Some(size) = self.surface.second().filter(|_| self.surface.begin_second()) {
                    self.paint(p, size, &[place], None, again);
                    self.surface.end_second();
                    self.shown_second = second;
                }
            }
            None if was_there => {
                // What was there last is not to stay.
                if let Some(size) = self.surface.second().filter(|_| self.surface.begin_second()) {
                    self.paint(p, size, &[], None, again);
                    self.surface.end_second();
                }
                self.surface.leave_second();
            }
            None => {}
        }
        Ok(())
    }

    /// The console, if this picture is its two screens
    fn console(&self, p: &Picture) -> Option<&'static Console> {
        self.dual.filter(|c| p.split && p.rotation == 0 && c.fits(p.width, p.height))
    }

    /// Whether the last picture was two screens, and its width by its height
    pub fn seen(&self) -> (Option<&'static Console>, f32) {
        self.seen
    }

    /// The same frame for those who see the game elsewhere, if there are any: as the core drew it, without the shader. The
    /// window's context has to be current.
    fn give_away(&mut self, p: &Picture) {
        let Some(stream) = self.stream.clone() else { return };
        self.seen = (self.console(p), p.shape());
        self.collect(&stream);
        let (displays, shrink) = stream.due(p.fresh);
        for display in (0..2).filter(|d| displays >> d & 1 == 1) {
            let part = match self.seen.0 {
                Some(console) => console.part(display == 0),
                None if display == 0 => dual::WHOLE,
                None => continue,
            };
            let edge = |at: f32, of: u32| ((at * of as f32).round() as u32).min(of);
            let (left, top, right, bottom) = (edge(part[0], p.width), edge(part[1], p.height), edge(part[0] + part[2], p.width), edge(part[1] + part[3], p.height));
            if right <= left || bottom <= top {
                continue;
            }
            let size = (right - left, bottom - top);
            if let Some(rgba) = p.rgba {
                let line = |y: u32| (y * p.width + left) as usize * 4..(y * p.width + right) as usize * 4;
                let mut pixels = Vec::with_capacity((size.0 * size.1 * 4) as usize);
                (top..bottom).filter_map(|y| rgba.get(line(y))).for_each(|l| pixels.extend_from_slice(l));
                if pixels.len() == (size.0 * size.1 * 4) as usize {
                    stream.put(display, Raw { pixels, size, shrink, rotation: p.rotation });
                }
                continue;
            }
            // There has to be something to read, and only one at a time.
            let (texture, whole) = p.hw.map_or((self.texture, self.texture_size), |t| (t.texture, (t.width, t.height)));
            if whole.0 == 0 || self.reading.iter().any(|r| r.display == display) {
                stream.missed(display);
                continue;
            }
            let source = (texture, whole, p.hw.is_some() && p.bottom_left_origin);
            let small = ((size.0 / shrink).max(1), (size.1 / shrink).max(1));
            if let Err(e) = self.read(source, p, [left, top, right, bottom].map(|v| v as f32), small, display, &stream) {
                eprintln!("rfe: HTTP gamepad: {e}");
            }
            self.restore();
        }
    }

    /// Has the graphics card draw a part of the picture in this size, and begins to read that.
    fn read(&mut self, source: (glow::Texture, (u32, u32), bool), p: &Picture, part: [f32; 4], size: (u32, u32), display: usize, stream: &Pictures) -> Result<(), String> {
        let (w, h) = (size.0 as i32, size.1 as i32);
        unsafe {
            if self.small[display].is_none_or(|s| s.2 != size) {
                if let Some((texture, framebuffer, _)) = self.small[display].take() {
                    self.gl.delete_framebuffer(framebuffer);
                    self.gl.delete_texture(texture);
                }
                let (texture, framebuffer) = (self.gl.create_texture()?, self.gl.create_framebuffer()?);
                self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
                self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
                self.gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
                self.small[display] = Some((texture, framebuffer, size));
            }
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, self.small[display].map(|s| s.1));
            // Its first line at the bottom, which is what is read first
            self.quad(source, p.height, part, (0, 0, w, h), 0, true);
            let length = w * h * 4;
            if !self.can_wait {
                let mut pixels = vec![0; length as usize];
                self.gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
                stream.put(display, Raw { pixels, size, shrink: 1, rotation: p.rotation });
                return Ok(());
            }
            let buffer = self.gl.create_buffer()?;
            self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(buffer));
            self.gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, length, glow::STREAM_READ);
            self.gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::BufferOffset(0));
            self.gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            let fence = self.gl.fence_sync(glow::SYNC_GPU_COMMANDS_COMPLETE, 0)?;
            self.reading.push(Reading { display, buffer, fence, size, rotation: p.rotation });
        }
        Ok(())
    }

    /// What the graphics card is done with
    fn collect(&mut self, stream: &Pictures) {
        let gl = &self.gl;
        self.reading.retain(|r| unsafe {
            if gl.get_sync_status(r.fence) != glow::SIGNALED {
                return true;
            }
            let length = (r.size.0 * r.size.1 * 4) as usize;
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(r.buffer));
            let data = gl.map_buffer_range(glow::PIXEL_PACK_BUFFER, 0, length as i32, glow::MAP_READ_BIT);
            if !data.is_null() {
                let pixels = std::slice::from_raw_parts(data, length).to_vec();
                stream.put(r.display, Raw { pixels, size: r.size, shrink: 1, rotation: r.rotation });
                gl.unmap_buffer(glow::PIXEL_PACK_BUFFER);
            }
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            gl.delete_sync(r.fence);
            gl.delete_buffer(r.buffer);
            false
        });
    }

    /// Which part of the picture goes where: into this part of the window, and on the second screen. The window's context
    /// has to be current.
    fn places(&self, p: &Picture, room: Area) -> (Vec<Placed>, Option<Placed>) {
        if let Some(console) = self.console(p) {
            let second = self.surface.second().filter(|_| self.arrangement.layout == Layout::Automatic);
            let second = second.map(|size| Second { size, larger: self.surface.is_second_larger(), touch: self.surface.is_second_touched() });
            let how = match self.elsewhere.filter(|_| self.arrangement.layout == Layout::Automatic) {
                Some(top) => Arrangement { layout: if top { Layout::BottomOnly } else { Layout::TopOnly }, ..self.arrangement },
                None => self.arrangement,
            };
            return console.place(how, room, second);
        }
        let aspect = p.shape();
        let (room_w, room_h) = (room.2 as f32, room.3 as f32);
        let w = room_w.min(room_h * aspect).round();
        let h = room_h.min(room_w / aspect).round();
        (vec![Placed { part: dual::WHOLE, at: (room.0 + ((room_w - w) / 2.0) as i32, room.1 + ((room_h - h) / 2.0) as i32, w as i32, h as i32) }], None)
    }

    /// Where a point of the window is in the core's picture
    pub fn pointer(&self, x: f32, y: f32) -> Option<(i16, i16)> {
        dual::point(&self.shown, x, y)
    }

    /// The same for a point of the second screen
    pub fn second_pointer(&self, x: f32, y: f32) -> Option<(i16, i16)> {
        dual::point(self.shown_second.as_slice(), x, y)
    }

    fn room(&self) -> Area {
        let (w, h) = self.surface.size();
        let (x, y, w, h) = self.room.unwrap_or((0, 0, w, h));
        (x, y, w as i32, h as i32)
    }

    /// The size of what there is for the game, in pixels: the window without the buttons on a touch screen
    pub fn size(&self) -> (u32, u32) {
        let (_, _, w, h) = self.room();
        (w as u32, h as u32)
    }

    /// How much of that is empty left of the game
    pub fn beside(&self) -> u32 {
        (self.viewport.0 - self.room().0).max(0) as u32
    }

    /// The buttons on the touch screen, placed in the window, and what they leave of it. None: there are none.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn set_touchpad(&mut self, room: Option<(i32, i32, u32, u32)>, layers: Vec<Layer>) {
        (self.room, self.touchpad) = (room, layers);
    }

    /// What `show` puts over the picture from now on, the last on top; placed in what `size` is of
    pub fn set_layers(&mut self, layers: Vec<Layer>) {
        self.layers = layers;
    }

    /// What it puts there instead of them, as large as what `size` is of
    pub fn set_page(&mut self, page: Option<Layer>) {
        self.page = page;
    }

    fn paint_layers(&mut self, (win_w, win_h): (u32, u32)) {
        let (left, top, _, _) = self.room();
        let gl = &self.gl;
        let layers: Vec<(&Layer, (i32, i32))> = self.page.as_slice().iter().chain(self.layers.iter().filter(|_| self.page.is_none())).map(|l| (l, (l.at.0 + left, l.at.1 + top))).chain(self.touchpad.iter().map(|l| (l, l.at))).collect();
        self.layer_textures.retain(|id, texture| {
            let used = layers.iter().any(|l| l.0.id == *id);
            if !used {
                unsafe { gl.delete_texture(*texture) };
            }
            used
        });
        let Some(program) = self.layer_program.filter(|_| !layers.is_empty()) else { return };
        unsafe {
            gl.use_program(Some(program));
            gl.viewport(0, 0, win_w as i32, win_h as i32);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            for (layer, at) in layers {
                let texture = match self.layer_textures.get(&layer.id) {
                    Some(texture) => *texture,
                    None => {
                        let Ok(texture) = gl.create_texture() else { continue };
                        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                        let (w, h) = (layer.size.0 as i32, layer.size.1 as i32);
                        gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&layer.pixels)));
                        for (key, value) in [(glow::TEXTURE_MIN_FILTER, glow::LINEAR), (glow::TEXTURE_MAG_FILTER, glow::LINEAR), (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE), (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE)] {
                            gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
                        }
                        self.layer_textures.insert(layer.id, texture);
                        texture
                    }
                };
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                gl.uniform_1_f32(gl.get_uniform_location(program, "alpha").as_ref(), layer.alpha);
                // From the window's pixels to -1..1, upwards
                let x = |x: i32| x as f32 * 2.0 / win_w.max(1) as f32 - 1.0;
                let y = |y: i32| 1.0 - y as f32 * 2.0 / win_h.max(1) as f32;
                let (left, top) = (x(at.0), y(at.1));
                let (right, bottom) = (x(at.0 + layer.size.0 as i32), y(at.1 + layer.size.1 as i32));
                let corners = [left, top, 0.0, 0.0, left, bottom, 0.0, 1.0, right, top, 1.0, 0.0, right, bottom, 1.0, 1.0f32];
                let data: Vec<u8> = corners.iter().flat_map(|v| v.to_ne_bytes()).collect();
                gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &data, glow::STREAM_DRAW);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            }
            gl.disable(glow::BLEND);
        }
        self.restore();
    }

    /// Submits the core's drawing, so that the window's context, which is current then, sees it.
    fn finish_core(&self, p: &Picture) -> Result<(), String> {
        if let Some(target) = p.hw {
            self.enter_core()?;
            unsafe { target.gl.flush() };
        }
        self.surface.make_current(Context::Window)
    }

    /// The same as a picture of this size: RGBA lines from the top. `again` as for `show`. `placed`: as the window has it
    /// now, not as the core drew it
    pub fn snapshot(&mut self, p: &Picture, (width, height): (u32, u32), again: bool, placed: bool) -> Result<Vec<u8>, String> {
        self.finish_core(p)?;
        let mut pixels = vec![0; width as usize * height as usize * 4];
        unsafe {
            let (texture, framebuffer) = (self.gl.create_texture()?, self.gl.create_framebuffer()?);
            self.gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, width as i32, height as i32, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(None));
            self.gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            self.gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            self.restore();
            self.upload(p);
            let (shown, _) = self.places(&Picture { split: placed && p.split, rgba: None, ..*p }, (0, 0, width as i32, height as i32));
            self.paint(p, (width, height), &shown, Some(framebuffer), again);
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            self.gl.read_pixels(0, 0, width as i32, height as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
            self.gl.delete_framebuffer(framebuffer);
            self.gl.delete_texture(texture);
        }
        self.restore();
        let line = width as usize * 4;
        Ok(pixels.chunks_exact(line).rev().flatten().copied().collect())
    }

    /// Puts what the core drew into the texture, unless it is there.
    fn upload(&mut self, p: &Picture) {
        let Some(rgba) = p.rgba else { return };
        let pixels = glow::PixelUnpackData::Slice(Some(rgba));
        let (w, h) = (p.width as i32, p.height as i32);
        unsafe {
            if self.texture_size == (p.width, p.height) {
                self.gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, pixels);
            } else {
                self.gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, pixels);
                self.texture_size = (p.width, p.height);
            }
        }
    }

    /// Draws these parts of the picture into the window, or into a framebuffer of this size, with nothing around them.
    fn paint(&mut self, p: &Picture, (win_w, win_h): (u32, u32), places: &[Placed], framebuffer: Option<glow::Framebuffer>, again: bool) {
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer);
            self.gl.viewport(0, 0, win_w as i32, win_h as i32);
            self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
        if p.width == 0 || (p.hw.is_none() && self.texture_size.0 == 0) {
            return;
        }
        let size = p.hw.map_or(self.texture_size, |t| (t.width, t.height));
        let source = (p.hw.map_or(self.texture, |t| t.texture), size, p.hw.is_some() && p.bottom_left_origin);
        for place in places.iter().filter(|s| s.at.2 > 0 && s.at.3 > 0) {
            let (x, y, w, h) = place.at;
            let to = (x, win_h as i32 - y - h, w, h);
            let [left, top, wide, high] = place.part;
            let edge = |at: f32, of: u32| (at * of as f32).round();
            let part = [edge(left, p.width), edge(top, p.height), edge(left + wide, p.width), edge(top + high, p.height)];
            // The lower screen has its own.
            if self.shade(source, p, part, (place.part[1] > 0.0) as usize, to, framebuffer, again) {
                continue;
            }
            unsafe { self.gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer) };
            self.quad(source, p.height, part, to, p.rotation, false);
        }
    }

    /// Draws a part of the picture there through the shader. `which`: of the chains. False: there is none.
    #[allow(clippy::too_many_arguments)]
    fn shade(&mut self, source: (glow::Texture, (u32, u32), bool), p: &Picture, part: [f32; 4], which: usize, to: Area, framebuffer: Option<glow::Framebuffer>, again: bool) -> bool {
        let Some(first) = self.chains.first() else { return false };
        let mut drawn = Ok(None);
        if which > 0 && self.chains.len() == 1 {
            match Chain::new(&self.gl, first.preset.clone(), self.version, self.es) {
                Ok(chain) => self.chains.push(chain),
                Err(e) => drawn = Err(e),
            }
            self.restore();
        }
        if drawn.is_ok() {
            let mut chain = self.chains.swap_remove(which);
            if which > 0 {
                chain.preset.parameters.clone_from(&self.chains[0].preset.parameters);
            }
            let size = ((part[2] - part[0]) as u32, (part[3] - part[1]) as u32);
            drawn = chain.input(&self.gl, size, again).and_then(|input| {
                unsafe { self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(input)) };
                // Its first line at the bottom, which is where textures start
                self.quad(source, p.height, part, (0, 0, size.0 as i32, size.1 as i32), 0, true);
                chain.draw(&self.gl, self.vertices, &Destination { framebuffer, viewport: to, rotation: p.rotation }, again)
            });
            // Where it was
            self.chains.push(chain);
            let last = self.chains.len() - 1;
            self.chains.swap(which, last);
            self.restore();
        }
        match drawn {
            Ok(rest) => {
                unsafe { self.gl.bind_framebuffer(glow::FRAMEBUFFER, framebuffer) };
                if let Some((texture, size)) = rest {
                    self.quad((texture, size, false), size.1, [0.0, 0.0, size.0 as f32, size.1 as f32], to, p.rotation, false);
                }
                true
            }
            Err(e) => {
                eprintln!("the shader is switched off: {e}");
                self.chains.drain(..).for_each(|mut c| c.delete(&self.gl));
                self.restore();
                false
            }
        }
    }

    /// Draws a part of a picture: from its left and top edge to its right and bottom one, in pixels. The picture is so high
    /// and the first pixels of a texture of some size, which has the first line last if the third part says so.
    fn quad(&self, (texture, size, bottom_up): (glow::Texture, (u32, u32), bool), height: u32, [left, first, right, last]: [f32; 4], (x, y, w, h): Area, rotation: u32, upside_down: bool) {
        let gl = &self.gl;
        // Its lines as the texture counts them
        let (upper, lower) = if bottom_up { (height as f32 - first, height as f32 - last) } else { (first, last) };
        let (top, bottom) = if upside_down { (lower, upper) } else { (upper, lower) };
        // Corners in order, counter-clockwise from the top left; turning the picture shifts them.
        let screen = [(-1.0, 1.0), (-1.0, -1.0), (1.0, -1.0), (1.0, 1.0f32)];
        let picture = [(left, top), (left, bottom), (right, bottom), (right, top)];
        let mut data = Vec::with_capacity(64);
        for i in [0, 1, 3, 2] {
            let (s, t) = (screen[(i + rotation as usize) % 4], picture[i]);
            [s.0, s.1, t.0, t.1].iter().for_each(|v| data.extend(v.to_ne_bytes()));
        }
        let (across, down) = if rotation % 2 == 1 { (h, w) } else { (w, h) };
        unsafe {
            gl.viewport(x, y, w, h);
            let uniform = |name| gl.get_uniform_location(self.program, name);
            gl.uniform_4_f32(uniform("part").as_ref(), left, upper.min(lower), right, upper.max(lower));
            gl.uniform_2_f32(uniform("texture_size").as_ref(), size.0 as f32, size.1 as f32);
            gl.uniform_2_f32(uniform("scale").as_ref(), (across as f32 / (right - left).max(1.0)).max(1.0), (down as f32 / (last - first).max(1.0)).max(1.0));
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &data, glow::STREAM_DRAW);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
        }
    }
}

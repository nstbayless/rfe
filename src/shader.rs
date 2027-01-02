//! Shaders in RetroArch's GLSL format: a preset (.glslp) names the passes that a picture goes
//! through, each a .glsl file. Some come with rfe (assets/shaders), and the user can add more.
use crate::cable::{self, Cable};
use glow::HasContext;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;

include!(concat!(env!("OUT_DIR"), "/shaders.rs")); // BUILT_IN: &[(&str, &[u8])]

/// Of shaders: those that come with rfe, their names, and what they look like
const NAMES: &[(&str, &str, &str)] = &[
    ("crt/newpixie-crt", "NewPixie CRT", mark!("Old TV: interference, rolling lines, ghosting")),
    ("crt/bcdi-crt", "BCDi CRT", mark!("CRT Royale: shadow mask, soft bloom")),
    ("crt/bcdi-crt-seattle", "BCDi CRT Seattle", mark!("CRT Royale: fine aperture grille, bright")),
    ("crt/bcdi-crt-sega", "BCDi CRT Sega", mark!("RF cable waves, sharp monitor with glow")),
    ("crt/sega-waves-beam", "Sega Waves, CRT Beam", mark!("RF cable waves, scanlines and VGA mask")),
    ("crt/sega-waves-pi", "Sega Waves, CRT Pi", mark!("RF cable waves, low GPU load")),
    ("crt/crt-geom", "CRT Geom", mark!("Curved CRT with scanlines")),
    ("crt/crt-lottes", "CRT Lottes", mark!("Arcade CRT with mask and glow")),
    ("crt/crt-hyllian", "CRT Hyllian", mark!("Sharp, flat professional monitor")),
    ("crt/crt-easymode", "CRT Easymode", mark!("Flat, neutral TV")),
    ("crt/crt-aperture", "CRT Aperture", mark!("Trinitron-style aperture grille")),
    ("crt/crt-caligari", "CRT Caligari", mark!("Soft, round phosphor dots")),
    ("crt/crt-pi", "CRT Pi", mark!("Scanlines, low GPU load")),
    ("crt/zfast-crt", "zfast CRT", mark!("Fastest")),
    ("handheld/gameboy", "Game Boy", mark!("Original Game Boy LCD with shadows")),
    ("handheld/sameboy-lcd", "SameBoy LCD", mark!("Colour LCD subpixels")),
    ("handheld/lcd3x", "LCD 3x", mark!("RGB stripes")),
    ("handheld/lcd1x", "LCD 1x", mark!("Pixel grid")),
    ("handheld/lcd1x_nds", mark!("LCD 1x, DS colours"), mark!("Pixel grid, DS colours")),
    ("handheld/lcd1x_psp", mark!("LCD 1x, PSP colours"), mark!("Pixel grid, PSP colours")),
    ("handheld/dot", mark!("Dot matrix"), mark!("Round, glowing dots")),
    ("handheld/zfast-lcd", "zfast LCD", mark!("Fastest")),
];

/// A shader to choose
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Its preset's path, without the extension
    pub id: String,
    pub name: String,
    pub about: String,
}

/// Where shaders come from: what is built in, and the user's folder, which goes first.
#[derive(Clone)]
pub struct Library {
    pub folder: PathBuf,
}

/// Does its screen have pixels one can see, instead of a tube?
pub fn has_lcd(system: &str) -> bool {
    matches!(system, "gb" | "gba" | "nds" | "3ds" | "pokemini" | "gg" | "lynx" | "ngp" | "ws" | "psp")
}

impl Library {
    /// Those that suit the system come first: LCDs for handhelds, tubes for the rest, and among
    /// the LCDs the system's own.
    pub fn list(&self, system: &str) -> Vec<Entry> {
        let mut all: Vec<Entry> = NAMES.iter().map(|(id, name, about)| Entry { id: id.to_string(), name: crate::text::shown(name), about: crate::text::of(about).into() }).collect();
        let own = match system {
            "gb" => "handheld/gameboy",
            "gba" => "handheld/sameboy-lcd",
            "nds" | "3ds" => "handheld/lcd1x_nds",
            "psp" => "handheld/lcd1x_psp",
            _ => "",
        };
        all.sort_by_key(|e| (e.id.starts_with("handheld/") != has_lcd(system), e.id != own));
        let mut found = Vec::new();
        self.search(PathBuf::new(), 0, "glslp", &mut found);
        found.sort();
        found.retain(|id| !all.iter().any(|e| e.id == *id));
        // The user went to the trouble of adding them.
        let mut mine: Vec<Entry> = found.into_iter().map(|id| if id.starts_with(CUSTOM) { Entry { name: t!("Custom: {name}", name = &id[CUSTOM.len()..]), id, about: t!("Edited passes").into() } } else { Entry { name: id.clone(), id, about: t!("From shaders folder").into() } }).collect();
        mine.append(&mut all);
        mine
    }

    fn search(&self, inside: PathBuf, depth: usize, kind: &str, found: &mut Vec<String>) {
        let Ok(files) = std::fs::read_dir(self.folder.join(&inside)) else { return };
        for file in files.flatten() {
            let path = inside.join(file.file_name());
            if file.path().is_dir() {
                if depth < 6 {
                    self.search(path, depth + 1, kind, found);
                }
            } else if path.extension().is_some_and(|e| e == kind) {
                found.extend(path.with_extension("").to_str().map(String::from));
            }
        }
    }

    /// Everything that a pass can be: paths without the extension
    pub fn files(&self) -> Vec<String> {
        let mut all = Vec::new();
        self.search(PathBuf::new(), 0, "glsl", &mut all);
        // A cable needs more than a shader's usual values.
        all.extend(BUILT_IN.iter().filter_map(|f| f.0.strip_suffix(".glsl")).filter(|f| !f.starts_with("cable/")).map(String::from));
        all.sort();
        all.dedup();
        all
    }

    pub fn recipe(&self, id: &str) -> Result<Recipe, String> {
        let file = format!("{id}.glslp");
        Ok(Recipe::parse(&file, &self.text(&file)?))
    }

    pub fn file(&self, id: &str) -> PathBuf {
        self.folder.join(format!("{id}.glslp"))
    }

    /// Into the user's folder
    pub fn save(&self, id: &str, recipe: &Recipe) -> Result<(), String> {
        let file = self.file(id);
        let failed = |e: std::io::Error| format!("{}: {e}", file.display());
        std::fs::create_dir_all(file.parent().unwrap_or(&self.folder)).map_err(failed)?;
        crate::cores::write_atomic(&file, recipe.text(id).as_bytes()).map_err(failed)
    }

    fn read(&self, path: &str) -> Result<Cow<'static, [u8]>, String> {
        let file = self.folder.join(path);
        if file.is_file() {
            return std::fs::read(&file).map(Cow::Owned).map_err(|e| format!("{}: {e}", file.display()));
        }
        BUILT_IN.iter().find(|f| f.0 == path).map(|f| Cow::Borrowed(f.1)).ok_or_else(|| t!("{path} not found", path))
    }

    fn text(&self, path: &str) -> Result<String, String> {
        Ok(String::from_utf8_lossy(&self.read(path)?).into_owned())
    }

    /// Reads a preset and everything it names.
    pub fn load(&self, id: &str) -> Result<Preset, String> {
        let file = format!("{id}.glslp");
        let settings = settings(&self.text(&file)?);
        let get = |key: String| settings.get(&key).map(String::as_str).filter(|v| !v.is_empty());
        let yes = |key: String| get(key).map(|v| matches!(v, "true" | "1"));
        let count: usize = get("shaders".into()).and_then(|n| n.parse().ok()).filter(|n| (1..=32).contains(n)).ok_or(t!("no shader passes"))?;
        let mut preset = Preset { passes: Vec::new(), images: Vec::new(), parameters: Vec::new(), cable: None };
        for i in 0..count {
            let source = self.text(&beside(&file, get(format!("shader{i}")).ok_or_else(|| t!("{path} not found", path = format!("shader{i}")))?))?;
            let scale = |axis: &str| -> Option<Scale> {
                let kind = get(format!("scale_type_{axis}{i}")).or(get(format!("scale_type{i}")));
                let by = get(format!("scale_{axis}{i}")).or(get(format!("scale{i}"))).and_then(|v| v.parse::<f32>().ok());
                Some(match kind {
                    Some("viewport") => Scale::Viewport(by.unwrap_or(1.0)),
                    Some("absolute") => Scale::Absolute(by.unwrap_or(1.0) as u32),
                    Some(_) => Scale::Source(by.unwrap_or(1.0)),
                    None => Scale::Source(by?),
                })
            };
            for line in source.lines() {
                if let Some(p) = Parameter::parse(line).filter(|p| !preset.parameters.iter().any(|o| o.id == p.id)) {
                    preset.parameters.push(p);
                }
            }
            preset.passes.push(Pass {
                source, scale: (scale("x"), scale("y")), linear: yes(format!("filter_linear{i}")).unwrap_or(false),
                mipmaps: yes(format!("mipmap_input{i}")).unwrap_or(false), wrap: Wrap::parse(get(format!("wrap_mode{i}"))),
                srgb: yes(format!("srgb_framebuffer{i}")).unwrap_or(false), float: yes(format!("float_framebuffer{i}")).unwrap_or(false),
                alias: get(format!("alias{i}")).unwrap_or("").into(), count_mod: get(format!("frame_count_mod{i}")).and_then(|v| v.parse().ok()).unwrap_or(0),
                feedback: get("feedback_pass".into()).and_then(|v| v.parse().ok()) == Some(i),
            });
        }
        for name in get("textures".into()).unwrap_or("").split(';').map(str::trim).filter(|n| !n.is_empty()) {
            let path = beside(&file, get(name.into()).ok_or_else(|| t!("texture {name} not found", name))?);
            let picture = image::load_from_memory(&self.read(&path)?).map_err(|e| format!("{path}: {e}"))?.into_rgba8();
            preset.images.push(Image {
                name: name.into(), size: picture.dimensions(), rgba: picture.into_raw(), linear: yes(format!("{name}_linear")).unwrap_or(false),
                mipmaps: yes(format!("{name}_mipmap")).unwrap_or(false), wrap: Wrap::parse(get(format!("{name}_wrap_mode"))),
            });
        }
        for p in &mut preset.parameters {
            if let Some(value) = get(p.id.clone()).and_then(|v| v.parse().ok()) {
                (p.usual, p.value) = (value, value);
            }
        }
        Ok(preset)
    }
}

/// Presets whose passes were edited, and which have not got a name yet
pub const CUSTOM: &str = "custom/";

/// What a preset says of each of its passes, with its number after it
const OF_PASS: [&str; 14] = [
    "shader", "filter_linear", "scale_type", "scale_type_x", "scale_type_y", "scale", "scale_x", "scale_y", "wrap_mode", "mipmap_input", "srgb_framebuffer",
    "float_framebuffer", "alias", "frame_count_mod",
];
/// The scales that can be chosen
pub const MOST_SCALE: u32 = 6;

/// A preset to be edited: its lines, those of each pass apart. Paths in it start from the shaders folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Recipe {
    passes: Vec<BTreeMap<String, String>>,
    rest: BTreeMap<String, String>,
}

impl Recipe {
    fn parse(file: &str, text: &str) -> Recipe {
        let all = settings(text);
        let count = all.get("shaders").and_then(|n| n.parse().ok()).unwrap_or(0).min(32);
        let mut recipe = Recipe { passes: vec![BTreeMap::new(); count], rest: BTreeMap::new() };
        for (key, value) in all.into_iter().filter(|(k, _)| k != "shaders") {
            let name = key.trim_end_matches(|c: char| c.is_ascii_digit());
            match key[name.len()..].parse::<usize>().ok().filter(|_| OF_PASS.contains(&name)) {
                Some(n) if n < count => drop(recipe.passes[n].insert(name.into(), if name == "shader" { beside(file, &value) } else { value })),
                Some(_) => {}
                None => drop(recipe.rest.insert(key, value)),
            }
        }
        for name in recipe.names("textures") {
            if let Some(path) = recipe.rest.get_mut(&name) {
                *path = beside(file, path);
            }
        }
        recipe
    }

    /// A list in it: "textures", "parameters"
    fn names(&self, list: &str) -> Vec<String> {
        self.rest.get(list).map_or("", |l| l).split(';').map(str::trim).filter(|n| !n.is_empty()).map(String::from).collect()
    }

    fn text(&self, id: &str) -> String {
        let up = "../".repeat(id.matches('/').count());
        let textures = self.names("textures");
        let mut text = format!("shaders = \"{}\"\n", self.passes.len());
        for (i, pass) in self.passes.iter().enumerate() {
            text.push('\n');
            pass.iter().for_each(|(key, value)| text += &format!("{key}{i} = \"{}{value}\"\n", if key == "shader" { &up } else { "" }));
        }
        text.push('\n');
        self.rest.iter().for_each(|(key, value)| text += &format!("{key} = \"{}{value}\"\n", if textures.contains(key) { &up } else { "" }));
        text
    }

    pub fn len(&self) -> usize {
        self.passes.len()
    }

    /// A pass's file, without the extension
    pub fn shader(&self, pass: usize) -> &str {
        self.passes.get(pass).and_then(|p| p.get("shader")).map_or("", |s| s.trim_end_matches(".glsl"))
    }

    /// `pass`: at the end if there is none yet
    pub fn set_shader(&mut self, pass: usize, file: &str) {
        if pass >= self.passes.len() {
            self.passes.push(BTreeMap::new());
        }
        let pass = pass.min(self.passes.len() - 1);
        self.passes[pass].insert("shader".into(), format!("{file}.glsl"));
    }

    /// None: not said
    pub fn linear(&self, pass: usize) -> Option<bool> {
        self.passes.get(pass)?.get("filter_linear").filter(|v| !v.is_empty()).map(|v| matches!(v.as_str(), "true" | "1"))
    }

    pub fn set_linear(&mut self, pass: usize, linear: Option<bool>) {
        self.passes[pass].remove("filter_linear");
        linear.into_iter().for_each(|l| drop(self.passes[pass].insert("filter_linear".into(), l.to_string())));
    }

    /// None: not said. Err: something else than so many times what goes in
    pub fn scale(&self, pass: usize) -> Option<Result<u32, String>> {
        let get = |key: &str| self.passes.get(pass)?.get(key).filter(|v| !v.is_empty()).cloned();
        let all: Vec<String> = OF_PASS[2..8].iter().filter_map(|k| get(k)).collect();
        if all.is_empty() {
            return None;
        }
        let simple = get("scale_type").is_none_or(|t| t == "source") && OF_PASS[3..5].iter().chain(&OF_PASS[6..8]).all(|k| get(k).is_none());
        let by = get("scale").map_or(Some(1.0), |s| s.parse::<f32>().ok());
        Some(by.filter(|b| simple && b.fract() == 0.0 && *b >= 1.0).map(|b| b as u32).ok_or_else(|| all.join(" ")))
    }

    pub fn set_scale(&mut self, pass: usize, scale: Option<u32>) {
        OF_PASS[2..8].iter().for_each(|k| drop(self.passes[pass].remove(*k)));
        if let Some(scale) = scale {
            self.passes[pass].extend([("scale_type".to_string(), "source".to_string()), ("scale".into(), format!("{scale}.0"))]);
        }
    }

    fn feedback(&self) -> Option<usize> {
        self.rest.get("feedback_pass")?.parse().ok()
    }

    pub fn remove(&mut self, pass: usize) {
        self.passes.remove(pass);
        match self.feedback() {
            Some(f) if f == pass => drop(self.rest.remove("feedback_pass")),
            Some(f) if f > pass => drop(self.rest.insert("feedback_pass".into(), (f - 1).to_string())),
            _ => {}
        }
    }

    /// Puts another one's passes after these.
    pub fn append(&mut self, other: Recipe) {
        let lists = ["textures", "parameters"].map(|list| {
            let mut all = self.names(list);
            all.extend(other.names(list).into_iter().filter(|n| !self.names(list).contains(n)));
            (list, all.join(";"))
        });
        // Only one pass can have that.
        if let Some(feedback) = other.feedback().filter(|_| self.feedback().is_none()) {
            self.rest.insert("feedback_pass".into(), (feedback + self.len()).to_string());
        }
        for (key, value) in other.rest.into_iter().filter(|(k, _)| k != "feedback_pass") {
            self.rest.entry(key).or_insert(value);
        }
        self.rest.extend(lists.into_iter().filter(|l| !l.1.is_empty()).map(|(k, v)| (k.to_string(), v)));
        self.passes.extend(other.passes);
    }

    /// Makes the values of these part of it.
    pub fn bake(&mut self, parameters: &[Parameter]) {
        let mut names = self.names("parameters");
        for p in parameters.iter().filter(|p| p.value != p.usual) {
            self.rest.insert(p.id.clone(), p.value.to_string());
            if !names.contains(&p.id) {
                names.push(p.id.clone());
            }
        }
        if !names.is_empty() {
            self.rest.insert("parameters".into(), names.join(";"));
        }
    }
}

/// `key = "value"` lines
fn settings(text: &str) -> HashMap<String, String> {
    text.lines().filter_map(|line| {
        let line = line.trim();
        let (key, value) = line.split_once('=').filter(|_| !line.starts_with('#'))?;
        let value = value.trim();
        let value = match value.strip_prefix('"') {
            Some(quoted) => quoted.split('"').next().unwrap_or(""),
            None => value.split(['#', ' ', '\t']).next().unwrap_or(""),
        };
        Some((key.trim().to_string(), value.to_string()))
    }).collect()
}

/// `path` as seen from the folder that `file` is in
fn beside(file: &str, path: &str) -> String {
    let path = path.replace('\\', "/");
    let mut parts: Vec<&str> = file.split('/').collect();
    parts.pop();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => drop(parts.pop()),
            part => parts.push(part),
        }
    }
    parts.join("/")
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Scale {
    /// Of what goes in
    Source(f32),
    /// Of the picture on the screen
    Viewport(f32),
    Absolute(u32),
}

impl Scale {
    fn of(self, source: u32, viewport: u32) -> u32 {
        let size = match self {
            Scale::Source(by) => source as f32 * by,
            Scale::Viewport(by) => viewport as f32 * by,
            Scale::Absolute(size) => size as f32,
        };
        (size.round() as u32).clamp(1, 8192)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Wrap {
    Border,
    Edge,
    Repeat,
    Mirror,
}

impl Wrap {
    fn parse(name: Option<&str>) -> Wrap {
        match name {
            Some("clamp_to_edge") => Wrap::Edge,
            Some("repeat") => Wrap::Repeat,
            Some("mirrored_repeat") => Wrap::Mirror,
            _ => Wrap::Border,
        }
    }
}

#[derive(Clone)]
struct Pass {
    source: String,
    /// None: not said
    scale: (Option<Scale>, Option<Scale>),
    /// These three are about what goes in.
    linear: bool,
    mipmaps: bool,
    wrap: Wrap,
    srgb: bool,
    float: bool,
    alias: String,
    count_mod: u32,
    /// Later passes and frames see its last output.
    feedback: bool,
}

#[derive(Clone)]
struct Image {
    name: String,
    size: (u32, u32),
    rgba: Vec<u8>,
    linear: bool,
    mipmaps: bool,
    wrap: Wrap,
}

/// Something about a shader that can be changed
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub id: String,
    pub name: String,
    /// What it starts as
    pub usual: f32,
    pub least: f32,
    pub most: f32,
    pub step: f32,
    pub value: f32,
}

impl Parameter {
    /// `#pragma parameter ID "Name" usual least most step`
    fn parse(line: &str) -> Option<Parameter> {
        let rest = line.trim_start().strip_prefix("#pragma")?.trim_start().strip_prefix("parameter")?;
        let (id, rest) = rest.split_once('"')?;
        let (name, numbers) = rest.split_once('"')?;
        let n: Vec<f32> = numbers.split_whitespace().map_while(|n| n.trim_end_matches('f').parse().ok()).collect();
        let (usual, least, most) = (*n.first()?, *n.get(1)?, *n.get(2)?);
        let step = n.get(3).copied().filter(|s| *s > 0.0).unwrap_or(((most - least) / 20.0).max(0.001));
        Some(Parameter { id: id.trim().into(), name: name.trim().into(), usual, least, most, step, value: usual })
    }

    /// Only a heading?
    pub fn is_label(&self) -> bool {
        self.least >= self.most
    }

    /// One step up or down, within its limits
    pub fn turn(&mut self, up: bool) {
        let steps = ((self.value - self.least) / self.step).round() + if up { 1.0 } else { -1.0 };
        self.value = (self.least + steps * self.step).clamp(self.least, self.most);
    }

    pub fn shown(&self) -> String {
        if (self.least, self.most, self.step) == (0.0, 1.0, 1.0) {
            return if self.value > 0.5 { t!("On") } else { t!("Off") }.into();
        }
        let digits = (0..4).find(|d| (self.step * 10f32.powi(*d)).fract().abs() < 0.001).unwrap_or(3) as usize;
        format!("{:.*}", digits, self.value)
    }
}

/// A shader, read but not yet in the graphics card
#[derive(Clone)]
pub struct Preset {
    passes: Vec<Pass>,
    images: Vec<Image>,
    pub parameters: Vec<Parameter>,
    /// The first passes are a cable then: see `with_cable`.
    cable: Option<Plugged>,
}

/// The cable, the system and whether it is a PAL one
#[derive(Clone)]
struct Plugged(Cable, String, bool);

impl Plugged {
    /// How many passes it has
    fn passes(&self) -> usize {
        if matches!(self.0, Cable::Rf | Cable::Composite) { 2 } else { 1 }
    }
}

/// A line of the signal: half as many points as samples. Those are about eight for each cycle of the colour.
const POINTS: u32 = 683;

impl Default for Preset {
    fn default() -> Preset {
        Preset { passes: Vec::new(), images: Vec::new(), parameters: Vec::new(), cable: None }
    }
}

impl Preset {
    /// Puts a cable before it: what follows gets what the TV makes of the signal, as if that was the game's picture.
    pub fn with_cable(mut self, cable: Cable, system: &str, pal: bool) -> Preset {
        let pass = |path: &str, scale: Scale| Pass {
            source: BUILT_IN.iter().find(|f| f.0 == path).map(|f| String::from_utf8_lossy(f.1).into_owned()).unwrap_or_default(),
            scale: (Some(scale), Some(Scale::Source(1.0))), linear: false, mipmaps: false, wrap: Wrap::Edge, srgb: false, float: false, alias: String::new(), count_mod: 0, feedback: false,
        };
        let plugged = Plugged(cable, system.into(), pal);
        let passes = if plugged.passes() == 2 { vec![pass("cable/signal.glsl", Scale::Absolute(POINTS)), pass("cable/tv.glsl", Scale::Absolute(2 * POINTS))] } else { vec![pass("cable/direct.glsl", Scale::Absolute(2 * POINTS))] };
        self.passes.splice(0..0, passes);
        self.cable = Some(plugged);
        self
    }
}

/// A texture that can be drawn into
struct Target {
    texture: glow::Texture,
    framebuffer: glow::Framebuffer,
    size: (u32, u32),
}

/// How a texture is read
type Sampling = (bool, bool, Wrap);

struct Stage {
    program: glow::Program,
    out: Option<Target>,
    /// Its last output, if it is the feedback pass
    before: Option<Target>,
}

/// A shader in the graphics card
pub struct Chain {
    pub preset: Preset,
    stages: Vec<Stage>,
    images: Vec<glow::Texture>,
    /// The game's picture as it came, and before it as many earlier ones as are asked for
    history: Vec<Target>,
    wanted_history: usize,
    frames: u32,
    es: bool,
}

/// Where the picture goes
pub struct Destination {
    pub framebuffer: Option<glow::Framebuffer>,
    /// As OpenGL has it: from the bottom left
    pub viewport: (i32, i32, i32, i32),
    /// Quarter turns counter-clockwise
    pub rotation: u32,
}

/// All of a picture, for a triangle strip: where, as parts of it, and the same place in the texture
const QUAD: [f32; 16] = [0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0];

/// Column by column
fn matrix(up_side_down: bool, rotation: u32) -> [f32; 16] {
    let y = if up_side_down { -1.0 } else { 1.0 };
    // Of the point (x, y) from 0 to 1: first to -1 to 1, with y as it should be, then round.
    let (sin, cos) = [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)][rotation as usize % 4];
    [2.0 * cos, 2.0 * sin, 0.0, 0.0, -2.0 * y * sin, 2.0 * y * cos, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -cos + y * sin, -sin - y * cos, 0.0, 1.0]
}

fn compile(gl: &glow::Context, source: &str, version: &str) -> Result<glow::Program, String> {
    // A file may say itself which version it needs.
    let own = source.lines().find(|l| l.trim_start().starts_with("#version")).map(str::trim);
    let version = if version.is_empty() { own.unwrap_or("") } else { version };
    // Some use numbers before they say how precise those are, which OpenGL ES may refuse. Nothing may
    // come before extensions.
    let precision = if version.contains(" es") && !source.contains("#extension") { "#ifdef GL_FRAGMENT_PRECISION_HIGH\nprecision highp float;\n#endif\n" } else { "" };
    let body: String = source.lines().map(|l| if l.trim_start().starts_with("#version") { "\n".into() } else { format!("{l}\n") }).collect();
    unsafe {
        let program = gl.create_program()?;
        for (kind, name) in [(glow::VERTEX_SHADER, "VERTEX"), (glow::FRAGMENT_SHADER, "FRAGMENT")] {
            let shader = gl.create_shader(kind)?;
            gl.shader_source(shader, &format!("{version}\n#define {name}\n#define PARAMETER_UNIFORM\n#define _HAS_ORIGINALASPECT_UNIFORMS\n{precision}{body}"));
            gl.compile_shader(shader);
            if !gl.get_shader_compile_status(shader) {
                let log = gl.get_shader_info_log(shader);
                gl.delete_shader(shader);
                gl.delete_program(program);
                return Err(log);
            }
            gl.attach_shader(program, shader);
            gl.delete_shader(shader);
        }
        for (place, name) in ["VertexCoord", "TexCoord", "COLOR", "LUTTexCoord", "OrigTexCoord", "PrevTexCoord", "PassPrevTexCoord"].iter().enumerate() {
            gl.bind_attrib_location(program, place as u32, name);
        }
        gl.link_program(program);
        if !gl.get_program_link_status(program) {
            let log = gl.get_program_info_log(program);
            gl.delete_program(program);
            return Err(log);
        }
        Ok(program)
    }
}

impl Target {
    fn new(gl: &glow::Context, size: (u32, u32), format: u32, (linear, mipmaps, wrap): Sampling, es: bool) -> Result<Target, String> {
        unsafe {
            let texture = gl.create_texture()?;
            gl.bind_texture(glow::TEXTURE_2D, Some(texture));
            let part = if matches!(format, glow::RGBA16F | glow::RGBA32F) { glow::FLOAT } else { glow::UNSIGNED_BYTE };
            gl.tex_image_2d(glow::TEXTURE_2D, 0, format as i32, size.0 as i32, size.1 as i32, 0, glow::RGBA, part, glow::PixelUnpackData::Slice(None));
            sample(gl, (linear, mipmaps, wrap), es);
            let framebuffer = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
            let target = Target { texture, framebuffer, size };
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                target.delete(gl);
                return Err(t!("cannot render to a {width}x{height} texture", width = size.0, height = size.1));
            }
            // Read before it is first drawn, if it is an earlier frame
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            Ok(target)
        }
    }

    fn delete(&self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_texture(self.texture);
        }
    }
}

/// For the bound texture
unsafe fn sample(gl: &glow::Context, (linear, mipmaps, wrap): Sampling, es: bool) {
    let far = match (linear, mipmaps) {
        (true, true) => glow::LINEAR_MIPMAP_LINEAR,
        (false, true) => glow::NEAREST_MIPMAP_NEAREST,
        (true, false) => glow::LINEAR,
        (false, false) => glow::NEAREST,
    };
    let wrap = match wrap {
        Wrap::Border if !es => glow::CLAMP_TO_BORDER,
        Wrap::Border | Wrap::Edge => glow::CLAMP_TO_EDGE,
        Wrap::Repeat => glow::REPEAT,
        Wrap::Mirror => glow::MIRRORED_REPEAT,
    };
    for (key, value) in [
        (glow::TEXTURE_MIN_FILTER, far), (glow::TEXTURE_MAG_FILTER, if linear { glow::LINEAR } else { glow::NEAREST }), (glow::TEXTURE_WRAP_S, wrap), (glow::TEXTURE_WRAP_T, wrap),
    ] {
        gl.tex_parameter_i32(glow::TEXTURE_2D, key, value as i32);
    }
}

impl Chain {
    /// `version`: the line that starts a shader in this context, or empty if any will do. With
    /// the window's context current.
    pub fn new(gl: &glow::Context, preset: Preset, version: &str, es: bool) -> Result<Chain, String> {
        let mut chain = Chain { stages: Vec::new(), images: Vec::new(), history: Vec::new(), wanted_history: 0, frames: 0, es, preset };
        let made = chain.build(gl, version);
        if let Err(e) = made {
            chain.delete(gl);
            return Err(e);
        }
        Ok(chain)
    }

    fn build(&mut self, gl: &glow::Context, version: &str) -> Result<(), String> {
        for (i, pass) in self.preset.passes.iter().enumerate() {
            let program = compile(gl, &pass.source, version).map_err(|e| format!("pass {}: {}", i + 1, e.trim()))?;
            self.stages.push(Stage { program, out: None, before: None });
            for n in 0..7 {
                let name = if n == 0 { "PrevTexture".into() } else { format!("Prev{n}Texture") };
                if unsafe { gl.get_uniform_location(program, &name) }.is_some() {
                    self.wanted_history = self.wanted_history.max(n + 1);
                }
            }
        }
        for image in &self.preset.images {
            unsafe {
                let texture = gl.create_texture()?;
                self.images.push(texture);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                let (w, h) = (image.size.0 as i32, image.size.1 as i32);
                gl.tex_image_2d(glow::TEXTURE_2D, 0, glow::RGBA as i32, w, h, 0, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&image.rgba)));
                sample(gl, (image.linear, image.mipmaps, image.wrap), self.es);
                if image.mipmaps {
                    gl.generate_mipmap(glow::TEXTURE_2D);
                }
            }
        }
        Ok(())
    }

    pub fn delete(&mut self, gl: &glow::Context) {
        for stage in self.stages.drain(..) {
            unsafe { gl.delete_program(stage.program) };
            stage.out.iter().chain(&stage.before).for_each(|t| t.delete(gl));
        }
        self.images.drain(..).for_each(|t| unsafe { gl.delete_texture(t) });
        self.history.drain(..).for_each(|t| t.delete(gl));
    }

    /// Makes room for the game's next picture, and returns what to draw it into, its first line at
    /// the bottom. `again`: it is the last one once more.
    pub fn input(&mut self, gl: &glow::Context, size: (u32, u32), again: bool) -> Result<glow::Framebuffer, String> {
        if self.history.first().is_some_and(|t| t.size != size) {
            self.history.drain(..).for_each(|t| t.delete(gl));
        }
        while self.history.len() <= self.wanted_history {
            let first = &self.preset.passes[0];
            self.history.push(Target::new(gl, size, glow::RGBA, (first.linear, first.mipmaps, first.wrap), self.es)?);
        }
        if !again {
            self.history.rotate_right(1);
        }
        Ok(self.history[0].framebuffer)
    }

    /// Puts what was drawn into `input` through the shader. `quad`: a buffer to use. Some: the
    /// result is only here yet, as its size is not that of the picture on the screen.
    pub fn draw(&mut self, gl: &glow::Context, quad: glow::Buffer, to: &Destination, again: bool) -> Result<Option<(glow::Texture, (u32, u32))>, String> {
        let (_, _, width, height) = to.viewport;
        let view = if to.rotation % 2 == 1 { (height as u32, width as u32) } else { (width as u32, height as u32) };
        if !again {
            self.frames = self.frames.wrapping_add(1);
        }
        let count = self.stages.len();
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(quad));
            let data: Vec<u8> = QUAD.iter().flat_map(|v| v.to_ne_bytes()).collect();
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, &data, glow::STREAM_DRAW);
            for (place, offset) in [(0, 0), (1, 8), (3, 8), (4, 8), (5, 8), (6, 8)] {
                gl.enable_vertex_attrib_array(place);
                gl.vertex_attrib_pointer_f32(place, 2, glow::FLOAT, false, 16, offset);
            }
            gl.vertex_attrib_4_f32(2, 1.0, 1.0, 1.0, 1.0);
        }
        let mut result = Ok(None);
        let mut from = self.history[0].size;
        for i in 0..count {
            let pass = &self.preset.passes[i];
            let last = i + 1 == count;
            let usual = if last { Scale::Viewport(1.0) } else { Scale::Source(1.0) };
            let size = (pass.scale.0.unwrap_or(usual).of(from.0, view.0), pass.scale.1.unwrap_or(usual).of(from.1, view.1));
            // Straight to the screen, unless it is to be scaled again there
            let direct = last && size == view && !pass.feedback;
            if !direct {
                let next = self.preset.passes.get(i + 1);
                let sampling = next.map_or((true, false, Wrap::Edge), |n| (n.linear, n.mipmaps, n.wrap));
                let format = match (pass.float, pass.srgb, self.es) {
                    (true, _, false) => glow::RGBA32F,
                    (_, true, false) => glow::SRGB8_ALPHA8,
                    _ => glow::RGBA,
                };
                let stage = &mut self.stages[i];
                if stage.out.as_ref().is_some_and(|t| t.size != size) {
                    stage.out.take().iter().chain(&stage.before.take()).for_each(|t| t.delete(gl));
                }
                if pass.feedback && !again {
                    std::mem::swap(&mut stage.out, &mut stage.before);
                }
                for target in [&mut stage.out].into_iter().chain(pass.feedback.then_some(&mut stage.before)) {
                    if target.is_none() {
                        match Target::new(gl, size, format, sampling, self.es) {
                            Ok(new) => *target = Some(new),
                            Err(e) => result = Err(e),
                        }
                    }
                }
                if result.is_err() {
                    break;
                }
            }
            unsafe {
                let out = self.stages[i].out.as_ref().filter(|_| !direct);
                gl.bind_framebuffer(glow::FRAMEBUFFER, out.map_or(to.framebuffer, |t| Some(t.framebuffer)));
                let (x, y) = if direct { (to.viewport.0, to.viewport.1) } else { (0, 0) };
                let (w, h) = if direct { (width, height) } else { (size.0 as i32, size.1 as i32) };
                gl.viewport(x, y, w, h);
                let encode = !direct && pass.srgb && !self.es;
                if encode {
                    gl.enable(glow::FRAMEBUFFER_SRGB);
                }
                gl.use_program(Some(self.stages[i].program));
                self.set_uniforms(gl, i, from, size, if direct { matrix(true, to.rotation) } else { matrix(false, 0) });
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, 4);
                if encode {
                    gl.disable(glow::FRAMEBUFFER_SRGB);
                }
                if let Some(out) = self.stages[i].out.as_ref().filter(|_| last && !direct) {
                    result = Ok(Some((out.texture, out.size)));
                }
            }
            from = size;
        }
        unsafe {
            for place in 2..7 {
                gl.disable_vertex_attrib_array(place);
            }
            gl.active_texture(glow::TEXTURE0);
        }
        result
    }

    unsafe fn set_uniforms(&self, gl: &glow::Context, i: usize, from: (u32, u32), to: (u32, u32), mvp: [f32; 16]) {
        let program = self.stages[i].program;
        let at = |name: &str| gl.get_uniform_location(program, name);
        gl.uniform_matrix_4_f32_slice(at("MVPMatrix").as_ref(), false, &mvp);
        gl.uniform_1_i32(at("FrameDirection").as_ref(), 1);
        let modulo = self.preset.passes[i].count_mod;
        gl.uniform_1_i32(at("FrameCount").as_ref(), if modulo > 0 { self.frames % modulo } else { self.frames & 0x7fff_ffff } as i32);
        gl.uniform_2_f32(at("OutputSize").as_ref(), to.0 as f32, to.1 as f32);
        gl.uniform_2_f32(at("FinalViewportSize").as_ref(), to.0 as f32, to.1 as f32);
        for p in &self.preset.parameters {
            gl.uniform_1_f32(at(&p.id).as_ref(), p.value);
        }
        let sizes = |name: &str, size: (u32, u32)| {
            for what in ["TextureSize", "InputSize"] {
                gl.uniform_2_f32(at(&format!("{name}{what}")).as_ref(), size.0 as f32, size.1 as f32);
            }
        };
        // The first texture is what goes in, whatever a shader calls that: where nothing is said it reads the first.
        gl.active_texture(glow::TEXTURE0);
        if let Some(input) = if i == 0 { Some(&self.history[0]) } else { self.stages[i - 1].out.as_ref() } {
            gl.bind_texture(glow::TEXTURE_2D, Some(input.texture));
            if self.preset.passes[i].mipmaps {
                gl.generate_mipmap(glow::TEXTURE_2D);
            }
        }
        gl.uniform_1_i32(at("Texture").as_ref(), 0);
        let mut unit = 1;
        let mut texture = |name: &str, texture: glow::Texture, mipmaps: bool| {
            if let Some(place) = at(name) {
                gl.active_texture(glow::TEXTURE0 + unit);
                gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                if mipmaps {
                    gl.generate_mipmap(glow::TEXTURE_2D);
                }
                gl.uniform_1_i32(Some(&place), unit as i32);
                unit += 1;
            }
        };
        let output = |pass: usize| self.stages[pass].out.as_ref();
        // What comes after a cable does not know of it.
        let skipped = self.preset.cable.as_ref().map(Plugged::passes).filter(|n| i >= *n).unwrap_or(0);
        let original = if skipped > 0 { output(skipped - 1).unwrap_or(&self.history[0]) } else { &self.history[0] };
        if let Some(Plugged(cable, system, pal)) = self.preset.cable.as_ref().filter(|c| i < c.passes()) {
            let signal = cable::signal(system, original.size, *pal);
            for (name, value) in [
                ("CABLE", *cable as u32 as f32), ("CABLE_CYCLES", signal.cycles), ("CABLE_LINE", signal.line), ("CABLE_FRAME", signal.start(self.frames)), ("CABLE_ROWS", signal.rows as f32),
                ("CABLE_PAL", *pal as u32 as f32), ("CABLE_CELL", signal.cell(original.size.0)),
            ] {
                gl.uniform_1_f32(at(name).as_ref(), value);
            }
            let step = signal.cycles / (2 * POINTS) as f32;
            gl.uniform_2_f32_slice(at("CABLE_REACH").as_ref(), &signal.smears(step));
            gl.uniform_3_f32_slice(at("CABLE_REACHES").as_ref(), &signal.reaches(*cable));
            if let Some(place) = at("CABLE_FILTER") {
                gl.uniform_3_f32_slice(Some(&place), cable::filter(*cable, step)[cable::MIDDLE..].as_flattened());
            }
        }
        sizes("", from);
        texture("OrigTexture", original.texture, false);
        sizes("Orig", original.size);
        for (n, old) in self.history.iter().skip(1).enumerate() {
            let name = if n == 0 { "Prev".into() } else { format!("Prev{n}") };
            texture(&format!("{name}Texture"), old.texture, false);
            sizes(&name, old.size);
        }
        for pass in skipped..i {
            let Some(out) = output(pass) else { continue };
            let alias = &self.preset.passes[pass].alias;
            for name in [format!("Pass{}", pass - skipped + 1), format!("PassPrev{}", i - pass), alias.clone()].iter().filter(|n| !n.is_empty()) {
                texture(&format!("{name}Texture"), out.texture, false);
                sizes(name, out.size);
            }
        }
        texture(&format!("PassPrev{}Texture", i - skipped + 1), original.texture, false);
        sizes(&format!("PassPrev{}", i - skipped + 1), original.size);
        for before in self.stages.iter().filter_map(|s| s.before.as_ref()) {
            texture("FeedbackTexture", before.texture, false);
            sizes("Feedback", before.size);
        }
        for (image, spec) in self.images.iter().zip(&self.preset.images) {
            texture(&spec.name, *image, false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library() -> Library {
        Library { folder: PathBuf::from("/nonexistent") }
    }

    #[test]
    fn built_in_ones_are_complete() {
        for (id, ..) in NAMES {
            let preset = library().load(id).unwrap_or_else(|e| panic!("{id}: {e}"));
            assert!(preset.passes.iter().all(|p| p.source.contains("VERTEX")), "{id}");
        }
        assert_eq!(BUILT_IN.iter().filter(|f| f.0.ends_with(".glslp")).count(), NAMES.len());
        let newpixie = library().load("crt/newpixie-crt").unwrap();
        assert_eq!(newpixie.parameters.iter().find(|p| p.name == "Interference").unwrap().value, 1.0);
        assert!(newpixie.passes[0].feedback && newpixie.images[0].wrap == Wrap::Border);
    }

    /// An OpenGL context without a window, through EGL
    fn context(es: bool) -> Option<glow::Context> {
        use std::ffi::{c_char, c_int, c_void};
        type Get = unsafe extern "C" fn(*const c_char) -> *const c_void;
        unsafe {
            let egl = Box::leak(Box::new(libloading::Library::new("libEGL.so.1").ok()?));
            let get: libloading::Symbol<Get> = egl.get(b"eglGetProcAddress\0").ok()?;
            let platform: unsafe extern "C" fn(u32, *mut c_void, *const c_int) -> *mut c_void = std::mem::transmute(get(c"eglGetPlatformDisplayEXT".as_ptr()));
            let init: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> u32> = egl.get(b"eglInitialize\0").ok()?;
            let bind: libloading::Symbol<unsafe extern "C" fn(u32) -> u32> = egl.get(b"eglBindAPI\0").ok()?;
            let create: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *const c_int) -> *mut c_void> = egl.get(b"eglCreateContext\0").ok()?;
            let current: libloading::Symbol<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void, *mut c_void) -> u32> = egl.get(b"eglMakeCurrent\0").ok()?;
            let none = std::ptr::null_mut();
            // EGL_PLATFORM_SURFACELESS_MESA, EGL_OPENGL_ES_API, EGL_OPENGL_API
            let display = platform(0x31DD, none, std::ptr::null());
            if display.is_null() || init(display, std::ptr::null_mut(), std::ptr::null_mut()) == 0 || bind(if es { 0x30A0 } else { 0x30A2 }) == 0 {
                return None;
            }
            let context = create(display, none, none, if es { [0x3098, 3, 0x3038] } else { [0x3038; 3] }.as_ptr());
            (!context.is_null() && current(display, none, none, context) != 0).then(|| glow::Context::from_loader_function_cstr(|name| get(name.as_ptr())))
        }
    }

    /// The cable's shaders as they are now, not as they were when this was built
    fn as_now(preset: &mut Preset) {
        let files: &[&str] = if preset.cable.as_ref().unwrap().passes() == 2 { &["signal", "tv"] } else { &["direct"] };
        for (pass, file) in preset.passes.iter_mut().zip(files) {
            pass.source = std::fs::read_to_string(format!("assets/shaders/cable/{file}.glsl")).unwrap();
        }
    }

    /// Shows pictures through cables and shaders: RFE_LOOK has a line for each, "IN.png OUT.png SYSTEM CABLE SHADER WIDTH
    /// HEIGHT FRAMES", with "-" for no cable or no shader, and "+pal" after the system for PAL.
    #[test]
    #[ignore = "needs pictures and OpenGL"]
    fn look() {
        // As on Android
        let es = std::env::var_os("RFE_LOOK_ES").is_some();
        let gl = context(es).expect("OpenGL");
        for line in std::fs::read_to_string(std::env::var("RFE_LOOK").unwrap()).unwrap().lines() {
            let w: Vec<&str> = line.split('\t').collect();
            let (size, frames) = ((w[5].parse().unwrap(), w[6].parse().unwrap()), w[7].parse::<u32>().unwrap());
            let picture = image::open(w[0]).unwrap().into_rgba8();
            let (pal, system) = (w[2].ends_with("+pal"), w[2].trim_end_matches("+pal"));
            let mut preset = if w[4] == "-" { Preset::default() } else { library().load(w[4]).unwrap() };
            if let Some(cable) = Cable::of(w[3]) {
                preset = preset.with_cable(cable, system, pal);
                as_now(&mut preset);
            }
            let out = if preset.passes.is_empty() { image::imageops::resize(&picture, size.0, size.1, image::imageops::FilterType::Nearest) } else { through(&gl, es, preset, &picture, size, frames) };
            out.save(w[1]).unwrap();
        }
    }

    /// The last of so many frames of the same picture. Each of them counts as much as the last if it has no shader after the
    /// cable: that is what an eye sees.
    fn through(gl: &glow::Context, es: bool, preset: Preset, picture: &image::RgbaImage, size: (u32, u32), frames: u32) -> image::RgbaImage {
        unsafe {
            if let Ok(vao) = gl.create_vertex_array() {
                gl.bind_vertex_array(Some(vao));
            }
            let quad = gl.create_buffer().unwrap();
            let to = Target::new(gl, size, glow::RGBA, (true, false, Wrap::Edge), es).unwrap();
            let mut chain = Chain::new(gl, preset, if es { "#version 300 es" } else { "" }, es).unwrap();
            let mut sum = vec![0u32; (size.0 * size.1 * 4) as usize];
            for _ in 0..frames {
                let input = chain.input(gl, picture.dimensions(), false).unwrap();
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(input));
                gl.bind_texture(glow::TEXTURE_2D, Some(chain.history[0].texture));
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, picture.width() as i32, picture.height() as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(picture.as_raw())));
                let out = chain.draw(gl, quad, &Destination { framebuffer: Some(to.framebuffer), viewport: (0, 0, size.0 as i32, size.1 as i32), rotation: 0 }, false).unwrap();
                let flipped = out.is_none();
                if let Some((texture, from)) = out {
                    let fb = gl.create_framebuffer().unwrap();
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fb));
                    gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(texture), 0);
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(to.framebuffer));
                    gl.blit_framebuffer(0, 0, from.0 as i32, from.1 as i32, 0, 0, size.0 as i32, size.1 as i32, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                    gl.delete_framebuffer(fb);
                }
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(to.framebuffer));
                let mut pixels = vec![0u8; sum.len()];
                gl.read_pixels(0, 0, size.0 as i32, size.1 as i32, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixels)));
                if flipped {
                    let line = size.0 as usize * 4;
                    pixels = pixels.chunks_exact(line).rev().flatten().copied().collect();
                }
                sum.iter_mut().zip(pixels).for_each(|(s, p)| *s += p as u32);
            }
            chain.delete(gl);
            to.delete(gl);
            gl.delete_buffer(quad);
            image::RgbaImage::from_raw(size.0, size.1, sum.into_iter().map(|s| (s / frames) as u8).collect()).unwrap()
        }
    }

    /// What shaders cost: milliseconds of the graphics card for a frame
    #[test]
    #[ignore = "needs OpenGL"]
    fn cost() {
        let gl = context(false).expect("OpenGL");
        unsafe {
            println!("{}", gl.get_parameter_string(glow::RENDERER));
            if let Ok(vao) = gl.create_vertex_array() {
                gl.bind_vertex_array(Some(vao));
            }
            let quad = gl.create_buffer().unwrap();
            for (shader, cable, system, from, pal) in [
                ("-", "composite", "megadrive", (320, 224), false), ("-", "composite", "megadrive", (320, 224), true), ("-", "svideo", "psx", (320, 240), false), ("-", "rgb", "snes", (256, 224), false),
                ("-", "composite", "psx", (640, 480), false), ("crt/zfast-crt", "-", "snes", (256, 224), false), ("crt/crt-pi", "-", "snes", (256, 224), false), ("crt/crt-geom", "-", "snes", (256, 224), false),
                ("crt/crt-lottes", "-", "snes", (256, 224), false), ("crt/newpixie-crt", "-", "snes", (256, 224), false), ("crt/bcdi-crt", "-", "snes", (256, 224), false),
            ] {
                let size = (1920, 1080);
                let to = Target::new(&gl, size, glow::RGBA, (true, false, Wrap::Edge), false).unwrap();
                let mut preset = if shader == "-" { Preset::default() } else { library().load(shader).unwrap() };
                if let Some(cable) = Cable::of(cable) {
                    preset = preset.with_cable(cable, system, pal);
                    as_now(&mut preset);
                }
                let mut chain = Chain::new(&gl, preset, "", false).unwrap();
                let mut all = Vec::new();
                for n in 0..120 {
                    chain.input(&gl, from, false).unwrap();
                    gl.finish();
                    let begun = std::time::Instant::now();
                    for _ in 0..4 {
                        chain.draw(&gl, quad, &Destination { framebuffer: Some(to.framebuffer), viewport: (0, 0, 1920, 1080), rotation: 0 }, false).unwrap();
                    }
                    gl.finish();
                    if n >= 40 {
                        all.push(begun.elapsed().as_secs_f64() * 250.0);
                    }
                }
                all.sort_by(f64::total_cmp);
                println!("{shader:20} {cable:10} {from:?} pal {pal}: {:.3} ms", all[all.len() / 2]);
                chain.delete(&gl);
                to.delete(&gl);
            }
        }
    }

    #[test]
    fn order() {
        let first = |system| library().list(system)[0].id.clone();
        assert_eq!((first("snes"), first("gb"), first("gg")), ("crt/newpixie-crt".into(), "handheld/gameboy".into(), "handheld/gameboy".into()));
        assert_eq!((first("psp"), first("nds")), ("handheld/lcd1x_psp".into(), "handheld/lcd1x_nds".into()));
        assert_eq!(library().list("snes").len(), NAMES.len());
    }

    #[test]
    fn reading_presets() {
        let s = settings("# no\nshaders = \"2\" # two\nalias0 = \"\"\nscale0 = 1.5 \nshader0=a b\n");
        assert_eq!((s["shaders"].as_str(), s["alias0"].as_str(), s["scale0"].as_str(), s["shader0"].as_str(), s.len()), ("2", "", "1.5", "a", 4));
        assert_eq!(beside("crt/x.glslp", "../stock.glsl"), "stock.glsl");
        assert_eq!(beside("crt/x.glslp", "./shaders\\y.glsl"), "crt/shaders/y.glsl");
        assert_eq!((Scale::Source(2.0).of(256, 900), Scale::Viewport(0.5).of(256, 900), Scale::Absolute(7).of(1, 1)), (512, 450, 7));
    }

    #[test]
    fn editing() {
        let folder = std::env::temp_dir().join(format!("rfe-recipes-{}", std::process::id()));
        let mine = Library { folder: folder.clone() };
        // Every preset is the same after it was written somewhere else.
        for (id, ..) in NAMES {
            mine.save("custom/x", &mine.recipe(id).unwrap()).unwrap();
            assert_eq!(mine.recipe("custom/x").unwrap(), mine.recipe(id).unwrap(), "{id}");
            let [a, b] = [id, "custom/x"].map(|i| mine.load(i).unwrap());
            assert!(a.parameters == b.parameters && a.images.len() == b.images.len() && a.passes.iter().zip(&b.passes).all(|(a, b)| a.source == b.source && a.scale == b.scale && a.linear == b.linear));
        }
        let mut r = mine.recipe("crt/crt-pi").unwrap();
        let alone = r.len();
        r.append(mine.recipe("crt/newpixie-crt").unwrap());
        assert_eq!((r.len(), r.feedback(), r.names("textures")), (alone + 4, Some(alone), vec!["frametexture".to_string()]));
        r.remove(0);
        assert_eq!((r.feedback(), r.shader(alone - 1)), (Some(alone - 1), "crt/shaders/newpixie/accumulate"));
        r.set_scale(0, Some(3));
        r.set_linear(0, Some(false));
        assert_eq!((r.scale(0), r.linear(0), r.scale(r.len() - 1)), (Some(Ok(3)), Some(false), Some(Err("viewport".into()))));
        r.set_scale(0, None);
        r.set_linear(0, None);
        assert_eq!((r.scale(0), r.linear(0)), (None, None));
        r.set_shader(99, "crt/shaders/crt-pi");
        let mut p = mine.load("crt/newpixie-crt").unwrap().parameters;
        p[0].value = p[0].most;
        r.bake(&p[..1]);
        mine.save("Mine", &r).unwrap();
        let read = mine.load("Mine").unwrap();
        assert_eq!((read.passes.len(), read.parameters.iter().find(|q| q.id == p[0].id).unwrap().usual), (r.len(), p[0].most));
        assert!(mine.list("snes").iter().any(|e| e.id == "Mine") && mine.files().contains(&"crt/shaders/newpixie/accumulate".to_string()));
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn parameters() {
        let mut p = Parameter::parse(r#"#pragma parameter curvature "Curvature " 2.0 0.0001 4.0 0.25"#).unwrap();
        assert_eq!((p.id.as_str(), p.name.as_str(), p.shown().as_str()), ("curvature", "Curvature", "2.00"));
        (0..99).for_each(|_| p.turn(true));
        assert_eq!(p.value, 4.0);
        p.turn(false);
        assert_eq!(p.shown(), "3.75");
        let switch = Parameter::parse("#pragma parameter a \"A\" 1.0 0.0 1.0 1.0").unwrap();
        assert_eq!(switch.shown(), "On");
        assert!(Parameter::parse("#pragma parameter h \"== Heading ==\" 0 0 0 0").unwrap().is_label());
        assert!(Parameter::parse("uniform float a;").is_none());
    }

    #[test]
    fn turning() {
        // Where the picture's top left corner ends up
        let corner = |m: [f32; 16]| (m[12], m[13]);
        assert_eq!(corner(matrix(false, 0)), (-1.0, -1.0));
        assert_eq!(corner(matrix(true, 0)), (-1.0, 1.0));
        assert_eq!(corner(matrix(true, 1)), (-1.0, -1.0));
        assert_eq!(corner(matrix(true, 2)), (1.0, -1.0));
    }
}

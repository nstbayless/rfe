//! The device's camera, through SDL, and QR codes that are held up to it.
use crate::webpad::Image;
use sdl3_sys::everything as sys;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};

pub struct Camera {
    raw: *mut sys::SDL_Camera,
    /// To the thread that looks for a code. It only gets one when it is done with the last.
    look: SyncSender<Image>,
    found: Receiver<String>,
}

fn error() -> String {
    unsafe { std::ffi::CStr::from_ptr(sys::SDL_GetError()) }.to_string_lossy().into_owned()
}

/// What a QR code in this picture says
pub fn read_code(picture: &Image) -> Option<String> {
    let (width, height) = (picture.size.0 as usize, picture.size.1 as usize);
    let light = |x: usize, y: usize| picture.pixels.get((y * width + x) * 4..).map_or(0, |p| ((p[0] as u32 * 77 + p[1] as u32 * 150 + p[2] as u32 * 29) >> 8) as u8);
    let mut prepared = rqrr::PreparedImage::prepare_from_greyscale(width, height, light);
    prepared.detect_grids().into_iter().find_map(|g| g.decode().ok()).map(|(_, text)| text)
}

impl Camera {
    pub fn open() -> Result<Camera, String> {
        if !unsafe { sys::SDL_InitSubSystem(sys::SDL_INIT_CAMERA) } {
            return Err(error());
        }
        let raw = unsafe {
            let mut count = 0;
            let list = sys::SDL_GetCameras(&mut count);
            let all: Vec<sys::SDL_CameraID> = if list.is_null() { Vec::new() } else { (0..count as usize).map(|i| *list.add(i)).collect() };
            sys::SDL_free(list.cast());
            // On a phone the one on the back
            let best = all.iter().find(|c| sys::SDL_GetCameraPosition(**c) == sys::SDL_CAMERA_POSITION_BACK_FACING).or(all.first());
            let wanted = sys::SDL_CameraSpec { width: 1280, height: 720, framerate_numerator: 30, framerate_denominator: 1, ..Default::default() };
            best.map(|c| sys::SDL_OpenCamera(*c, &wanted))
        };
        let problem = match raw {
            Some(raw) if !raw.is_null() => {
                let (look, pictures) = sync_channel::<Image>(1);
                let (out, found) = sync_channel(4);
                std::thread::spawn(move || {
                    for picture in pictures {
                        // Its author's asserts are not to end rfe.
                        let text = std::panic::catch_unwind(|| read_code(&picture)).ok().flatten();
                        if text.is_some_and(|t| out.send(t).is_err()) {
                            return;
                        }
                    }
                });
                return Ok(Camera { raw, look, found });
            }
            Some(_) => error(),
            None => t!("No camera was found.").into(),
        };
        unsafe { sys::SDL_QuitSubSystem(sys::SDL_INIT_CAMERA) };
        Err(problem)
    }

    /// The newest picture, if there is one. Err: the user does not allow it.
    pub fn picture(&mut self) -> Result<Option<Image>, String> {
        let state = unsafe { sys::SDL_GetCameraPermissionState(self.raw) };
        if state == sys::SDL_CAMERA_PERMISSION_STATE_DENIED {
            return Err(t!("The camera may not be used. Allow it in the system's settings.").into());
        }
        if state != sys::SDL_CAMERA_PERMISSION_STATE_APPROVED {
            return Ok(None);
        }
        let mut when = 0;
        let image = unsafe {
            let raw = sys::SDL_AcquireCameraFrame(self.raw, &mut when);
            if raw.is_null() {
                return Ok(None);
            }
            // On phones it is on its side.
            let turned = sys::SDL_GetFloatProperty(sys::SDL_GetSurfaceProperties(raw), sys::SDL_PROP_SURFACE_ROTATION_FLOAT, 0.0);
            let rgba = sys::SDL_ConvertSurface(raw, sys::SDL_PIXELFORMAT_RGBA32);
            sys::SDL_ReleaseCameraFrame(self.raw, raw);
            let Some(s) = rgba.as_ref() else { return Ok(None) };
            let (width, height, pitch) = (s.w as usize, s.h as usize, s.pitch as usize);
            let all = std::slice::from_raw_parts(s.pixels.cast::<u8>(), pitch * height);
            let pixels = all.chunks_exact(pitch).flat_map(|l| &l[..width * 4]).copied().collect();
            sys::SDL_DestroySurface(rgba);
            turn(Image { size: (width as u32, height as u32), pixels }, turned)
        };
        let _ = self.look.try_send(image.clone());
        Ok(Some(image))
    }

    pub fn code(&self) -> Option<String> {
        self.found.try_recv().ok()
    }
}

/// By quarters, clockwise
fn turn(image: Image, degrees: f32) -> Image {
    let (w, h) = (image.size.0 as usize, image.size.1 as usize);
    let quarters = ((degrees / 90.0).round() as i32).rem_euclid(4);
    if quarters == 0 {
        return image;
    }
    let (wide, high) = if quarters == 2 { (w, h) } else { (h, w) };
    let mut pixels = Vec::with_capacity(image.pixels.len());
    for y in 0..high {
        for x in 0..wide {
            let (from_x, from_y) = match quarters { 1 => (y, h - 1 - x), 2 => (w - 1 - x, h - 1 - y), _ => (w - 1 - y, x) };
            pixels.extend_from_slice(&image.pixels[(from_y * w + from_x) * 4..][..4]);
        }
    }
    Image { size: (wide as u32, high as u32), pixels }
}

impl Drop for Camera {
    fn drop(&mut self) {
        unsafe {
            sys::SDL_CloseCamera(self.raw);
            sys::SDL_QuitSubSystem(sys::SDL_INIT_CAMERA);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_code_is_read_whichever_way_it_is_held() {
        let text = "http://192.168.178.23:5139/";
        let code = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).unwrap();
        let (side, dot) = (code.size() + 8, 6);
        let size = ((side * dot) as u32, (side * dot) as u32 + 20);
        let dark = |x: i32, y: i32| code.get_module(x / dot - 4, y / dot - 4);
        let pixels = (0..size.1 as i32).flat_map(|y| (0..size.0 as i32).map(move |x| (x, y))).flat_map(|(x, y)| if dark(x, y) { [20, 20, 30, 255] } else { [230, 220, 225, 255] }).collect();
        let picture = Image { size, pixels };
        for degrees in [0.0, 90.0, 180.0, 270.0] {
            assert_eq!(read_code(&turn(picture.clone(), degrees)).as_deref(), Some(text), "{degrees}");
        }
        assert_eq!(turn(picture.clone(), 90.0).size, (size.1, size.0));
        assert_eq!(read_code(&Image { size: (40, 40), pixels: vec![90; 6400] }), None);
    }
}

//! Only with the feature "fake-pads": gamepads that do what a file says, to try things without real
//! ones. $RFE_FAKE_PADS names it; lines may be added while the program runs:
//! `add VENDOR PRODUCT NAME` (hexadecimal ids), `btn PAD BUTTON 0|1`, `axis PAD AXIS VALUE`, `rename PAD`,
//! `remove PAD`.
use sdl3_sys::everything as sys;
use std::cell::RefCell;
use std::ffi::CString;

thread_local!(static PADS: RefCell<(usize, Vec<(sys::SDL_JoystickID, *mut sys::SDL_Joystick)>)> = const { RefCell::new((0, Vec::new())) });

pub fn step() {
    let Some(text) = std::env::var_os("RFE_FAKE_PADS").and_then(|f| std::fs::read_to_string(f).ok()) else { return };
    PADS.with_borrow_mut(|(read, pads)| {
        let whole = text.rfind('\n').map_or(0, |i| i + 1);
        for line in text.get(*read..whole).unwrap_or("").lines() {
            let words: Vec<&str> = line.split(' ').collect();
            let number = |i: usize| words.get(i).and_then(|w| w.parse::<i32>().ok()).unwrap_or(0);
            let id = |i: usize| words.get(i).and_then(|w| u16::from_str_radix(w, 16).ok()).unwrap_or(0);
            if words[0] == "add" {
                let name = CString::new(words[3..].join(" ")).unwrap_or_default().into_raw(); // SDL may keep it
                let kind = sys::SDL_JOYSTICK_TYPE_GAMEPAD.0 as u16;
                let desc = sys::SDL_VirtualJoystickDesc { r#type: kind, vendor_id: id(1), product_id: id(2), naxes: 6, nbuttons: 20, name, ..Default::default() };
                unsafe {
                    let which = sys::SDL_AttachVirtualJoystick(&desc);
                    let pad = sys::SDL_OpenJoystick(which);
                    for trigger in [4, 5] {
                        sys::SDL_SetJoystickVirtualAxis(pad, trigger, i16::MIN);
                    }
                    pads.push((which, pad));
                }
                continue;
            }
            let Some((which, pad)) = pads.get(number(1) as usize).copied() else { continue };
            unsafe {
                match words[0] {
                    "btn" => sys::SDL_SetJoystickVirtualButton(pad, number(2), number(3) != 0),
                    // As when Steam has said what its copy stands for
                    "rename" => {
                        let mut e = sys::SDL_Event::default();
                        e.gdevice.r#type = sys::SDL_EVENT_GAMEPAD_STEAM_HANDLE_UPDATED;
                        e.gdevice.which = which;
                        sys::SDL_PushEvent(&mut e)
                    }
                    "axis" => sys::SDL_SetJoystickVirtualAxis(pad, number(2), number(3) as i16),
                    _ => sys::SDL_DetachVirtualJoystick(which),
                };
            }
        }
        *read = whole;
    });
}

/// What SDL's virtual gamepads cannot say of themselves: a name with "steam" comes through Steam
/// Input, one with "bt" is on Bluetooth, and one with "usb" on USB.
pub fn pretend(host: &mut crate::input::Host, name: &str) {
    use crate::input::Bus;
    host.steams = name.contains("steam");
    if name.contains("bt") {
        host.bus = Bus::Bluetooth;
    } else if name.contains("usb") {
        host.bus = Bus::Usb;
    }
}

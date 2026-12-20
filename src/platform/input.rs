//! uinput virtual keyboard + absolute pointer. Works under every display
//! server (X11, GNOME, KDE, Hyprland, Sway...) because events enter at the
//! kernel level. Needs write access to /dev/uinput (see `natro setup`).

use super::{Button, Input, Rect};
use anyhow::{Context, Result};
use evdev::uinput::{VirtualDevice, VirtualDeviceBuilder};
use evdev::{AbsInfo, AbsoluteAxisType, AttributeSet, EventType, InputEvent, Key, RelativeAxisType, UinputAbsSetup};

pub const DEVICE_NAME: &str = "natro-linux virtual input";

pub struct Uinput {
    kbd: VirtualDevice,
    ptr: VirtualDevice,
    bounds: Rect,
}

impl Uinput {
    pub fn new(bounds: Rect) -> Result<Self> {
        let mut keys = AttributeSet::<Key>::new();
        for code in 1u16..=248 {
            keys.insert(Key::new(code));
        }
        let kbd = VirtualDeviceBuilder::new()
            .context("opening /dev/uinput (run `natro setup` or add yourself to the input group)")?
            .name(&format!("{DEVICE_NAME} keyboard"))
            .with_keys(&keys)?
            .build()?;

        let mut btns = AttributeSet::<Key>::new();
        btns.insert(Key::BTN_LEFT);
        btns.insert(Key::BTN_RIGHT);
        btns.insert(Key::BTN_MIDDLE);
        let mut rel = AttributeSet::<RelativeAxisType>::new();
        rel.insert(RelativeAxisType::REL_WHEEL);
        let ax = AbsInfo::new(0, 0, bounds.w.max(1) - 1, 0, 0, 1);
        let ay = AbsInfo::new(0, 0, bounds.h.max(1) - 1, 0, 0, 1);
        let ptr = VirtualDeviceBuilder::new()?
            .name(&format!("{DEVICE_NAME} pointer"))
            .with_keys(&btns)?
            .with_relative_axes(&rel)?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_X, ax))?
            .with_absolute_axis(&UinputAbsSetup::new(AbsoluteAxisType::ABS_Y, ay))?
            .build()?;
        // give the compositor/udev a moment to pick the devices up
        std::thread::sleep(std::time::Duration::from_millis(300));
        Ok(Uinput { kbd, ptr, bounds })
    }
}

impl Input for Uinput {
    fn name(&self) -> String {
        "uinput".into()
    }
    fn key(&mut self, code: u16, down: bool) -> Result<()> {
        self.kbd.emit(&[InputEvent::new(EventType::KEY, code, down as i32)])?;
        Ok(())
    }
    fn move_to(&mut self, x: i32, y: i32) -> Result<()> {
        let ax = (x - self.bounds.x).clamp(0, self.bounds.w - 1);
        let ay = (y - self.bounds.y).clamp(0, self.bounds.h - 1);
        self.ptr.emit(&[
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_X.0, ax),
            InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_Y.0, ay),
        ])?;
        Ok(())
    }
    fn button(&mut self, b: Button, down: bool) -> Result<()> {
        let k = match b {
            Button::Left => Key::BTN_LEFT,
            Button::Right => Key::BTN_RIGHT,
            Button::Middle => Key::BTN_MIDDLE,
        };
        self.ptr.emit(&[InputEvent::new(EventType::KEY, k.code(), down as i32)])?;
        Ok(())
    }
    fn wheel(&mut self, clicks: i32) -> Result<()> {
        self.ptr.emit(&[InputEvent::new(EventType::RELATIVE, RelativeAxisType::REL_WHEEL.0, clicks)])?;
        Ok(())
    }
}

/// Input that does nothing (dry runs / tests).
pub struct NullInput;
impl Input for NullInput {
    fn name(&self) -> String {
        "null".into()
    }
    fn key(&mut self, _: u16, _: bool) -> Result<()> {
        Ok(())
    }
    fn move_to(&mut self, _: i32, _: i32) -> Result<()> {
        Ok(())
    }
    fn button(&mut self, _: Button, _: bool) -> Result<()> {
        Ok(())
    }
    fn wheel(&mut self, _: i32) -> Result<()> {
        Ok(())
    }
}

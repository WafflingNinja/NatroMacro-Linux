//! Test fixture: an X11 window that looks enough like Bee Swarm Simulator for
//! the macro's detection code, and logs every key it receives.
//! Used by tests/e2e_x11.sh under Xvfb.

use x11rb::connection::Connection;
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::wrapper::ConnectionExt as _;

#[path = "../src/vision.rs"]
#[allow(dead_code)]
mod vision;

const W: u16 = 1280;
const H: u16 = 720;
const OFFSET_Y: i32 = 30; // fake BSS UI offset

fn blit(canvas: &mut [u32], img: &vision::Image, x: i32, y: i32) {
    for yy in 0..img.h as i32 {
        for xx in 0..img.w as i32 {
            let p = img.get(xx as u32, yy as u32);
            if p >> 24 == 0 {
                continue;
            }
            let (cx, cy) = (x + xx, y + yy);
            if cx >= 0 && cy >= 0 && cx < W as i32 && cy < H as i32 {
                canvas[(cy * W as i32 + cx) as usize] = p;
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (conn, screen) = x11rb::connect(None)?;
    let scr = &conn.setup().roots[screen];
    let win = conn.generate_id()?;
    conn.create_window(
        scr.root_depth,
        win,
        scr.root,
        0,
        0,
        W,
        H,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new().background_pixel(0x203040).event_mask(EventMask::EXPOSURE | EventMask::KEY_PRESS | EventMask::KEY_RELEASE),
    )?;
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_NAME, AtomEnum::STRING, b"Roblox")?;
    conn.change_property8(PropMode::REPLACE, win, AtomEnum::WM_CLASS, AtomEnum::STRING, b"sober\0sober\0")?;
    conn.map_window(win)?;
    conn.flush()?;

    // paint: sky colour + BSS top pollen bar at the fake offset + backpack bar colour
    let mut canvas = vec![0xFF4A90D9u32; W as usize * H as usize];
    let top = vision::bm("toppollen");
    // GetYOffset searches (w/2, 0, 60, 100) and expects offset = y - 14
    blit(&mut canvas, top, W as i32 / 2 + 5, OFFSET_Y + 14);
    // backpack ~50%: pixel at (w/2+62, offset+6)
    canvas[((OFFSET_Y + 6) * W as i32 + W as i32 / 2 + 62) as usize] = 0xFF72C000 | 0x6A;
    let mut data = Vec::with_capacity(canvas.len() * 4);
    for p in &canvas {
        data.extend_from_slice(&p.to_le_bytes());
    }
    let gc = conn.generate_id()?;
    conn.create_gc(gc, win, &CreateGCAux::new())?;
    println!("READY {win}");
    loop {
        match conn.wait_for_event()? {
            Event::Expose(_) => {
                // put in strips (request size limit)
                let rows = 64usize;
                for y in (0..H as usize).step_by(rows) {
                    let h = rows.min(H as usize - y);
                    let s = &data[y * W as usize * 4..(y + h) * W as usize * 4];
                    conn.put_image(ImageFormat::Z_PIXMAP, win, gc, W, h as u16, 0, y as i16, 0, scr.root_depth, s)?;
                }
                conn.flush()?;
            }
            Event::KeyPress(e) => println!("KEY down {}", e.detail as u16 - 8),
            Event::KeyRelease(e) => println!("KEY up {}", e.detail as u16 - 8),
            _ => {}
        }
    }
}

//! Bitmaps and image search: a faithful port of the Gdip_ImageSearch /
//! Gdip_MultiLockedBitsSearch semantics the original macro relies on.

use anyhow::{bail, Context, Result};
use std::collections::HashMap;
use std::sync::OnceLock;

/// 32-bit ARGB image (0xAARRGGBB per pixel), row-major.
#[derive(Clone, Debug)]
pub struct Image {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u32>,
}

impl Image {
    pub fn new(w: u32, h: u32) -> Self {
        Image { w, h, px: vec![0xFF00_0000; (w * h) as usize] }
    }

    pub fn solid(w: u32, h: u32, argb: u32) -> Self {
        Image { w, h, px: vec![argb; (w * h) as usize] }
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> u32 {
        self.px[(y * self.w + x) as usize]
    }

    /// Pixel as 0xRRGGBB, out of range returns 0.
    pub fn rgb(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x as u32 >= self.w || y as u32 >= self.h {
            return 0;
        }
        self.get(x as u32, y as u32) & 0xFF_FFFF
    }

    #[allow(dead_code)]
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Image {
        let w = w.min(self.w.saturating_sub(x));
        let h = h.min(self.h.saturating_sub(y));
        let mut px = Vec::with_capacity((w * h) as usize);
        for row in y..y + h {
            let s = (row * self.w + x) as usize;
            px.extend_from_slice(&self.px[s..s + w as usize]);
        }
        Image { w, h, px }
    }

    pub fn from_png(bytes: &[u8]) -> Result<Image> {
        let mut dec = png::Decoder::new(bytes);
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = dec.read_info()?;
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf)?;
        let (w, h) = (info.width, info.height);
        let data = &buf[..info.buffer_size()];
        let mut px = Vec::with_capacity((w * h) as usize);
        match info.color_type {
            png::ColorType::Rgba => {
                for c in data.chunks_exact(4) {
                    px.push(u32::from_be_bytes([c[3], c[0], c[1], c[2]]));
                }
            }
            png::ColorType::Rgb => {
                for c in data.chunks_exact(3) {
                    px.push(u32::from_be_bytes([255, c[0], c[1], c[2]]));
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for c in data.chunks_exact(2) {
                    px.push(u32::from_be_bytes([c[1], c[0], c[0], c[0]]));
                }
            }
            png::ColorType::Grayscale => {
                for &g in data {
                    px.push(u32::from_be_bytes([255, g, g, g]));
                }
            }
            png::ColorType::Indexed => bail!("indexed png not expanded"),
        }
        Ok(Image { w, h, px })
    }

    pub fn to_png(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, self.w, self.h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut wr = enc.write_header()?;
            let mut data = Vec::with_capacity(self.px.len() * 4);
            for p in &self.px {
                let [a, r, g, b] = p.to_be_bytes();
                data.extend_from_slice(&[r, g, b, a]);
            }
            wr.write_image_data(&data)?;
        }
        Ok(out)
    }
}

/// Parameters of a search; field names follow Gdip_ImageSearch.
#[derive(Clone, Copy, Debug)]
pub struct Search {
    /// search area in haystack coords; x2/y2 = 0 means "to the edge"
    pub x1: i32,
    pub y1: i32,
    pub x2: i32,
    pub y2: i32,
    /// per-channel tolerance 0..=255
    pub variation: u8,
    /// needle RGB colour treated as transparent
    pub trans: Option<u32>,
    /// 1..=8, see module docs of the original
    pub direction: u8,
    /// max instances, 0 = all
    pub instances: usize,
}

impl Default for Search {
    fn default() -> Self {
        Search { x1: 0, y1: 0, x2: 0, y2: 0, variation: 0, trans: None, direction: 1, instances: 1 }
    }
}

impl Search {
    pub fn var(v: u8) -> Self {
        Search { variation: v, ..Default::default() }
    }
    pub fn dir(mut self, d: u8) -> Self {
        self.direction = d;
        self
    }
    pub fn area(mut self, x1: i32, y1: i32, x2: i32, y2: i32) -> Self {
        self.x1 = x1;
        self.y1 = y1;
        self.x2 = x2;
        self.y2 = y2;
        self
    }
    pub fn instances(mut self, n: usize) -> Self {
        self.instances = n;
        self
    }
    #[allow(dead_code)]
    pub fn trans(mut self, c: u32) -> Self {
        self.trans = Some(c);
        self
    }
}

/// Returns the top-left positions of matches, in search-direction order.
pub fn image_search(hay: &Image, needle: &Image, s: &Search) -> Vec<(i32, i32)> {
    let mut found = Vec::new();
    if needle.w == 0 || needle.h == 0 || needle.w > hay.w || needle.h > hay.h {
        return found;
    }
    // opaque needle pixels as (dx, dy, r, g, b)
    let mut pts: Vec<(u32, u32, i16, i16, i16)> = Vec::with_capacity(needle.px.len());
    for y in 0..needle.h {
        for x in 0..needle.w {
            let p = needle.get(x, y);
            if p >> 24 == 0 {
                continue;
            }
            if let Some(t) = s.trans {
                if p & 0xFF_FFFF == t & 0xFF_FFFF {
                    continue;
                }
            }
            pts.push((x, y, ((p >> 16) & 255) as i16, ((p >> 8) & 255) as i16, (p & 255) as i16));
        }
    }
    if pts.is_empty() {
        return found;
    }
    let x1 = s.x1.max(0);
    let y1 = s.y1.max(0);
    let x2 = if s.x2 <= 0 { hay.w as i32 } else { s.x2.min(hay.w as i32) } - needle.w as i32 + 1;
    let y2 = if s.y2 <= 0 { hay.h as i32 } else { s.y2.min(hay.h as i32) } - needle.h as i32 + 1;
    if x2 <= x1 || y2 <= y1 {
        return found;
    }
    let v = s.variation as i16;
    let hw = hay.w as usize;
    let matches = |x: i32, y: i32| -> bool {
        let base = y as usize * hw + x as usize;
        for &(dx, dy, r, g, b) in &pts {
            let p = hay.px[base + dy as usize * hw + dx as usize];
            if (((p >> 16) & 255) as i16 - r).abs() > v
                || (((p >> 8) & 255) as i16 - g).abs() > v
                || ((p & 255) as i16 - b).abs() > v
            {
                return false;
            }
        }
        true
    };
    let limit = if s.instances == 0 { usize::MAX } else { s.instances };
    let xs_fwd: Vec<i32> = (x1..x2).collect();
    let ys_fwd: Vec<i32> = (y1..y2).collect();
    let xs_rev: Vec<i32> = (x1..x2).rev().collect();
    let ys_rev: Vec<i32> = (y1..y2).rev().collect();
    // (outer, inner, outer_is_y)
    let (outer, inner, outer_y) = match s.direction {
        2 => (&ys_rev, &xs_fwd, true),
        3 => (&ys_rev, &xs_rev, true),
        4 => (&ys_fwd, &xs_rev, true),
        5 => (&xs_fwd, &ys_fwd, false),
        6 => (&xs_fwd, &ys_rev, false),
        7 => (&xs_rev, &ys_rev, false),
        8 => (&xs_rev, &ys_fwd, false),
        _ => (&ys_fwd, &xs_fwd, true),
    };
    for &o in outer.iter() {
        for &i in inner.iter() {
            let (x, y) = if outer_y { (i, o) } else { (o, i) };
            if matches(x, y) {
                found.push((x, y));
                if found.len() >= limit {
                    return found;
                }
            }
        }
    }
    found
}

/// First match or None.
pub fn find(hay: &Image, needle: &Image, s: &Search) -> Option<(i32, i32)> {
    let mut s = *s;
    s.instances = 1;
    image_search(hay, needle, &s).into_iter().next()
}

/// AHK PixelSearch: first pixel in the image within `variation` of `rgb`.
pub fn pixel_search(img: &Image, rgb: u32, variation: u8) -> Option<(i32, i32)> {
    let (r, g, b) = (((rgb >> 16) & 255) as i32, ((rgb >> 8) & 255) as i32, (rgb & 255) as i32);
    let v = variation as i32;
    for y in 0..img.h {
        for x in 0..img.w {
            let p = img.get(x, y);
            if (((p >> 16) & 255) as i32 - r).abs() <= v
                && (((p >> 8) & 255) as i32 - g).abs() <= v
                && ((p & 255) as i32 - b).abs() <= v
            {
                return Some((x as i32, y as i32));
            }
        }
    }
    None
}

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded.rs"));
}
pub use embedded::{FIELD_DEFAULTS, PATHS, PATTERNS};

static BITMAPS: OnceLock<HashMap<String, Image>> = OnceLock::new();
static LOWER: OnceLock<HashMap<String, String>> = OnceLock::new();

fn bitmaps() -> &'static HashMap<String, Image> {
    BITMAPS.get_or_init(|| {
        let mut m = HashMap::new();
        for (k, bytes) in embedded::BITMAPS {
            match Image::from_png(bytes) {
                Ok(img) => {
                    m.insert(k.to_string(), img);
                }
                Err(e) => log::warn!("bitmap {k}: {e}"),
            }
        }
        m
    })
}

/// Look up a bitmap by its upstream key (nested keys joined by '.'). Exact
/// match first, then case-insensitive like AHK's CaseSense:=0 maps.
pub fn bm(name: &str) -> &'static Image {
    if let Some(i) = bitmaps().get(name) {
        return i;
    }
    let lower = LOWER.get_or_init(|| bitmaps().keys().map(|k| (k.to_ascii_lowercase(), k.clone())).collect());
    lower
        .get(&name.to_ascii_lowercase())
        .and_then(|k| bitmaps().get(k))
        .with_context(|| format!("missing bitmap '{name}'"))
        .unwrap()
}

/// All bitmaps under a prefix, e.g. "hive" -> hive.day, hive.night, ...
pub fn bm_group(prefix: &str) -> Vec<&'static Image> {
    let p = format!("{}.", prefix.to_ascii_lowercase());
    let mut v: Vec<(&String, &Image)> =
        bitmaps().iter().filter(|(k, _)| k.to_ascii_lowercase().starts_with(&p)).collect();
    v.sort_by(|a, b| a.0.cmp(b.0));
    v.into_iter().map(|(_, i)| i).collect()
}

pub fn bitmap_count() -> usize {
    bitmaps().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_bitmaps_decode() {
        assert_eq!(bitmap_count(), embedded::BITMAPS.len());
        assert_eq!(bm("pBMHaste").w, 10); // Walk.ahk's haste, not StatMonitor's
        for k in ["e_button", "makehoney", "disconnected", "toppollen", "toppollenfill", "pBMHaste", "science"] {
            let _ = bm(k);
        }
        assert!(bm_group("hive").len() >= 6);
        assert!(bm_group("spawn").len() >= 5);
    }

    #[test]
    fn search_directions_and_variation() {
        let mut hay = Image::solid(20, 10, 0xFF000000);
        for &(x, y) in &[(2, 1), (15, 7)] {
            for dy in 0..2 {
                for dx in 0..3 {
                    hay.px[((y + dy) * 20 + x + dx) as usize] = 0xFF102030;
                }
            }
        }
        let needle = Image::solid(3, 2, 0xFF112233);
        assert_eq!(find(&hay, &needle, &Search::var(0)), None);
        assert_eq!(find(&hay, &needle, &Search::var(3)), Some((2, 1)));
        assert_eq!(find(&hay, &needle, &Search::var(3).dir(2)), Some((15, 7)));
        assert_eq!(find(&hay, &needle, &Search::var(3).dir(7)), Some((15, 7)));
        assert_eq!(image_search(&hay, &needle, &Search::var(3).instances(0)).len(), 2);
        assert_eq!(find(&hay, &needle, &Search::var(3).area(3, 0, 0, 0)), Some((15, 7)));
        // area end is exclusive of needle overflow
        assert_eq!(find(&hay, &needle, &Search::var(3).area(0, 0, 4, 0)), None);
        assert_eq!(find(&hay, &needle, &Search::var(3).area(0, 0, 5, 0)), Some((2, 1)));
    }

    #[test]
    fn png_roundtrip() {
        let img = Image::solid(4, 3, 0xFF123456);
        let back = Image::from_png(&img.to_png().unwrap()).unwrap();
        assert_eq!(back.px, img.px);
    }
}

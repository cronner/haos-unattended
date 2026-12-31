//! Draws the application icon (a white house on the Home Assistant blue
//! tile) as raw RGBA pixels for the window/taskbar icon. Drawn in code so the
//! repository ships no binary images.

pub const ICON_SIZE: u32 = 256;

fn in_rounded_rect(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32, r: f32) -> bool {
    if x < x0 || x > x1 || y < y0 || y > y1 {
        return false;
    }
    let cx = x.clamp(x0 + r, x1 - r);
    let cy = y.clamp(y0 + r, y1 - r);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= r * r
}

fn in_triangle(x: f32, y: f32, a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> bool {
    let sign = |p: (f32, f32), q: (f32, f32), r: (f32, f32)| (p.0 - r.0) * (q.1 - r.1) - (q.0 - r.0) * (p.1 - r.1);
    let d1 = sign((x, y), a, b);
    let d2 = sign((x, y), b, c);
    let d3 = sign((x, y), c, a);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

/// Returns `size * size * 4` unpremultiplied RGBA bytes.
pub fn app_icon_rgba(size: u32) -> Vec<u8> {
    let s = size as f32;
    let mut out = vec![0u8; (size * size * 4) as usize];
    let blue = [0x18u8, 0xbc, 0xf2];
    let white = [0xffu8, 0xff, 0xff];
    // 3x3 supersampling for smooth edges.
    let sub = 3;
    for py in 0..size {
        for px in 0..size {
            let mut cover_tile = 0u32;
            let mut cover_house = 0u32;
            let mut cover_door = 0u32;
            for sy in 0..sub {
                for sx in 0..sub {
                    let x = (px as f32 + (sx as f32 + 0.5) / sub as f32) / s;
                    let y = (py as f32 + (sy as f32 + 0.5) / sub as f32) / s;
                    if !in_rounded_rect(x, y, 0.04, 0.04, 0.96, 0.96, 0.21) {
                        continue;
                    }
                    cover_tile += 1;
                    // Roof.
                    let roof = in_triangle(x, y, (0.5, 0.15), (0.87, 0.53), (0.13, 0.53));
                    // Body with rounded bottom corners.
                    let body = in_rounded_rect(x, y, 0.25, 0.47, 0.75, 0.83, 0.05);
                    let house = roof || body;
                    if house {
                        cover_house += 1;
                        // Arched door cut out in the tile color.
                        let arch = in_rounded_rect(x, y, 0.445, 0.62, 0.555, 0.86, 0.055);
                        if arch {
                            cover_door += 1;
                        }
                    }
                }
            }
            let total = (sub * sub) as f32;
            let a_tile = cover_tile as f32 / total;
            if a_tile == 0.0 {
                continue;
            }
            let a_white = (cover_house - cover_door) as f32 / total;
            let a_blue_door = (cover_tile - cover_house + cover_door) as f32 / total;
            let _ = a_blue_door;
            // Composite white house over blue tile over transparent.
            let mut c = [0u8; 3];
            for i in 0..3 {
                let base = blue[i] as f32;
                let top = white[i] as f32;
                let w = (a_white / a_tile.max(1e-6)).clamp(0.0, 1.0);
                c[i] = (base + (top - base) * w).round().clamp(0.0, 255.0) as u8;
            }
            let idx = ((py * size + px) * 4) as usize;
            out[idx] = c[0];
            out[idx + 1] = c[1];
            out[idx + 2] = c[2];
            out[idx + 3] = (a_tile * 255.0).round() as u8;
        }
    }
    out
}

pub fn app_icon() -> eframe::egui::IconData {
    let rgba = app_icon_rgba(ICON_SIZE);
    eframe::egui::IconData { rgba, width: ICON_SIZE, height: ICON_SIZE }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_the_expected_size_and_a_blue_tile() {
        let rgba = app_icon_rgba(64);
        assert_eq!(rgba.len(), 64 * 64 * 4);
        // Centre of the tile (inside the door) is the blue tile, not
        // transparent: alpha is 255 there.
        let idx = ((40 * 64) + 32) * 4;
        assert_eq!(rgba[idx + 3], 255);
        // Corner is transparent.
        assert_eq!(rgba[3], 0);
        // A point on the roof is white.
        let idx = ((16 * 64) + 32) * 4;
        assert!(rgba[idx] > 240 && rgba[idx + 1] > 240 && rgba[idx + 2] > 240, "{:?}", &rgba[idx..idx + 4]);
    }
}

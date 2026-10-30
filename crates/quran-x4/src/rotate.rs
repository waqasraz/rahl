//! Rotate a packed 1 bpp portrait frame onto the landscape panel.
//!
//! The reader draws 480×800 portrait; the X4 family's controllers scan
//! 800×480 landscape. CrossPoint's `Portrait` orientation maps a logical
//! pixel (x, y) to panel (y, 479 − x), i.e. a 90° clockwise turn; the
//! inverted mount is the counter-clockwise turn. Which one a given unit
//! needs is a config key (`rotate=cw|ccw`) until confirmed on hardware.

/// How the portrait frame lands on the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rotation {
    /// Same geometry (the panel is already portrait).
    None,
    /// 90° clockwise: panel x = y, panel y = (W − 1) − x.
    Cw,
    /// 90° counter-clockwise: panel x = (H − 1) − y, panel y = x.
    Ccw,
    /// 180°: panel x = (W − 1) − x, panel y = (H − 1) − y.
    Half,
}

impl Rotation {
    pub fn from_code(code: i32) -> Rotation {
        match code {
            1 => Rotation::Cw,
            2 => Rotation::Ccw,
            _ => Rotation::None,
        }
    }

    /// Panel (width, height) for a `w`×`h` source.
    pub fn panel_size(self, w: usize, h: usize) -> (usize, usize) {
        match self {
            Rotation::None | Rotation::Half => (w, h),
            Rotation::Cw | Rotation::Ccw => (h, w),
        }
    }

    fn quarters(self) -> u8 {
        match self {
            Rotation::None => 0,
            Rotation::Cw => 1,
            Rotation::Half => 2,
            Rotation::Ccw => 3,
        }
    }

    fn from_quarters(q: u8) -> Rotation {
        match q % 4 {
            0 => Rotation::None,
            1 => Rotation::Cw,
            2 => Rotation::Half,
            _ => Rotation::Ccw,
        }
    }

    /// The mapping for the same unit held on its side: a quarter turn less
    /// when the device is turned left (counter-clockwise), one more when it
    /// is turned right. With the portrait mapping `Cw`, turned left is the
    /// panel's own landscape scan (`None`).
    pub fn turned(self, left: bool) -> Rotation {
        Rotation::from_quarters(self.quarters() + if left { 3 } else { 1 })
    }
}

/// Bytes a packed row of `width` pixels takes.
pub fn stride(width: usize) -> usize {
    width.div_ceil(8)
}

/// OR every set bit of `src` (a `w`×`h` packed frame, MSB first) into `dst`
/// at its rotated position. `dst` must hold the panel frame (`panel_size`)
/// and is not cleared first, so a caller can fill it with the background
/// value it wants for unset pixels.
pub fn rotate_set(src: &[u8], w: usize, h: usize, rot: Rotation, dst: &mut [u8]) {
    let sstride = stride(w);
    let (pw, ph) = rot.panel_size(w, h);
    let dstride = stride(pw);
    debug_assert!(src.len() >= sstride * h);
    debug_assert!(dst.len() >= dstride * ph);
    if rot == Rotation::None {
        for y in 0..h {
            let s = &src[y * sstride..y * sstride + sstride];
            let d = &mut dst[y * dstride..y * dstride + sstride];
            for (dd, ss) in d.iter_mut().zip(s) {
                *dd |= *ss;
            }
        }
        return;
    }
    if rot == Rotation::Half {
        for y in 0..h {
            let row = &src[y * sstride..y * sstride + sstride];
            let drow = h - 1 - y;
            for (bx, &b) in row.iter().enumerate() {
                if b == 0 {
                    continue;
                }
                for k in 0..8 {
                    let x = bx * 8 + k;
                    if x >= w {
                        break;
                    }
                    if b & (0x80 >> k) != 0 {
                        let dx = w - 1 - x;
                        dst[drow * dstride + dx / 8] |= 0x80 >> (dx % 8);
                    }
                }
            }
        }
        return;
    }
    for y in 0..h {
        let row = &src[y * sstride..y * sstride + sstride];
        // Column of the destination byte and the bit inside it: both depend
        // only on the source row for a 90° turn.
        let (dcol, dbit) = match rot {
            Rotation::Cw => (y / 8, 0x80u8 >> (y % 8)),
            _ => ((pw - 1 - y) / 8, 0x80u8 >> ((pw - 1 - y) % 8)),
        };
        // (Only Cw and Ccw reach here.)
        for (bx, &b) in row.iter().enumerate() {
            if b == 0 {
                continue;
            }
            for k in 0..8 {
                if b & (0x80 >> k) == 0 {
                    continue;
                }
                let x = bx * 8 + k;
                if x >= w {
                    break;
                }
                let drow = match rot {
                    Rotation::Cw => ph - 1 - x,
                    _ => x,
                };
                dst[drow * dstride + dcol] |= dbit;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bit(buf: &[u8], w: usize, x: usize, y: usize) -> bool {
        buf[y * stride(w) + x / 8] & (0x80 >> (x % 8)) != 0
    }

    #[test]
    fn cw_matches_crosspoint_portrait() {
        let (w, h) = (16, 24);
        let mut src = vec![0u8; stride(w) * h];
        src[3 * stride(w)] |= 0x80 >> 5; // (5, 3)
        src[23 * stride(w) + 1] |= 0x80 >> 7; // (15, 23)
        let (pw, ph) = Rotation::Cw.panel_size(w, h);
        let mut dst = vec![0u8; stride(pw) * ph];
        rotate_set(&src, w, h, Rotation::Cw, &mut dst);
        assert!(bit(&dst, pw, 3, w - 1 - 5));
        assert!(bit(&dst, pw, 23, w - 1 - 15));
        assert_eq!(dst.iter().map(|b| b.count_ones()).sum::<u32>(), 2);
    }

    #[test]
    fn ccw_is_the_inverse_mount() {
        let (w, h) = (16, 24);
        let mut src = vec![0u8; stride(w) * h];
        src[3 * stride(w)] |= 0x80 >> 5; // (5, 3)
        let (pw, ph) = Rotation::Ccw.panel_size(w, h);
        let mut dst = vec![0u8; stride(pw) * ph];
        rotate_set(&src, w, h, Rotation::Ccw, &mut dst);
        assert!(bit(&dst, pw, h - 1 - 3, 5));
        assert_eq!(dst.iter().map(|b| b.count_ones()).sum::<u32>(), 1);
    }

    #[test]
    fn half_turns_upside_down() {
        let (w, h) = (16, 24);
        let mut src = vec![0u8; stride(w) * h];
        src[3 * stride(w)] |= 0x80 >> 5; // (5, 3)
        let mut dst = vec![0u8; stride(w) * h];
        rotate_set(&src, w, h, Rotation::Half, &mut dst);
        assert!(bit(&dst, w, w - 1 - 5, h - 1 - 3));
        assert_eq!(dst.iter().map(|b| b.count_ones()).sum::<u32>(), 1);
    }

    #[test]
    fn sideways_turns_compose() {
        // The X4's portrait mapping turned left is the panel's own scan.
        assert_eq!(Rotation::Cw.turned(true), Rotation::None);
        assert_eq!(Rotation::Cw.turned(false), Rotation::Half);
        // The inverted mount (portrait Ccw) the other way round.
        assert_eq!(Rotation::Ccw.turned(true), Rotation::Half);
        assert_eq!(Rotation::Ccw.turned(false), Rotation::None);
        assert_eq!(Rotation::Half.panel_size(800, 480), (800, 480));
    }

    #[test]
    fn none_copies() {
        let (w, h) = (12, 2);
        let src = vec![0xA5u8; stride(w) * h];
        let mut dst = vec![0u8; stride(w) * h];
        rotate_set(&src, w, h, Rotation::None, &mut dst);
        assert_eq!(src, dst);
    }
}

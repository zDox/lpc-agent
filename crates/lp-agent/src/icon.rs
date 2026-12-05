//! Tray icon pixels (generated, no image files): a filled circle in the state colour.

use crate::state::TrayState;

pub const SIZE: u32 = 32;

pub fn color(s: TrayState) -> [u8; 3] {
    match s {
        TrayState::Recording => [0xe5, 0x39, 0x35],
        TrayState::Idle => [0x9e, 0x9e, 0x9e],
        TrayState::Disconnected => [0xfb, 0xc0, 0x2d],
        TrayState::Error => [0xff, 0x6d, 0x00],
    }
}

/// RGBA, `SIZE`x`SIZE`, anti-aliased edge, transparent outside the circle.
pub fn rgba(s: TrayState) -> Vec<u8> {
    let [r, g, b] = color(s);
    let c = (SIZE as f32 - 1.0) / 2.0;
    let rad = SIZE as f32 / 2.0 - 2.0;
    let mut v = Vec::with_capacity((SIZE * SIZE * 4) as usize);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 - c).powi(2) + (y as f32 - c).powi(2)).sqrt();
            let a = (rad + 0.5 - d).clamp(0.0, 1.0);
            v.extend_from_slice(&[r, g, b, (a * 255.0) as u8]);
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn circle_is_opaque_in_the_middle_and_clear_in_the_corner() {
        let v = rgba(TrayState::Recording);
        assert_eq!(v.len(), (SIZE * SIZE * 4) as usize);
        let at = |x: u32, y: u32| v[((y * SIZE + x) * 4) as usize..][..4].to_vec();
        assert_eq!(at(16, 16), vec![0xe5, 0x39, 0x35, 255]);
        assert_eq!(at(0, 0)[3], 0);
    }
}

//! Backlight colour for a source value: the base colour with colour zones
//! applied in order.
//!
//! Each zone has a weight 0–1 for a value: 0 outside the zone; inside,
//! the distance from the nearest boundary divided by `fade`, capped at 1
//! (1 everywhere inside when `fade` is 0). A band (`above` and `below`)
//! takes the smaller of its two edge weights. Starting from the base
//! colour, each zone blends the colour so far toward its own colour by its
//! weight, per channel in linear RGB(W), so a later zone wins over an
//! earlier one and fades from whatever lies beneath it.

use crate::config::{Color, Zone};

impl Zone {
    /// Weight of this zone at `value`, 0–1. Boundaries are exclusive.
    pub fn weight(&self, value: f64) -> f64 {
        let edge = |dist: f64| {
            if dist <= 0.0 {
                0.0
            } else if self.fade <= 0.0 {
                1.0
            } else {
                (dist / self.fade).min(1.0)
            }
        };
        let a = self.above.map_or(1.0, |a| edge(value - a));
        let b = self.below.map_or(1.0, |b| edge(b - value));
        a.min(b)
    }
}

/// `from` blended toward `to` by `w` (0 = `from`, 1 = `to`), rounded.
pub fn blend(from: Color, to: Color, w: f64) -> Color {
    let w = w.clamp(0.0, 1.0);
    let c = |a: u8, b: u8| (a as f64 + (b as f64 - a as f64) * w).round() as u8;
    Color { r: c(from.r, to.r), g: c(from.g, to.g), b: c(from.b, to.b), w: c(from.w, to.w) }
}

/// Backlight colour for `value`.
pub fn color_at(base: Color, zones: &[Zone], value: f64) -> Color {
    zones.iter().fold(base, |c, z| blend(c, z.color, z.weight(value)))
}

/// The last zone (index) with a weight above 0 at `value`, and its weight.
pub fn top_zone(zones: &[Zone], value: f64) -> Option<(usize, f64)> {
    zones
        .iter()
        .enumerate()
        .rev()
        .map(|(i, z)| (i, z.weight(value)))
        .find(|(_, w)| *w > 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WHITE: Color = Color { r: 255, g: 255, b: 255, w: 0 };
    const GREEN: Color = Color { r: 0, g: 255, b: 0, w: 0 };
    const RED: Color = Color { r: 255, g: 0, b: 0, w: 0 };
    const BLUE: Color = Color { r: 0, g: 0, b: 255, w: 0 };

    fn z(above: Option<f64>, below: Option<f64>, color: Color, fade: f64) -> Zone {
        Zone { above, below, color, fade }
    }

    #[test]
    fn no_zones_is_base() {
        assert_eq!(color_at(WHITE, &[], 50.0), WHITE);
    }

    #[test]
    fn green_white_red_example() {
        // 0 green, fading to white (base) at 20; white to 80; fading to red at 100.
        let zones = [z(None, Some(20.0), GREEN, 20.0), z(Some(80.0), None, RED, 20.0)];
        let at = |v| color_at(WHITE, &zones, v);
        assert_eq!(at(0.0), GREEN);
        assert_eq!(at(-5.0), GREEN);
        assert_eq!(at(10.0), Color { r: 128, g: 255, b: 128, w: 0 });
        assert_eq!(at(20.0), WHITE);
        assert_eq!(at(50.0), WHITE);
        assert_eq!(at(80.0), WHITE);
        assert_eq!(at(90.0), Color { r: 255, g: 128, b: 128, w: 0 });
        assert_eq!(at(100.0), RED);
        assert_eq!(at(150.0), RED);
    }

    #[test]
    fn hard_switch_is_exclusive() {
        let zones = [z(Some(80.0), None, RED, 0.0)];
        assert_eq!(color_at(WHITE, &zones, 80.0), WHITE);
        assert_eq!(color_at(WHITE, &zones, 80.001), RED);
    }

    #[test]
    fn band_fades_inward_at_both_edges() {
        let zones = [z(Some(40.0), Some(60.0), BLUE, 5.0)];
        let w = |v| zones[0].weight(v);
        assert_eq!((w(40.0), w(42.5), w(45.0), w(50.0), w(57.5), w(60.0)), (0.0, 0.5, 1.0, 1.0, 0.5, 0.0));
        // Fade wider than half the band: never reaches full colour.
        let narrow = z(Some(40.0), Some(60.0), BLUE, 20.0);
        assert_eq!(narrow.weight(50.0), 0.5);
    }

    #[test]
    fn later_zone_wins_and_fades_from_colour_beneath() {
        let zones = [z(Some(60.0), None, GREEN, 0.0), z(Some(80.0), None, RED, 10.0)];
        let at = |v| color_at(WHITE, &zones, v);
        assert_eq!(at(70.0), GREEN);
        assert_eq!(at(85.0), Color { r: 128, g: 128, b: 0, w: 0 });
        assert_eq!(at(95.0), RED);
        assert_eq!(top_zone(&zones, 85.0), Some((1, 0.5)));
        assert_eq!(top_zone(&zones, 70.0), Some((0, 1.0)));
        assert_eq!(top_zone(&zones, 10.0), None);
    }

    #[test]
    fn migrated_thresholds_match_old_rule() {
        // Old rule: highest threshold whose `above` is exceeded, else base.
        let old = [(60.0, GREEN), (80.0, RED)];
        let zones: Vec<Zone> = old.iter().map(|(a, c)| z(Some(*a), None, *c, 0.0)).collect();
        for v in [0.0, 60.0, 60.5, 80.0, 80.5, 200.0] {
            let expected = old.iter().rev().find(|(a, _)| v > *a).map_or(WHITE, |(_, c)| *c);
            assert_eq!(color_at(WHITE, &zones, v), expected, "{v}");
        }
    }

    #[test]
    fn blend_includes_w_and_clamps() {
        let a = Color { r: 0, g: 0, b: 0, w: 100 };
        let b = Color { r: 200, g: 0, b: 0, w: 0 };
        assert_eq!(blend(a, b, 0.5), Color { r: 100, g: 0, b: 0, w: 50 });
        assert_eq!(blend(a, b, 2.0), b);
    }
}

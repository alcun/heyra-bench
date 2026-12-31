//! The level and the recordings, drawn as bars around a centre line.

use std::sync::Arc;

use gpui::{Bounds, Canvas, Pixels, Styled, Window, canvas, fill, point, px, size};

use crate::theme::*;

const BAR: f32 = 3.0;
const STEP: f32 = 7.0;

fn bar(window: &mut Window, area: Bounds<Pixels>, x: f32, loud: f32, color: gpui::Hsla) {
    let tall = f32::from(area.size.height);
    let h = BAR + loud.powf(1.4) * (tall - BAR);
    let at = point(area.origin.x + px(x), area.origin.y + px((tall - h) / 2.0));
    window.paint_quad(fill(Bounds::new(at, size(px(BAR), px(h))), color).corner_radii(px(BAR / 2.0)));
}

/// The microphone, live: now at the right, moving left as it's heard and fading as it goes.
/// Quiet gold while it listens, full gold for what is being recorded. No readings draws the
/// line at rest.
pub fn live(readings: Vec<(f32, bool)>, part: f32) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |area, _, window, _| {
            let wide = f32::from(area.size.width);
            let count = (wide / STEP) as usize;
            for i in 0..count {
                let x = wide - BAR - (i as f32 + if readings.is_empty() { 0.0 } else { part }) * STEP;
                if x < 0.0 {
                    break;
                }
                let age = (x / wide).clamp(0.0, 1.0);
                // Fades over the last third, so nothing falls off an edge.
                let fade = (age * 3.0).min(1.0);
                match readings.len().checked_sub(i + 1).map(|k| readings[k]) {
                    Some((loud, recorded)) => bar(window, area, x, loud, alpha(GOLD, fade * if recorded { 1.0 } else { 0.38 })),
                    None => bar(window, area, x, 0.0, alpha(DIM, fade * 0.7)),
                }
            }
        },
    )
    .size_full()
}

/// A recording, whole: cream where it has played, slate where it hasn't. Gold while it's playing.
pub fn take(peaks: Arc<Vec<f32>>, progress: f32, playing: bool) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |area, _, window, _| {
            let wide = f32::from(area.size.width);
            let count = (wide / STEP) as usize;
            for i in 0..count {
                let (from, to) = (i * peaks.len() / count, ((i + 1) * peaks.len()).div_ceil(count));
                let loud = peaks[from..to].iter().copied().fold(0.0, f32::max);
                let heard = progress > 0.0 && (i as f32 + 0.5) / count as f32 <= progress;
                let color = match (heard, playing) {
                    (true, true) => alpha(GOLD, 1.0),
                    (true, false) => alpha(CREAM, 0.9),
                    _ => alpha(SLATE, 0.55),
                };
                bar(window, area, i as f32 * STEP, loud, color);
            }
        },
    )
    .size_full()
}

/// Loudness along a recording, in enough steps for any width it's drawn at.
pub fn peaks(samples: &[f32]) -> Vec<f32> {
    const STEPS: usize = 300;
    let each = samples.len().div_ceil(STEPS).max(1);
    samples
        .chunks(each)
        .map(|c| crate::recorder::loudness((c.iter().map(|x| x * x).sum::<f32>() / c.len() as f32).sqrt()))
        .collect()
}

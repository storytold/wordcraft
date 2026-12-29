//! Pencil grain for the page, PDF, live stroke and Ink Replay.

/// Paint a faint continuous trace and finer strands that cross and separate within
/// the tip. Their overlap varies the density of the graphite. Work in page points
/// so the grain moves and zooms with the stroke, without changing its stored path.
/// The callback takes the points, line width and fraction of the ink's opacity.
pub fn pencil_lines(points: &[[f32; 2]], width: f32, mut paint: impl FnMut(&[[f32; 2]], f32, f32)) {
    let Some(&[x, y]) = points.first() else { return };
    if !width.is_finite() || width < 0.25 || points.iter().flatten().any(|c| !c.is_finite() || c.abs() >= 1e6) {
        paint(points, width, 1.0);
        return;
    }
    // A tap (also stored as two identical points) has no direction. A few short
    // marks give it a centre and softer edges even on backends that skip zero-length lines.
    if points.iter().all(|&p| p == [x, y]) {
        for (dy, half, opacity) in [(-0.23, 0.18, 0.7), (0.0, 0.3, 1.0), (0.23, 0.18, 0.7)] {
            let y = y + dy * width;
            paint(&[[x - half * width, y], [x + half * width, y]], width * 0.4, opacity);
        }
        return;
    }

    // Keep every original corner but cap the number of extra samples even for a
    // two-point line across an enormous page. Reuse the buffer for each strand.
    let pitch = (width * 0.25).max(0.9);
    let fine = width * 0.25;
    let mut strand = Vec::new();
    paint(points, width, 0.35);
    for mut seed in [1u32, 1273, 3451] {
        strand.clear();
        let mut left = 4096;
        for (&a, &b) in points.iter().zip(points.iter().skip(1)) {
            let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
            let len = dx.hypot(dy);
            if len == 0.0 {
                continue;
            }
            let extra = ((len / pitch).ceil() as usize).saturating_sub(1).min(128).min(left);
            left -= extra;
            let steps = extra + 1;
            for i in usize::from(!strand.is_empty())..=steps {
                // Anchor grain at fixed distances from the start. Extending
                // a partially replayed segment must not move existing samples.
                let distance = i as f32 * pitch;
                let [x, y] = if i == steps { b } else { [a[0] + dx / len * distance, a[1] + dy / len * distance] };
                // Repeatable noise along the normal, independent of screen position.
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let offset = (seed as f32 / u32::MAX as f32 - 0.5) * (width - fine);
                strand.push([x - dy / len * offset, y + dx / len * offset]);
            }
        }
        paint(&strand, fine, 0.75);
    }
}

#[test]
fn pencil_grain_stays_inside_the_tip_and_keeps_the_end_of_a_long_path() {
    // Repeated samples and long jumps exhaust the extra samples before the last turn.
    let mut points = [[0.0, 0.0], [0.0, 0.0], [900_000.0, 0.0]].repeat(100);
    points.push([900_000.0, 80.0]);
    let mut drew = false;
    pencil_lines(&points, 4.0, |line, width, _| {
        drew = true;
        assert!(line.len() < points.len() + wordcraft_doc::freeform::MAX_POINTS);
        let (&[x, y], rest) = line.split_last().unwrap();
        assert!((x - 900_000.0).abs() <= 2.0 && y == 80.0);
        assert!(rest.iter().all(|&[_, y]| y.abs() + width / 2.0 <= 2.0));
    });
    assert!(drew);
}

#[test]
fn pencil_grain_stays_put_as_replay_extends_a_segment() {
    let strands = |end: f32| {
        let mut lines = Vec::new();
        pencil_lines(&[[0.0, 0.0], [end, 0.0]], 4.0, |line, _, _| lines.push(line.to_vec()));
        lines
    };
    for (short, long) in strands(24.5).iter().zip(strands(51.5)).skip(1) {
        assert_eq!(short[..short.len() - 1], long[..short.len() - 1]);
    }
}

#[test]
fn the_thinnest_pencil_keeps_its_grain_and_fits_its_round_tip() {
    pencil_lines(&[[0.0, 0.0]], 0.25, |line, width, _| {
        for &[x, y] in line {
            assert!(x.hypot(y) + width / 2.0 <= 0.125);
        }
    });
    let mut varied = false;
    pencil_lines(&[[0.0, 0.0], [8.0, 0.0]], 0.25, |line, width, _| {
        varied |= line.iter().any(|p| p[1] != 0.0);
        assert!(line.iter().all(|p| p[1].abs() + width / 2.0 <= 0.125));
    });
    assert!(varied);
}

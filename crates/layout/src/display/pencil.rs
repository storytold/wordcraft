//! Pencil grain for the page, PDF, live stroke and Ink Replay.

/// Paint a faint continuous trace and finer strands that cross and separate within
/// the tip. Their overlap varies the density of the graphite. Work in page points
/// so the grain moves and zooms with the stroke, without changing its stored path.
/// The callback takes the points, line width and fraction of the ink's opacity.
pub fn pencil_lines(points: &[[f32; 2]], width: f32, paint: impl FnMut(&[[f32; 2]], f32, f32)) {
    pencil_lines_until(points, f32::INFINITY, width, paint);
}

/// Like [`pencil_lines`], but paints only the first `shown` points of length along the
/// stroke. The grain comes from the whole stroke and is then cut, so what is already
/// shown stays put as `shown` grows (Ink Replay). A tap is judged from all `points`.
pub fn pencil_lines_until(points: &[[f32; 2]], shown: f32, width: f32, mut paint: impl FnMut(&[[f32; 2]], f32, f32)) {
    let Some(&[x, y]) = points.first() else { return };
    let shown = shown.max(0.0);
    if !width.is_finite() || width < 0.25 || points.iter().flatten().any(|c| !c.is_finite() || c.abs() >= 1e6) {
        paint(&head(points, shown), width, 1.0);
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
    let mut strand: Vec<[f32; 2]> = Vec::new();
    paint(&head(points, shown), width, 0.35);
    for mut seed in [1u32, 1273, 3451] {
        strand.clear();
        let mut left = 4096;
        // Length along the stroke at the start of the segment and at the last strand point.
        let (mut base, mut last) = (0.0f32, 0.0f32);
        'stroke: for (&a, &b) in points.iter().zip(points.iter().skip(1)) {
            let [dx, dy] = [b[0] - a[0], b[1] - a[1]];
            let len = dx.hypot(dy);
            if len == 0.0 {
                continue;
            }
            let extra = ((len / pitch).ceil() as usize).saturating_sub(1).min(128).min(left);
            left -= extra;
            let steps = extra + 1;
            for i in usize::from(!strand.is_empty())..=steps {
                // Anchor grain at fixed distances from the start of the whole segment.
                let distance = i as f32 * pitch;
                let [x, y] = if i == steps { b } else { [a[0] + dx / len * distance, a[1] + dy / len * distance] };
                // Repeatable noise along the normal, independent of screen position.
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                let offset = (seed as f32 / u32::MAX as f32 - 0.5) * (width - fine);
                let at = [x - dy / len * offset, y + dx / len * offset];
                let along = base + if i == steps { len } else { distance };
                if along > shown {
                    // Cut the strand where the shown length ends, on the line to this sample.
                    if let Some(&prev) = strand.last() {
                        let t = ((shown - last) / (along - last)).clamp(0.0, 1.0);
                        strand.push([prev[0] + (at[0] - prev[0]) * t, prev[1] + (at[1] - prev[1]) * t]);
                    }
                    break 'stroke;
                }
                strand.push(at);
                last = along;
            }
            base += len;
        }
        paint(&strand, fine, 0.75);
    }
}

/// The first `shown` length of `points`, the last point cut on its segment.
fn head(points: &[[f32; 2]], shown: f32) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = points.iter().take(1).copied().collect();
    let mut left = shown;
    for (&a, &b) in points.iter().zip(points.iter().skip(1)) {
        let seg = (b[0] - a[0]).hypot(b[1] - a[1]);
        if seg <= left || !seg.is_finite() {
            out.push(b);
            left -= seg;
        } else {
            let f = left / seg;
            out.push([a[0] + (b[0] - a[0]) * f, a[1] + (b[1] - a[1]) * f]);
            break;
        }
    }
    out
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
    // 600 pt exceeds the 128 extra samples of one segment, so one span joins the last sample to the end.
    let strands = |shown: f32| {
        let mut lines = Vec::new();
        pencil_lines_until(&[[0.0, 0.0], [600.0, 0.0]], shown, 4.0, |line, _, _| lines.push(line.to_vec()));
        lines
    };
    let y_at = |line: &[[f32; 2]], x: f32| {
        let pair = line.windows(2).find(|w| w[0][0] <= x && x <= w[1][0]).unwrap();
        pair[0][1] + (pair[1][1] - pair[0][1]) * (x - pair[0][0]) / (pair[1][0] - pair[0][0])
    };
    for (short, long) in [(24.5, 51.5), (51.5, 300.5), (300.5, 500.5)] {
        let (short, long) = (strands(short), strands(long));
        assert_eq!(short.len(), long.len());
        for (s, l) in short.iter().zip(&long).skip(1) {
            let end = s.last().unwrap()[0];
            for x in (0..).map(|i| i as f32 * 0.5).take_while(|&x| x <= end) {
                assert!((y_at(s, x) - y_at(l, x)).abs() < 1e-3, "grain moved at {x}");
            }
        }
    }
}

#[test]
fn pencil_shown_length_cuts_the_trace_and_keeps_taps() {
    let mut ends = Vec::new();
    pencil_lines_until(&[[0.0, 0.0], [10.0, 0.0], [10.0, 10.0]], 15.0, 4.0, |line, _, _| ends.push(*line.last().unwrap()));
    assert_eq!(ends.len(), 4);
    assert!(ends.iter().all(|&[x, y]| (x - 10.0).abs() <= 2.0 && (y - 5.0).abs() <= 2.0), "{ends:?}");
    let mut marks = 0;
    pencil_lines_until(&[[3.0, 3.0], [3.0, 3.0]], 0.0, 4.0, |_, _, _| marks += 1);
    assert_eq!(marks, 3);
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

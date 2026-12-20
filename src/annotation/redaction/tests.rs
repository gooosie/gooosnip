use super::*;

const CLIP: RECT = RECT {
    left: 0,
    top: 0,
    right: 120,
    bottom: 100,
};
const ORIGIN: POINT = POINT { x: 0, y: 0 };

fn image() -> CroppedImage {
    CroppedImage {
        width: CLIP.right,
        height: CLIP.bottom,
        pixels: vec![255; 120 * 100 * 4],
    }
}

// Specify the actual half-open coverage, including the 96-DPI safety margin.
fn document(boxes: &[[i32; 4]]) -> Document {
    document_in(CLIP, boxes)
}

fn document_in(clip: RECT, boxes: &[[i32; 4]]) -> Document {
    let mut doc = Document {
        tool: Some(Tool::Redact),
        ..Default::default()
    };
    for &[l, t, r, b] in boxes {
        doc.begin(POINT { x: l + 2, y: t + 2 }, clip, 96);
        doc.end(POINT { x: r - 3, y: b - 3 }, clip);
    }
    doc
}

fn paint(masks: &Redactions, frame: &CroppedImage, time: f32) -> Vec<u8> {
    let mut pixels = frame.pixels.clone();
    masks.paint(&mut pixels, time);
    pixels
}

#[test]
fn a_one_pixel_overlap_has_no_internal_feathering() {
    let frame = image();
    let render = |boxes: &[[i32; 4]]| {
        let masks = Redactions::new(&document(boxes), &frame, ORIGIN);
        assert_eq!(masks.animated_rects().count(), 1);
        paint(&masks, &frame, 1.25)
    };
    let whole = render(&[[10, 10, 110, 85]]);
    assert!(render(&[[10, 10, 64, 85], [63, 10, 110, 85]]) == whole);
    let tee = render(&[[10, 10, 64, 85], [63, 35, 110, 65]]);
    assert!(tee == render(&[[63, 35, 110, 65], [10, 10, 64, 85]]));
    // Across the junction the dust must match a single continuous field.
    for y in 43..57 {
        let line = (y * 120 + 48) * 4..(y * 120 + 84) * 4;
        assert_eq!(tee[line.clone()], whole[line]);
    }
}

#[test]
fn a_hole_stays_open_in_the_particle_field_and_ocr() {
    let mut doc = document(&[
        [10, 10, 110, 32],
        [10, 68, 110, 90],
        [10, 25, 32, 75],
        [88, 25, 110, 75],
    ]);
    let mut frame = image();
    let mut other = image();
    let covered = |x, y| {
        (10..110).contains(&x)
            && (10..90).contains(&y)
            && !((32..88).contains(&x) && (32..68).contains(&y))
    };
    for (i, (a, b)) in frame
        .pixels
        .chunks_exact_mut(4)
        .zip(other.pixels.chunks_exact_mut(4))
        .enumerate()
    {
        let (x, y) = (i % 120, i / 120);
        if covered(x, y) {
            a.copy_from_slice(&[0, 23, 81, 255]);
            b.copy_from_slice(&[200, 111, 17, 255]);
        } else {
            // Exercise interpolation with a nonuniform exterior.
            a.copy_from_slice(&[x as u8 * 2, y as u8 * 2, 111, 255]);
            b.copy_from_slice(a);
        }
    }
    let masks = Redactions::new(&doc, &frame, ORIGIN);
    assert_eq!(masks.masks.len(), 1);
    assert!(matches!(masks.masks[0].surface, Surface::Field(_)));
    let pixels = paint(&masks, &frame, 1.0);
    doc.marks.reverse();
    let reversed = Redactions::new(&doc, &other, ORIGIN);
    assert!(pixels == paint(&reversed, &other, 1.0));
    let original = frame.pixels.clone();
    masks.blank_for_ocr(&mut frame);
    reversed.blank_for_ocr(&mut other);
    assert!(frame.pixels == other.pixels);
    for i in 0..120 * 100 {
        if !covered(i % 120, i / 120) {
            let p = i * 4..i * 4 + 4;
            assert_eq!(pixels[p.clone()], original[p.clone()]);
            assert_eq!(frame.pixels[p.clone()], original[p]);
        }
    }
}

#[test]
fn moving_or_deleting_a_bridge_splits_the_group_and_undo_rejoins_it() {
    let mut doc = document(&[[10, 10, 36, 50], [84, 10, 110, 50], [30, 22, 90, 40]]);
    let frame = image();
    let count = |doc: &Document| {
        Redactions::new(doc, &frame, ORIGIN)
            .animated_rects()
            .count()
    };
    assert_eq!(count(&doc), 1);
    doc.tool = Some(Tool::Select);
    doc.deselect();
    let point = POINT { x: 60, y: 30 };
    let hit = doc.pick_with_dpi(point, CLIP, |_| 96).unwrap();
    assert_eq!(hit.index, 2);
    let before = doc.marks.clone();
    doc.begin_transform(hit, point);
    doc.end_transform(POINT { x: 60, y: 75 }, CLIP);
    assert_eq!(count(&doc), 3);
    assert!(doc.marks[..2] == before[..2]);
    doc.undo();
    assert!(doc.marks == before);
    assert_eq!(count(&doc), 1);
    doc.begin_transform(hit, point);
    doc.end_transform(point, CLIP);
    doc.delete_selected();
    assert_eq!(count(&doc), 2);
    doc.undo();
    assert_eq!(count(&doc), 1);
    assert!(doc.marks == before);
}

#[test]
fn only_new_spans_preview_and_fade_when_crossing_two_masks() {
    let mut doc = document(&[[24, 10, 44, 90], [70, 10, 90, 90]]);
    let mut frame = image();
    for (i, p) in frame.pixels.chunks_exact_mut(4).enumerate() {
        if (10..110).contains(&(i % 120)) && (30..70).contains(&(i / 120)) {
            p.copy_from_slice(&[10, 20, 80, 255]);
        }
    }
    let old = Redactions::new(&doc, &frame, ORIGIN);
    doc.begin(POINT { x: 12, y: 32 }, CLIP, 96);
    let end = POINT { x: 107, y: 67 };
    doc.update(end, CLIP);
    let preview = Redactions::new_with_options(&doc, &frame, ORIGIN, None, &[], 1.0, true);
    let mut draft = paint(&preview, &frame, 1.0);
    preview.animate_paint(&mut draft, 1.05);
    assert!(draft == paint(&preview, &frame, 1.05));
    let previous = paint(&old, &frame, 1.05);
    let added = |x, y| {
        (10..110).contains(&x)
            && (30..70).contains(&y)
            && !(24..44).contains(&x)
            && !(70..90).contains(&x)
    };
    for i in 0..120 * 100 {
        if !added(i % 120, i / 120) {
            let p = i * 4..i * 4 + 4;
            assert_eq!(draft[p.clone()], previous[p]);
        }
    }
    let draft_export = Redactions::new(&doc, &frame, ORIGIN);
    doc.end(end, CLIP);
    let fading = Redactions::new_with_options(&doc, &frame, ORIGIN, None, &[(2, 1.0)], 1.0, true);
    let exported = Redactions::new(&doc, &frame, ORIGIN);
    assert!(paint(&draft_export, &frame, 1.0) == paint(&exported, &frame, 1.0));
    assert_eq!(fading.transitions.len(), 1);
    assert_eq!(fading.transitions[0].added.row(20).len(), 3);
    let mut pixels = frame.pixels.clone();
    for t in [1.0, 1.08, 1.5] {
        fading.animate_paint(&mut pixels, t);
        let settled = paint(&exported, &frame, t);
        let mut changed = [false; 3];
        for i in 0..120 * 100 {
            let p = i * 4..i * 4 + 4;
            if pixels[p.clone()] != settled[p] {
                let (x, y) = (i % 120, i / 120);
                assert!(added(x, y), "unexpected fade at ({x},{y})");
                changed[if x < 24 {
                    0
                } else if x < 70 {
                    1
                } else {
                    2
                }] = true;
            }
        }
        assert_eq!(changed, [t < 1.0 + FADE_IN_SECONDS; 3]);
    }
}

#[test]
fn a_stroke_already_covered_by_several_boxes_has_no_transition() {
    let mut doc = document(&[[10, 10, 65, 90], [55, 10, 110, 90]]);
    let frame = image();
    let old = paint(&Redactions::new(&doc, &frame, ORIGIN), &frame, 1.0);
    doc.begin(POINT { x: 25, y: 25 }, CLIP, 96);
    let end = POINT { x: 95, y: 75 };
    doc.update(end, CLIP);
    let check = |doc: &Document| {
        let masks = Redactions::new_with_options(doc, &frame, ORIGIN, None, &[(2, 1.0)], 1.0, true);
        assert!(masks.transitions.is_empty());
        assert!(paint(&masks, &frame, 1.0) == old);
    };
    check(&doc);
    doc.end(end, CLIP);
    assert_eq!(doc.selected_redaction_index(), Some(2));
    check(&doc);
}

#[test]
fn a_covered_bridge_joins_touching_boxes_without_a_seam_or_another_fade() {
    let frame = image();
    let left = [10, 10, 60, 90];
    let right = [60, 10, 110, 90];
    let bridge = [25, 20, 95, 80];
    let mut doc = document(&[left, right, bridge]);
    let whole = document(&[[10, 10, 110, 90]]);
    let render = |doc: &Document| {
        let masks = Redactions::new(doc, &frame, ORIGIN);
        assert_eq!(masks.masks.len(), 1);
        paint(&masks, &frame, 1.0)
    };
    let expected = render(&whole);
    assert!(render(&doc) == expected);
    assert!(render(&document(&[bridge, right, left])) == expected);
    let preview = Redactions::new_with_options(&doc, &frame, ORIGIN, None, &[(2, 1.0)], 1.0, true);
    assert!(preview.transitions.is_empty());
    assert!(paint(&preview, &frame, 1.0) == expected);

    doc.delete_selected();
    assert_eq!(Redactions::new(&doc, &frame, ORIGIN).masks.len(), 2);
    doc.undo();
    assert!(render(&doc) == expected);
}

#[test]
fn fully_covered_high_dpi_box_cannot_rescale_the_union() {
    let mut doc = document(&[[10, 10, 110, 52], [10, 48, 110, 90]]);
    let frame = image();
    let original = paint(&Redactions::new(&doc, &frame, ORIGIN), &frame, 1.0);
    // Larger than either predecessor, but completely inside their union.
    doc.begin(POINT { x: 101, y: 18 }, CLIP, 144);
    doc.end(POINT { x: 18, y: 81 }, CLIP);
    let preview = Redactions::new_with_options(&doc, &frame, ORIGIN, None, &[(2, 1.0)], 1.0, true);
    assert!(preview.transitions.is_empty());
    assert!(paint(&preview, &frame, 1.0) == original);
    assert!(paint(&Redactions::new(&doc, &frame, ORIGIN), &frame, 1.0) == original);
    // Editing the new box can expose it and restore its own scale.
    assert!(doc.nudge_selected(10, 0, CLIP));
    assert_eq!(Redactions::new(&doc, &frame, ORIGIN).masks[0].scale, 1.5);
    doc.undo();
    assert!(paint(&Redactions::new(&doc, &frame, ORIGIN), &frame, 1.0) == original);
}

#[test]
fn minority_sidebar_survives_both_aligned_and_irregular_joins() {
    for (side, page) in [(24, 248), (248, 24)] {
        let mut frame = image();
        for (i, p) in frame.pixels.chunks_exact_mut(4).enumerate() {
            p[..3].fill(if i % 120 < 24 { side } else { page });
        }
        for main in [[30, 40, 114, 60], [30, 15, 114, 85]] {
            let doc = document(&[[4, 40, 34, 60], main]);
            let masks = Redactions::new(&doc, &frame, ORIGIN);
            let mask = &masks.masks[0];
            assert_eq!(masks.masks.len(), 1);
            for (x, expected) in [(12, side), (95, page)] {
                let p = mask.background_at(x, 50).unwrap();
                assert!(
                    p[0].abs_diff(expected) < 60,
                    "x={x}, expected {expected}, got {p:?}"
                );
            }
        }
    }
}

#[test]
fn nudging_a_join_by_one_pixel_keeps_the_sidebar_gradient_stable() {
    let clip = RECT {
        right: 660,
        bottom: 160,
        ..CLIP
    };
    let mut frame = CroppedImage {
        width: clip.right,
        height: clip.bottom,
        pixels: [246, 246, 246, 255].repeat(660 * 160),
    };
    for row in frame.pixels.chunks_exact_mut(660 * 4) {
        for p in row[..153 * 4].chunks_exact_mut(4) {
            p[..3].fill(27);
        }
    }
    // Moving this box changes the proportion of light samples across 72%.
    let mut doc = document_in(clip, &[[100, 10, 650, 150], [10, 10, 110, 150]]);
    let before = Redactions::new(&doc, &frame, ORIGIN);
    assert!(doc.nudge_selected(1, 0, clip));
    let after = Redactions::new(&doc, &frame, ORIGIN);
    for masks in [&before, &after] {
        assert!(masks.masks[0].background_at(50, 80).unwrap()[0] < 60);
        assert!(masks.masks[0].background_at(500, 80).unwrap()[0] > 225);
    }
    for y in 10..150 {
        for x in 11..650 {
            let a = before.masks[0].background_at(x, y).unwrap()[0];
            let b = after.masks[0].background_at(x, y).unwrap()[0];
            assert!(a.abs_diff(b) < 24, "jump at ({x}, {y}) from {a} to {b}");
        }
    }
}

#[test]
fn dragging_reuses_the_committed_field_but_refreshes_the_draft_and_commit() {
    let mut frame = image();
    for row in frame.pixels.chunks_exact_mut(120 * 4) {
        row[..35 * 4].fill(24);
    }
    let mut doc = document(&[[10, 10, 70, 90]]);
    let preview = |doc: &Document, previous| {
        Redactions::prepare(
            doc,
            &frame,
            ORIGIN,
            1.0,
            PreviewOptions {
                previous,
                allow_blur_preview: true,
                ..Default::default()
            },
        )
    };
    let first = preview(&doc, None);
    let Surface::Field(field) = &first.masks[0].surface else {
        panic!("expected a gradient")
    };
    let original = field.base.as_ptr();
    doc.begin(POINT { x: 80, y: 25 }, CLIP, 96);
    let mut current = first;
    for x in [92, 110] {
        doc.update(POINT { x, y: 70 }, CLIP);
        current = preview(&doc, Some(current));
        let Surface::Field(field) = &current.masks[0].surface else {
            panic!("lost the gradient")
        };
        assert_eq!(field.base.as_ptr(), original);
        assert_eq!(current.transitions[0].region.rect.right, x + 3);
    }
    doc.end(POINT { x: 110, y: 70 }, CLIP);
    let committed = preview(&doc, Some(current));
    assert!(committed.transitions.is_empty());
    assert_eq!(committed.masks.len(), 2);
    assert!(doc.nudge_selected(-20, 0, CLIP));
    let joined = preview(&doc, Some(committed));
    assert_eq!(joined.masks.len(), 1);
    let fresh = Redactions::new(&doc, &frame, ORIGIN);
    assert!(paint(&joined, &frame, 1.0) == paint(&fresh, &frame, 1.0));
}

#[test]
fn wide_preview_never_samples_covered_pixels_across_uneven_blur_bins() {
    let clip = RECT {
        left: 0,
        top: 0,
        right: 731,
        bottom: 263,
    };
    let mut doc = Document {
        tool: Some(Tool::Redact),
        ..Default::default()
    };
    doc.begin(POINT { x: 17, y: 14 }, clip, 96);
    doc.end(POINT { x: 691, y: 217 }, clip);
    let secret = doc.marks[0].visual_bounds();
    doc.begin(POINT { x: 724, y: 254 }, clip, 96);
    let end = POINT { x: 7, y: 4 };
    doc.update(end, clip);
    let render = |doc: &Document, value| {
        let mut frame = CroppedImage {
            width: clip.right,
            height: clip.bottom,
            pixels: vec![255; 731 * 263 * 4],
        };
        for y in secret.top..secret.bottom {
            let a = ((y * clip.right + secret.left) * 4) as usize;
            let b = ((y * clip.right + secret.right) * 4) as usize;
            frame.pixels[a..b].fill(value);
        }
        let preview =
            Redactions::new_with_options(doc, &frame, ORIGIN, None, &[(1, 1.0)], 1.0, true);
        paint(&preview, &frame, 1.06)
    };
    assert!(render(&doc, 0) == render(&doc, 255));
    doc.end(end, clip);
    assert!(render(&doc, 0) == render(&doc, 255));
}

#[test]
fn cached_inks_match_direct_calculation_for_repeated_and_colliding_colours() {
    // Two distinct ramps and their repeats exceed the cache capacity.
    let base: Vec<_> = (0..=255u8)
        .flat_map(|v| [[v; 3], [v; 3], [v, 255 - v, 93], [v; 3]])
        .collect();
    for prefer_dark in [false, true] {
        let field = Field::new(32, 32, base.clone(), prefer_dark);
        let expected: Vec<_> = base
            .iter()
            .map(|&p| stardust_inks(p, prefer_dark))
            .collect();
        assert_eq!(field.inks, expected);
    }
}

#[test]
fn neighbouring_colours_do_not_flip_the_particle_palette() {
    for prefer_dark in [false, true] {
        // Include the problem colours at the former chroma and luminance
        // cutoffs, plus the full grayscale range in both lighting modes.
        let pairs = [
            ([158, 169, 182], [160, 170, 183]),
            ([88, 100, 117], [89, 101, 118]),
            ([154, 155, 157], [155, 156, 158]),
            ([233, 239, 253], [232, 239, 253]),
        ];
        for (a, b) in pairs
            .into_iter()
            .chain((0..255u8).map(|v| ([v; 3], [v + 1; 3])))
        {
            let left = stardust_inks(a, prefer_dark);
            let right = stardust_inks(b, prefer_dark);
            for (p, q) in left.iter().flatten().zip(right.iter().flatten()) {
                assert!(
                    p.abs_diff(*q) <= 12,
                    "{a:?} => {b:?}: {left:?} => {right:?}"
                );
            }
        }
    }
}

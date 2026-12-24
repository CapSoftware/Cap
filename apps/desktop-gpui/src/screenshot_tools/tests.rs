use super::*;
use serde_json::{Map, Value, json};

fn settings() -> ToolSettings {
    ToolSettings::default()
}

fn create(tool: Tool, point: (f64, f64)) -> Annotation {
    new_annotation(tool, &settings(), point, format!("{}-1", tool.id())).unwrap()
}

fn counter(id: &str) -> Annotation {
    new_annotation(Tool::Counter, &settings(), (10., 10.), id.to_string()).unwrap()
}

#[test]
fn every_tool_answers_to_its_own_key() {
    let expected = [
        ("v", Tool::Select),
        ("r", Tool::Rectangle),
        ("f", Tool::FilledRectangle),
        ("e", Tool::Circle),
        ("l", Tool::Line),
        ("a", Tool::Arrow),
        ("t", Tool::Text),
        ("p", Tool::Mask),
        ("h", Tool::Spotlight),
        ("c", Tool::Counter),
        ("d", Tool::Draw),
        ("m", Tool::Highlighter),
    ];
    let stock = Map::new();
    for (key, tool) in expected {
        assert_eq!(slot_for_key(&stock, key), Some(KeySlot::Tool(tool)), "{key}");
        assert_eq!(tool.shortcut().to_ascii_lowercase(), key);
    }
    assert_eq!(slot_for_key(&stock, "k"), None);
    assert_eq!(slot_for_key(&stock, "b"), None);
    assert_eq!(slot_for_key(&stock, "x"), None);
    assert_eq!(slot_for_key(&stock, "="), Some(KeySlot::SizeUp));
    assert_eq!(slot_for_key(&stock, "-"), Some(KeySlot::SizeDown));
}

#[test]
fn a_re_recorded_key_swaps_with_the_slot_that_held_it() {
    let stored = rebind_key(&Map::new(), KeySlot::Tool(Tool::Rectangle), "a");
    assert_eq!(slot_for_key(&stored, "a"), Some(KeySlot::Tool(Tool::Rectangle)));
    assert_eq!(slot_for_key(&stored, "r"), Some(KeySlot::Tool(Tool::Arrow)));
    assert_eq!(stored.len(), 2);

    let back = rebind_key(&stored, KeySlot::Tool(Tool::Rectangle), "r");
    assert!(back.is_empty(), "{back:?}");

    let fresh = rebind_key(&Map::new(), KeySlot::SizeUp, "]");
    assert_eq!(key_for(&fresh, KeySlot::SizeUp), "]");
    assert_eq!(slot_for_key(&fresh, "="), None);

    let mut broken = Map::new();
    broken.insert("Rectangle".into(), Value::from("1"));
    assert_eq!(key_for(&broken, KeySlot::Tool(Tool::Rectangle)), "r");
    for key in ["1", "6", "b", "k", "", "ab", " "] {
        assert!(!bindable_key(key), "{key:?}");
    }
    for key in ["7", "x", "=", "["] {
        assert!(bindable_key(key), "{key:?}");
    }
}

#[test]
fn the_toolbar_lists_the_tools_in_reference_order_with_unique_keys() {
    let ids: Vec<&str> = Tool::ALL.iter().map(|tool| tool.id()).collect();
    assert_eq!(
        ids,
        [
            "Select",
            "Rectangle",
            "FilledRectangle",
            "Circle",
            "Line",
            "Arrow",
            "Text",
            "Mask",
            "Spotlight",
            "Counter",
            "Draw",
            "Highlighter"
        ]
    );
    let mut keys: Vec<&str> = Tool::ALL.iter().map(|tool| tool.shortcut()).collect();
    keys.sort_unstable();
    keys.dedup();
    assert_eq!(keys.len(), Tool::ALL.len());
}

#[test]
fn number_keys_pick_the_six_sizes() {
    for (key, index) in [("1", 0), ("2", 1), ("3", 2), ("4", 3), ("5", 4), ("6", 5)] {
        assert_eq!(size_index_for_key(key), Some(index));
    }
    assert_eq!(size_index_for_key("7"), None);
    assert_eq!(size_index_for_key("0"), None);
    for tool in Tool::ALL {
        assert_eq!(ToolSettings::key_sizes(tool).len(), 6);
    }
}

#[test]
fn plus_and_minus_step_through_the_sizes_and_stop_at_the_ends() {
    assert_eq!(step_size(&STROKE_WIDTHS, 7., true), 10.);
    assert_eq!(step_size(&STROKE_WIDTHS, 7., false), 3.);
    assert_eq!(step_size(&STROKE_WIDTHS, 25., true), 25.);
    assert_eq!(step_size(&STROKE_WIDTHS, 1., false), 1.);
    assert_eq!(step_size(&TEXT_SIZES, 30., true), 36.);
    assert_eq!(step_size(&STROKE_WIDTHS, 7.2, true), 10.);
}

#[test]
fn each_tool_shows_the_reference_controls() {
    use Control::*;
    assert!(controls(Tool::Select).is_empty());
    assert_eq!(controls(Tool::FilledRectangle), &[Color]);
    assert_eq!(controls(Tool::Arrow), &[Color, Size, ArrowStyle]);
    assert_eq!(controls(Tool::Text), &[Color, TextSize, TextStyle]);
    assert_eq!(controls(Tool::Mask), &[RedactStyle, Intensity]);
    assert_eq!(controls(Tool::Spotlight), &[SpotlightShape, Dim]);
    assert_eq!(controls(Tool::Counter), &[Color, Size, CounterStyle]);
    assert!(controls(Tool::Draw).contains(&Lock));
    assert_eq!(controls(Tool::Highlighter), &[Color, Size, Lock]);
}

#[test]
fn counter_labels_cover_every_style() {
    assert_eq!(counter_label(CounterStyle::Numbers, 1), "1");
    assert_eq!(counter_label(CounterStyle::Numbers, 0), "0");
    assert_eq!(counter_label(CounterStyle::UpperLetters, 1), "A");
    assert_eq!(counter_label(CounterStyle::UpperLetters, 26), "Z");
    assert_eq!(counter_label(CounterStyle::UpperLetters, 27), "AA");
    assert_eq!(counter_label(CounterStyle::LowerLetters, 3), "c");
    assert_eq!(counter_label(CounterStyle::Roman, 4), "IV");
    assert_eq!(counter_label(CounterStyle::Roman, 9), "IX");
    assert_eq!(counter_label(CounterStyle::Roman, 1994), "MCMXCIV");
    assert_eq!(counter_label(CounterStyle::Roman, 0), "0");
    assert_eq!(counter_label(CounterStyle::UpperLetters, 0), "0");
}

#[test]
fn counters_renumber_when_one_is_deleted() {
    let mut list = vec![counter("a"), create(Tool::Rectangle, (0., 0.)), counter("b"), counter("c")];
    let labels = counter_labels(&list);
    assert_eq!(labels["a"], "1");
    assert_eq!(labels["b"], "2");
    assert_eq!(labels["c"], "3");
    assert!(!labels.contains_key("Rectangle-1"));

    list.retain(|annotation| annotation.id != "a");
    let labels = counter_labels(&list);
    assert_eq!(labels["b"], "1");
    assert_eq!(labels["c"], "2");
}

#[test]
fn a_counter_restyle_reaches_every_counter_and_honours_the_start() {
    let mut list = vec![counter("a"), counter("b"), create(Tool::Arrow, (0., 0.))];
    assert!(restyle_counters(&mut list, CounterStyle::Roman, 0));
    let labels = counter_labels(&list);
    assert_eq!(labels["a"], "0");
    assert_eq!(labels["b"], "I");
    assert!(!restyle_counters(&mut list, CounterStyle::Roman, 0));
    assert!(list[2].style.as_ref().unwrap().counter_style.is_none());
}

#[test]
fn counters_and_spotlights_reorder_the_paint_but_a_legacy_list_does_not() {
    let legacy = vec![legacy_arrow("a"), legacy_arrow("b"), legacy_arrow("c")];
    assert_eq!(
        paint_layers(&legacy),
        vec![Layer::At(0), Layer::At(1), Layer::At(2)]
    );
    assert_eq!(hit_order(&legacy), vec![2, 1, 0]);

    let list = vec![
        counter("n"),
        create(Tool::Rectangle, (0., 0.)),
        create(Tool::Highlighter, (0., 0.)),
        create(Tool::Spotlight, (0., 0.)),
    ];
    assert_eq!(
        paint_layers(&list),
        vec![Layer::At(2), Layer::At(1), Layer::Spotlight, Layer::At(0)]
    );
    assert_eq!(hit_order(&list), vec![0, 3, 1, 2]);
}

#[test]
fn a_curve_control_sits_on_the_perpendicular_through_the_midpoint() {
    let control = curve_control((0., 0.), (100., 0.), 0.25);
    assert_eq!(control, (50., 25.));
    let control = curve_control((0., 0.), (0., 100.), 0.25);
    assert_eq!(control, (-25., 50.));
    let mid = curve_midpoint((0., 0.), (100., 0.), 0.25);
    assert!((mid.0 - 50.).abs() < 1e-9 && (mid.1 - 12.5).abs() < 1e-9);
}

#[test]
fn dragging_the_bend_grip_round_trips_through_the_midpoint() {
    let (start, end) = ((10., 20.), (210., 120.));
    for bend in [-0.4, -0.1, 0., 0.22, 0.6] {
        let grip = curve_midpoint(start, end, bend);
        let back = bend_from_point(start, end, grip);
        assert!((back - bend).abs() < 1e-9, "{bend} -> {back}");
    }
    assert_eq!(bend_from_point(start, start, (0., 0.)), 0.);
}

#[test]
fn inverting_an_arrow_swaps_its_ends_and_keeps_the_bow_on_its_side() {
    let mut settings = settings();
    settings.arrow_style = ArrowStyle::Curved;
    let mut arrow =
        new_annotation(Tool::Arrow, &settings, (10., 10.), "a".into()).unwrap();
    arrow.width = 100.;
    arrow.height = 40.;
    let before = curve_midpoint(arrow_ends(&arrow).0, arrow_ends(&arrow).1, bend_of(&arrow));
    invert_arrow(&mut arrow);
    assert_eq!(arrow_ends(&arrow), ((110., 50.), (10., 10.)));
    let after = curve_midpoint(arrow_ends(&arrow).0, arrow_ends(&arrow).1, bend_of(&arrow));
    assert!((before.0 - after.0).abs() < 1e-9 && (before.1 - after.1).abs() < 1e-9);
    assert!(arrow_inverted(true, false));
    assert!(arrow_inverted(false, true));
    assert!(!arrow_inverted(true, true));
}

#[test]
fn a_fancy_arrow_tapers_from_tail_to_head() {
    let polygon = arrow_polygon((0., 0.), (200., 0.), 6., true, 1.);
    assert_eq!(polygon.len(), 7);
    assert_eq!(polygon[3], (200., 0.));
    let tail = polygon[0].1 - polygon[6].1;
    let neck = polygon[1].1 - polygon[5].1;
    let head = polygon[2].1 - polygon[4].1;
    assert!(tail < neck && neck < head, "{tail} {neck} {head}");
    assert!(arrow_polygon((5., 5.), (5., 5.), 4., true, 1.).is_empty());
}

#[test]
fn every_arrow_style_paints_and_hits_along_its_own_line() {
    for style in [ArrowStyle::Standard, ArrowStyle::Fancy, ArrowStyle::Curved, ArrowStyle::Double] {
        let mut settings = settings();
        settings.arrow_style = style;
        let mut arrow =
            new_annotation(Tool::Arrow, &settings, (0., 0.), "a".into()).unwrap();
        arrow.width = 200.;
        let ops = shape_ops(&arrow, 1.);
        let fills = ops.iter().filter(|op| matches!(op, Op::Fill { .. })).count();
        let strokes = ops.iter().filter(|op| matches!(op, Op::Stroke { .. })).count();
        let expected = match style {
            ArrowStyle::Standard | ArrowStyle::Fancy => (1, 0),
            ArrowStyle::Curved => (0, 2),
            ArrowStyle::Double => (0, 3),
        };
        assert_eq!((fills, strokes), expected, "{style:?}");
        assert_eq!(hit_styled(&arrow, (196., 0.), 4.), Some(true), "{style:?}");
        assert_eq!(hit_styled(&arrow, (100., 90.), 4.), Some(false), "{style:?}");
    }
}

#[test]
fn the_standard_head_sweeps_back_past_its_base() {
    let standard = arrow_polygon((0., 0.), (200., 0.), 7., true, 1.);
    let fancy = arrow_polygon((0., 0.), (200., 0.), 7., false, 1.);
    assert_eq!(standard.len(), 7);
    assert_eq!(standard[3], (200., 0.));
    assert!(standard[2].0 < standard[1].0);
    assert!((200. - standard[2].0 - 39.9).abs() < 0.5);
    assert!((standard[2].1 - standard[4].1 - 36.4).abs() < 0.5);
    assert!(standard[0].1 - standard[6].1 < fancy[0].1 - fancy[6].1);
    assert_eq!(fancy[0].1 - fancy[6].1, 7.);
    let chevron = chevron((100., 0.), 0., 7., 1.);
    assert_eq!(chevron.len(), 3);
    assert_eq!(chevron[1], Cmd::Line(100., 0.));
}

#[test]
fn a_line_has_no_head() {
    let mut line = create(Tool::Line, (0., 0.));
    line.width = 50.;
    line.height = 50.;
    let ops = shape_ops(&line, 1.);
    assert_eq!(ops.len(), 1);
    assert!(matches!(ops[0], Op::Stroke { round: true, .. }));
    assert_eq!(hit_styled(&line, (25., 25.), 2.), Some(true));
    assert_eq!(hit_styled(&line, (40., 10.), 2.), Some(false));
}

fn page(x: i64, y: i64) -> Option<u8> {
    if !(0..200).contains(&x) || !(0..100).contains(&y) {
        return None;
    }
    let in_line = (20..=31).contains(&y);
    let in_word = (10..=40).contains(&x) || (50..=80).contains(&x);
    Some(if in_line && in_word && x % 6 != 0 { 0 } else { 255 })
}

#[test]
fn a_highlight_snaps_to_the_line_and_the_words_it_touches() {
    let stroke = [[15., 27.], [40., 29.], [70., 26.]];
    let band = snap_highlight(&stroke, page).unwrap();
    let pad = 2.;
    assert_eq!(band.top, 20. - pad);
    assert_eq!(band.bottom, 32. + pad);
    assert_eq!(band.x0, 10. - pad + if 10 % 6 == 0 { 1. } else { 0. });
    assert_eq!(band.x1, 81. + pad);
}

#[test]
fn a_highlight_over_nothing_or_drawn_steeply_does_not_snap() {
    assert_eq!(snap_highlight(&[[100., 70.], [190., 72.]], page), None);
    assert_eq!(snap_highlight(&[[15., 5.], [20., 90.]], page), None);
    assert_eq!(snap_highlight(&[[15., 27.]], page), None);
}

#[test]
fn a_snapped_band_becomes_a_straight_stroke_as_tall_as_the_band() {
    let mut highlight = create(Tool::Highlighter, (0., 0.));
    apply_band(
        &mut highlight,
        Band {
            x0: 8.,
            x1: 83.,
            top: 18.,
            bottom: 34.,
        },
    );
    assert_eq!((highlight.x, highlight.y, highlight.width, highlight.height), (8., 18., 75., 16.));
    assert_eq!(highlight.stroke_width, 16.);
    assert_eq!(draw_points(&highlight), vec![[8., 26.], [83., 26.]]);
    let ops = shape_ops(&highlight, 1.);
    assert!(matches!(ops[0], Op::Stroke { round: false, .. }));
}

#[test]
fn smoothing_keeps_the_ends_and_takes_out_the_tremor() {
    let jagged: Vec<[f64; 2]> = (0..20)
        .map(|i| [f64::from(i) * 5., if i % 2 == 0 { 0. } else { 6. }])
        .collect();
    let smooth = smooth_stroke(&jagged);
    assert_eq!(smooth.first(), jagged.first());
    assert_eq!(smooth.last(), jagged.last());
    let roughness = |points: &[[f64; 2]]| {
        points
            .windows(3)
            .map(|w| (w[0][1] - 2. * w[1][1] + w[2][1]).powi(2))
            .sum::<f64>()
            / points.len() as f64
    };
    assert!(roughness(&smooth) < roughness(&jagged) / 4.);
    let short = [[0., 0.], [1., 1.]];
    assert_eq!(smooth_stroke(&short), short.to_vec());
}

#[test]
fn each_redaction_style_maps_to_its_filter_and_a_safe_fallback() {
    use cap_gpui_kernels::screenshot::Redaction;
    let mask = |style: RedactStyle| {
        let mut settings = settings();
        settings.redact_style = style;
        new_annotation(Tool::Mask, &settings, (0., 0.), "m".into()).unwrap()
    };
    assert_eq!(kernel_redaction(&mask(RedactStyle::Pixelate)), Some(Redaction::NoisyPixelate));
    assert_eq!(kernel_redaction(&mask(RedactStyle::SecureBlur)), Some(Redaction::SecureBlur));
    assert_eq!(kernel_redaction(&mask(RedactStyle::SmoothBlur)), Some(Redaction::Legacy));
    assert_eq!(kernel_redaction(&mask(RedactStyle::BlackOut)), None);
    assert_eq!(mask(RedactStyle::BlackOut).mask_type, Some(MaskType::Pixelate));
    assert_eq!(mask(RedactStyle::SmoothBlur).mask_type, Some(MaskType::Blur));
    assert!(mask(RedactStyle::SecureBlur).validate().is_ok());

    let mut black = mask(RedactStyle::BlackOut);
    black.width = 30.;
    black.height = 10.;
    assert_eq!(
        shape_ops(&black, 1.),
        vec![Op::Fill {
            path: rect_path(Rect { x: 0., y: 0., width: 30., height: 10. }),
            color: ([0, 0, 0], 1.),
        }]
    );
    assert_eq!(
        kernel_redaction(&legacy_mask()),
        Some(Redaction::Legacy)
    );
    assert_eq!(redact_seed("abc"), redact_seed("abc"));
    assert_ne!(redact_seed("abc"), redact_seed("abd"));
}

#[test]
fn spotlights_share_one_dim_and_skip_empty_shapes() {
    let mut light = create(Tool::Spotlight, (10., 10.));
    light.width = 40.;
    light.height = 20.;
    let mut empty = create(Tool::Spotlight, (50., 50.));
    empty.opacity = 0.9;
    let list = vec![light.clone(), empty, legacy_arrow("a")];
    let (found, dim) = spotlights(&list);
    assert_eq!(found.len(), 1);
    assert_eq!(dim, DEFAULT_SPOTLIGHT_DIM);
    assert!(shape_ops(&light, 1.).is_empty());
    assert!(spotlights(&[legacy_arrow("a")]).0.is_empty());
}

#[test]
fn fixed_distances_follow_the_export_scale() {
    let mut filled = create(Tool::FilledRectangle, (0., 0.));
    filled.width = 40.;
    filled.height = 30.;
    assert_eq!(shadow_offset(&filled, 1.), 2.);
    assert_eq!(shadow_offset(&filled, 2.), 4.);
    let at_one = arrow_polygon((0., 0.), (200., 0.), 1., true, 1.);
    let at_two = arrow_polygon((0., 0.), (400., 0.), 2., true, 2.);
    for (a, b) in at_one.iter().zip(&at_two) {
        assert!((a.0 * 2. - b.0).abs() < 1e-9 && (a.1 * 2. - b.1).abs() < 1e-9);
    }
}

#[test]
fn a_shadow_follows_the_setting_and_never_reaches_old_annotations() {
    let mut rect = create(Tool::Rectangle, (0., 0.));
    rect.width = 20.;
    rect.height = 20.;
    let ops = shape_ops(&rect, 1.);
    let shadow = shadow_ops(&rect, &ops, 1.);
    assert_eq!(shadow.len(), ops.len() * 4);
    let bounds = ops_bounds(&ops).unwrap();
    let reach = ops_bounds(&shadow).unwrap();
    assert!((reach.y + reach.height - (bounds.y + bounds.height) - 6.5).abs() < 1e-9);

    let mut off = settings();
    off.draw_shadow = false;
    let plain = new_annotation(Tool::Rectangle, &off, (0., 0.), "p".into()).unwrap();
    assert!(shadow_ops(&plain, &ops, 1.).is_empty());
    assert!(shadow_ops(&legacy_arrow("a"), &ops, 1.).is_empty());
    let highlight = create(Tool::Highlighter, (0., 0.));
    assert!(shadow_ops(&highlight, &ops, 1.).is_empty());
}

#[test]
fn the_size_control_resizes_each_kind_its_own_way() {
    let mut rect = create(Tool::Rectangle, (0., 0.));
    assert!(apply_size(&mut rect, 12.));
    assert_eq!(rect.stroke_width, 12.);
    assert!(!apply_size(&mut rect, 12.));

    let mut badge = counter("n");
    assert_eq!(badge.width, 28.);
    let center = (badge.x + badge.width / 2., badge.y + badge.height / 2.);
    assert_eq!(size_of(&badge), Some(20.));
    assert!(apply_size(&mut badge, 45.));
    assert!((badge.width - 63.).abs() < 1e-9 && badge.width == badge.height);
    let moved = (badge.x + badge.width / 2. - center.0, badge.y + badge.height / 2. - center.1);
    assert!(moved.0.abs() < 1e-9 && moved.1.abs() < 1e-9);

    let mut band = create(Tool::Highlighter, (0., 0.));
    assert_eq!(band.stroke_width, 14.);
    assert_eq!(size_of(&band), Some(7.));
    assert!(apply_size(&mut band, 25.));
    assert_eq!(band.stroke_width, 50.);

    let mut text = create(Tool::Text, (0., 100.));
    let baseline = text.y + text.height;
    assert!(apply_size(&mut text, 60.));
    assert_eq!(text.height, 60.);
    assert_eq!(text.y + text.height, baseline);

    let mut filled = create(Tool::FilledRectangle, (0., 0.));
    assert!(!apply_size(&mut filled, 10.));
}

#[test]
fn colour_goes_to_the_field_each_tool_paints_with() {
    let mut filled = create(Tool::FilledRectangle, (0., 0.));
    assert!(apply_color(&mut filled, "#3B82F6"));
    assert_eq!(filled.fill_color, "#3B82F6");
    assert_eq!(color_of(&filled), "#3B82F6");
    let mut arrow = create(Tool::Arrow, (0., 0.));
    assert!(apply_color(&mut arrow, "#000000"));
    assert_eq!(arrow.stroke_color, "#000000");
    let mut mask = create(Tool::Mask, (0., 0.));
    assert!(!apply_color(&mut mask, "#000000"));
    assert_eq!(contrast([255, 255, 255]), [0, 0, 0]);
    assert_eq!(contrast([240, 86, 86]), [255, 255, 255]);
}

#[test]
fn favourites_are_unique_and_capped() {
    let mut favorites = Vec::new();
    for index in 0..FAVORITES_LIMIT {
        assert!(add_favorite(&mut favorites, &format!("#0000{index:02}")).is_ok());
    }
    assert!(add_favorite(&mut favorites, "#000000").is_ok());
    assert_eq!(favorites.len(), FAVORITES_LIMIT);
    assert!(add_favorite(&mut favorites, "#ABCDEF").is_err());
    assert_eq!(normalize_hex("abcdef"), Some("#ABCDEF".into()));
    assert_eq!(normalize_hex("#abc"), None);
}

#[test]
fn the_annotate_settings_default_to_the_reference() {
    let defaults = ToolSettings::from_map(&Map::new());
    assert_eq!(defaults, ToolSettings::default());
    assert!(!defaults.inverse_arrow);
    assert!(defaults.smooth_drawing);
    assert!(defaults.draw_shadow);
    assert!(!defaults.show_color_names);
    assert_eq!(defaults.tool, Tool::Rectangle);
    assert_eq!(defaults.color, DEFAULT_COLOR);
    assert_eq!(defaults.text_size, 30.);
    assert_eq!(defaults.redact_style, RedactStyle::Pixelate);
    assert_eq!(defaults.spotlight_shape, SpotlightShape::RoundedRectangle);
}

#[test]
fn the_tool_options_round_trip_and_survive_junk() {
    let mut settings = ToolSettings::default();
    settings.tool = Tool::Counter;
    settings.color = "#3B82F6".into();
    settings.arrow_style = ArrowStyle::Double;
    settings.text_style = TextStyle::MonoBox;
    settings.counter_style = CounterStyle::Roman;
    settings.counter_start = 0;
    settings.favorites = vec!["#112233".into()];
    settings.inverse_arrow = true;
    settings.smooth_drawing = false;
    assert_eq!(ToolSettings::from_map(&settings.to_map()), settings);

    let junk = json!({
        "tool": "Laser",
        "color": "red",
        "strokeWidth": -5,
        "arrowStyle": "sparkly",
        "redactLevel": 999,
        "favoriteColors": ["#112233", "nope", "#112233"],
        "drawShadow": "yes"
    });
    let read = ToolSettings::from_map(junk.as_object().unwrap());
    assert_eq!(read.tool, Tool::Rectangle);
    assert_eq!(read.color, DEFAULT_COLOR);
    assert_eq!(read.stroke_width, 1.);
    assert_eq!(read.arrow_style, ArrowStyle::Standard);
    assert_eq!(read.redact_level, REDACT_RANGE.1);
    assert_eq!(read.favorites, vec!["#112233".to_string()]);
    assert!(read.draw_shadow);
}

fn legacy_arrow(id: &str) -> Annotation {
    serde_json::from_value(json!({
        "id": id, "type": "arrow", "x": 1.0, "y": 2.0, "width": 30.0, "height": 40.0,
        "strokeColor": "#F05656", "strokeWidth": 4.0, "fillColor": "transparent",
        "opacity": 1.0, "rotation": 0.0, "text": null
    }))
    .unwrap()
}

fn legacy_mask() -> Annotation {
    serde_json::from_value(json!({
        "id": "m", "type": "mask", "x": 1.0, "y": 2.0, "width": 30.0, "height": 40.0,
        "strokeColor": "transparent", "strokeWidth": 0.0, "fillColor": "transparent",
        "opacity": 1.0, "rotation": 0.0, "text": null, "maskType": "pixelate", "maskLevel": 7.0
    }))
    .unwrap()
}

#[test]
fn annotations_saved_before_the_new_tools_load_and_save_unchanged() {
    let saved = json!([
        {"id":"a","type":"arrow","x":1.0,"y":2.0,"width":30.0,"height":40.0,"strokeColor":"#F05656","strokeWidth":4.0,"fillColor":"transparent","opacity":1.0,"rotation":0.0,"text":null,"maskType":null,"maskLevel":null,"points":null},
        {"id":"r","type":"rectangle","x":5.0,"y":6.0,"width":7.0,"height":8.0,"strokeColor":"#000000","strokeWidth":2.0,"fillColor":"#ffffff","opacity":0.5,"rotation":0.0,"text":null,"maskType":null,"maskLevel":null,"points":null},
        {"id":"t","type":"text","x":5.0,"y":6.0,"width":150.0,"height":40.0,"strokeColor":"#F05656","strokeWidth":0.0,"fillColor":"transparent","opacity":1.0,"rotation":0.0,"text":"Hi","maskType":null,"maskLevel":null,"points":null},
        {"id":"m","type":"mask","x":5.0,"y":6.0,"width":70.0,"height":80.0,"strokeColor":"transparent","strokeWidth":0.0,"fillColor":"transparent","opacity":1.0,"rotation":0.0,"text":null,"maskType":"blur","maskLevel":7.0,"points":null},
        {"id":"d","type":"draw","x":5.0,"y":6.0,"width":10.0,"height":10.0,"strokeColor":"#F05656","strokeWidth":4.0,"fillColor":"transparent","opacity":1.0,"rotation":0.0,"text":null,"maskType":null,"maskLevel":null,"points":[[0.0,0.0],[1.0,1.0]]},
        {"id":"c","type":"circle","x":5.0,"y":6.0,"width":10.0,"height":10.0,"strokeColor":"#F05656","strokeWidth":4.0,"fillColor":"transparent","opacity":1.0,"rotation":0.0,"text":null,"maskType":null,"maskLevel":null,"points":null}
    ]);
    let list: Vec<Annotation> = serde_json::from_value(saved.clone()).unwrap();
    assert!(list.iter().all(|annotation| annotation.style.is_none()));
    assert!(list.iter().all(|annotation| annotation.validate().is_ok()));
    assert_eq!(serde_json::to_value(&list).unwrap(), saved);
    for annotation in &list {
        assert_eq!(tool_for_annotation(annotation).kind(), None);
        assert!(shadow_ops(annotation, &shape_ops(annotation, 1.), 1.).is_empty());
    }
    assert_eq!(kernel_redaction(&list[3]), Some(cap_gpui_kernels::screenshot::Redaction::Legacy));
}

#[test]
fn a_whole_saved_project_without_the_new_tools_still_loads() {
    let config: cap_project::ProjectConfiguration = serde_json::from_value(json!({
        "annotations": [{"id":"a","type":"arrow","x":1.0,"y":2.0,"width":30.0,"height":40.0,"strokeColor":"#F05656","strokeWidth":4.0,"fillColor":"transparent","opacity":1.0,"rotation":0.0,"text":null}]
    }))
    .unwrap();
    assert_eq!(config.annotations.len(), 1);
    assert!(config.annotations[0].style.is_none());
}

#[test]
fn every_new_tool_saves_with_a_type_old_builds_read_and_round_trips() {
    for tool in Tool::ALL.into_iter().filter(|tool| *tool != Tool::Select) {
        let mut annotation = create(tool, (20., 30.));
        annotation.width = annotation.width.max(40.);
        annotation.height = annotation.height.max(20.);
        let value = serde_json::to_value(&annotation).unwrap();
        let kind = value["type"].as_str().unwrap();
        assert!(
            ["arrow", "circle", "rectangle", "text", "mask", "draw"].contains(&kind),
            "{tool:?}: {kind}"
        );
        assert!(value.get("style").is_some(), "{tool:?}");
        let back: Annotation = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&back).unwrap(), value, "{tool:?}");
        assert_eq!(tool_for_annotation(&back), tool, "{tool:?}");
        assert!(back.validate().is_ok(), "{tool:?}");

        let mut old = value.clone();
        old.as_object_mut().unwrap().remove("style");
        let old: Annotation = serde_json::from_value(old).unwrap();
        assert!(old.validate().is_ok(), "{tool:?}");
    }
}

#[test]
fn a_style_from_a_newer_build_reads_what_it_can() {
    let annotation: Annotation = serde_json::from_value(json!({
        "id":"x","type":"arrow","x":0.0,"y":0.0,"width":10.0,"height":10.0,
        "strokeColor":"#000000","strokeWidth":2.0,"fillColor":"transparent",
        "opacity":1.0,"rotation":0.0,"text":null,
        "style": {"kind": "laser", "arrowStyle": "curved", "bend": "far", "glow": true}
    }))
    .unwrap();
    let style = annotation.style.unwrap();
    assert_eq!(style.kind, None);
    assert_eq!(style.arrow_style, Some(ArrowStyle::Curved));
    assert_eq!(style.bend, None);

    let broken: Annotation = serde_json::from_value(json!({
        "id":"y","type":"rectangle","x":0.0,"y":0.0,"width":10.0,"height":10.0,
        "strokeColor":"#000000","strokeWidth":2.0,"fillColor":"transparent",
        "opacity":1.0,"rotation":0.0,"text":null,"style": 7
    }))
    .unwrap();
    assert!(broken.style.is_none());
}

#[test]
fn duplicates_get_a_new_id_and_shift_drags_keep_one_axis() {
    let rect = create(Tool::Rectangle, (10., 10.));
    let copy = duplicate(&rect, "copy".into(), (16., 16.));
    assert_eq!(copy.id, "copy");
    assert_eq!((copy.x, copy.y), (26., 26.));
    assert_eq!(copy.style, rect.style);
    assert_eq!(lock_axis(10., -3.), (10., 0.));
    assert_eq!(lock_axis(2., -30.), (0., -30.));
}

#[test]
fn a_closing_popover_fades_over_200_ms_with_the_measured_curve() {
    use std::time::Duration;
    assert_eq!(popover_fade_opacity(Duration::ZERO), 1.);
    assert_eq!(popover_fade_opacity(POPOVER_FADE), 0.);
    assert_eq!(popover_fade_opacity(Duration::from_millis(400)), 0.);
    let mut previous = 1.;
    for ms in (0..=200).step_by(4) {
        let opacity = popover_fade_opacity(Duration::from_millis(ms));
        assert!(opacity <= previous, "{ms}");
        previous = opacity;
    }
    let crossing = |level: f32| {
        (0..=2000)
            .map(|tenth| f64::from(tenth) / 10.)
            .find(|ms| popover_fade_opacity(Duration::from_secs_f64(ms / 1000.)) <= level)
            .unwrap()
    };
    // The reference fades 5-95% in about 150 ms (MOTION-SPEC rows 69-70).
    let span = crossing(0.05) - crossing(0.95);
    assert!((span - 150.).abs() <= 16., "{span}");
}

#[test]
fn arrow_keys_nudge_one_point_and_ten_with_shift() {
    assert_eq!(nudge("left", false), Some((-1., 0.)));
    assert_eq!(nudge("right", false), Some((1., 0.)));
    assert_eq!(nudge("up", true), Some((0., -10.)));
    assert_eq!(nudge("down", true), Some((0., 10.)));
    assert_eq!(nudge("a", false), None);
}

#[test]
fn a_fresh_install_starts_on_the_reference_defaults() {
    let defaults = ToolSettings::default();
    assert_eq!(defaults.tool, Tool::Rectangle);
    assert_eq!(defaults.color, "#F93442");
    assert_eq!(defaults.stroke_width, 7.);
    for tool in [Tool::Rectangle, Tool::Arrow, Tool::Draw, Tool::Highlighter] {
        assert_eq!(defaults.size_for(tool), 7., "{tool:?}");
    }
    assert_eq!(STROKE_WIDTHS, [1., 3., 7., 10., 15., 25.]);
    assert_eq!(defaults.arrow_style, ArrowStyle::Standard);
    assert_eq!((defaults.text_size, defaults.text_style), (30., TextStyle::Standard));
    assert_eq!(defaults.redact_style, RedactStyle::Pixelate);
    let knob = (defaults.redact_level - REDACT_RANGE.0) / (REDACT_RANGE.1 - REDACT_RANGE.0);
    assert!((knob - 0.29).abs() < 0.005, "{knob}");
    assert_eq!(
        (defaults.spotlight_shape, defaults.spotlight_dim),
        (SpotlightShape::RoundedRectangle, 0.45)
    );
    assert_eq!((defaults.counter_start, defaults.counter_size), (1, 20.));
    assert_eq!(COUNTER_SIZES, [11., 14., 20., 24., 31., 45.]);
    assert!(!defaults.lock_canvas);
    assert!(defaults.draw_shadow);
    let palette: Vec<&str> = PALETTE.iter().map(|(hex, _)| *hex).collect();
    assert_eq!(
        palette,
        [
            "#000000", "#F93442", "#FF8C00", "#FFE100", "#40D652", "#2ECFC2", "#007AFF",
            "#8A52FF", "#FF2E6B", "#FFFFFF"
        ]
    );
}

#[test]
fn stored_choices_survive_the_new_defaults() {
    let mut map = Map::new();
    map.insert(keys::COLOR.into(), json!("#123456"));
    map.insert(keys::STROKE_WIDTH.into(), json!(4.));
    map.insert(keys::TOOL.into(), json!("Arrow"));
    let read = ToolSettings::from_map(&map);
    assert_eq!((read.color.as_str(), read.stroke_width, read.tool), ("#123456", 4., Tool::Arrow));
}

#[test]
fn shift_squares_a_shape_to_the_pointer_distance_over_root_two() {
    let (width, height) = square_from_drag(120., 40.);
    assert!((width - 89.44).abs() < 0.01 && width == height);
    assert_eq!(square_from_drag(-30., 40.), (-35.35533905932737, 35.35533905932737));
}

#[test]
fn the_pen_keeps_every_third_sample_and_ends_on_the_last_kept() {
    let samples: Vec<[f64; 2]> = (0..11).map(|i| [f64::from(i) * 10., 0.]).collect();
    let kept = pen_samples(&samples);
    assert_eq!(kept, [[0., 0.], [10., 0.], [40., 0.], [70., 0.], [100., 0.]]);
    let curve = pen_curve(&kept);
    assert_eq!(curve.first(), Some(&[0., 0.]));
    let end = curve.last().unwrap();
    assert!((end[0] - 100.).abs() < 1e-9 && end[1].abs() < 1e-9);
    // 30 moves of 10 pt end on move 28: 20 pt short, about 17 with the round cap.
    let thirty: Vec<[f64; 2]> = (0..=30).map(|i| [f64::from(i) * 10., 0.]).collect();
    assert_eq!(pen_samples(&thirty).last(), Some(&[280., 0.]));
    assert_eq!(pen_samples(&samples[..2]), [[0., 0.], [10., 0.]]);
}

#[test]
fn one_redaction_style_covers_every_region() {
    let mut regions = vec![create(Tool::Mask, (0., 0.)), create(Tool::Mask, (50., 50.))];
    regions[1].id = "second".into();
    regions.push(create(Tool::Rectangle, (0., 0.)));
    assert!(restyle_redactions(&mut regions, RedactStyle::BlackOut));
    for region in &regions[..2] {
        assert_eq!(redact_style_of(region), Some(RedactStyle::BlackOut));
    }
    assert_eq!(regions[2].style.as_ref().unwrap().redact_style, None);
    assert!(!restyle_redactions(&mut regions, RedactStyle::BlackOut));
}

#[test]
fn an_unfilled_shape_is_hit_on_its_stroke_only() {
    for tool in [Tool::Rectangle, Tool::Circle] {
        let mut shape = create(tool, (0., 0.));
        shape.width = 100.;
        shape.height = 60.;
        let reach = shape.stroke_width / 2. + 3.;
        assert_eq!(hit_styled(&shape, (50., 30.), reach), Some(false), "{tool:?}");
        assert_eq!(hit_styled(&shape, (100. + 5., 30.), reach), Some(true), "{tool:?}");
        assert_eq!(hit_styled(&shape, (100. + 8., 30.), reach), Some(false), "{tool:?}");
    }
    let mut filled = create(Tool::FilledRectangle, (0., 0.));
    filled.width = 100.;
    filled.height = 60.;
    assert_eq!(hit_styled(&filled, (50., 30.), 4.), None);
}

#[test]
fn the_caret_is_on_600_ms_of_each_second() {
    use std::time::Duration;
    assert!(caret_visible(Duration::ZERO));
    assert!(caret_visible(Duration::from_millis(599)));
    assert!(!caret_visible(Duration::from_millis(600)));
    assert!(caret_visible(Duration::from_millis(1000)));
    assert_eq!(caret_next_change(Duration::from_millis(100)), Duration::from_millis(500));
    assert_eq!(caret_next_change(Duration::from_millis(700)), Duration::from_millis(300));
}

#[test]
fn a_new_text_box_starts_empty_at_the_reference_width() {
    let text = create(Tool::Text, (0., 100.));
    assert_eq!(text.text.as_deref(), Some(""));
    assert!((text.width - 100.).abs() < 1e-9);
}

#[test]
fn the_pen_cursors_follow_the_width() {
    assert_eq!(pen_cursor_size(Tool::Draw, 7., 1.), Some((9., 9.)));
    assert_eq!(pen_cursor_size(Tool::Draw, 25., 1.), Some((27., 27.)));
    assert_eq!(pen_cursor_size(Tool::Highlighter, 7., 1.), Some((9., 16.)));
    assert_eq!(pen_cursor_size(Tool::Highlighter, 25., 1.), Some((27., 52.)));
    assert_eq!(pen_cursor_size(Tool::Rectangle, 7., 1.), None);
}

#[test]
fn shift_snaps_a_pen_leg_to_the_nearest_45_degrees() {
    let (dx, dy) = snap_angle(100., -51.);
    assert!((dy).abs() < 1e-9 && (dx - 100f64.hypot(51.)).abs() < 1e-9);
    let (dx, dy) = snap_angle(70., 75.);
    assert!((dx - dy).abs() < 1e-9 && dx > 0.);
    let (dx, dy) = snap_angle(-60., -70.);
    assert!((dx - dy).abs() < 1e-9 && dx < 0.);
    let (dx, dy) = snap_angle(10., 100.);
    assert!(dx.abs() < 1e-9 && dy > 0.);
}

#[test]
fn the_live_pen_reaches_the_pointer_and_the_drawn_one_ends_short() {
    let samples: Vec<[f64; 2]> = (0..12).map(|i| [f64::from(i) * 10., 0.]).collect();
    let live = pen_points(&samples, None, true);
    assert_eq!(live.last(), Some(&[110., 0.]));
    let drawn = pen_points(&samples, None, false);
    let end = drawn.last().unwrap();
    assert!((end[0] - 100.).abs() < 1e-9);
    let leg = pen_points(&samples, Some(4), false);
    assert_eq!(leg.last(), Some(&[110., 0.]));
}

#[test]
fn boxed_text_keeps_its_colour_on_a_tint_or_white() {
    let red = ([249, 52, 66], 1.);
    let boxed = text_look(TextStyle::Box, red, 30., 1.);
    assert_eq!(boxed.color, red);
    assert_eq!(boxed.boxed.unwrap().0, ([255, 239, 240], 1.));
    assert_eq!(text_look(TextStyle::MonoBox, red, 30., 1.).boxed.unwrap().0, ([255, 255, 255], 1.));
    let pill = text_look(TextStyle::RoundedBox, red, 30., 1.);
    let rect = text_box(0., 100., 58., 30., pill.box_pad);
    assert!((rect.height - 48.6).abs() < 1e-9 && (rect.width - 94.).abs() < 1e-9);
}

#[test]
fn curved_and_double_arrows_start_straight() {
    for style in [ArrowStyle::Curved, ArrowStyle::Double] {
        let mut settings = settings();
        settings.arrow_style = style;
        let arrow = new_annotation(Tool::Arrow, &settings, (0., 0.), "a".into()).unwrap();
        assert_eq!(bend_of(&arrow), 0., "{style:?}");
    }
}

#[test]
fn an_editor_saves_only_the_choices_it_changed() {
    let mut settings = settings();
    let mut saved = settings.to_map();
    settings.color = "#007AFF".into();
    assert_eq!(settings.save_changes(&mut saved), [keys::COLOR.to_string()]);
    assert_eq!(saved.get(keys::COLOR), Some(&json!("#007AFF")));
    assert!(settings.save_changes(&mut saved).is_empty());
}

#[test]
fn a_new_badge_continues_the_counters_on_the_canvas() {
    let mut first = counter("a");
    let entry = first.style.as_mut().unwrap();
    entry.counter_start = Some(1);
    entry.counter_style = Some(CounterStyle::Numbers);
    let mut settings = settings();
    settings.counter_start = 10;
    settings.counter_style = CounterStyle::Roman;
    let mut next = new_annotation(Tool::Counter, &settings, (40., 40.), "b".into()).unwrap();
    continue_counters(&mut next, std::slice::from_ref(&first));
    let labels = counter_labels(&[first, next]);
    assert_eq!(labels["b"], "2");
}

#[test]
fn a_thin_curved_arrow_is_hit_on_its_head() {
    let mut settings = settings();
    settings.arrow_style = ArrowStyle::Curved;
    settings.stroke_width = 1.;
    let mut arrow = new_annotation(Tool::Arrow, &settings, (0., 0.), "a".into()).unwrap();
    arrow.width = 200.;
    arrow.stroke_width = 1.;
    let head: Vec<(f64, f64)> = shape_ops(&arrow, 1.)
        .iter()
        .skip(1)
        .flat_map(|op| op.path().iter())
        .filter_map(|cmd| match *cmd {
            Cmd::Move(x, y) | Cmd::Line(x, y) => Some((x, y)),
            _ => None,
        })
        .collect();
    let tip = head.iter().copied().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap();
    assert!(tip.1.abs() > 3., "{tip:?}");
    assert_eq!(hit_styled(&arrow, tip, 2.), Some(true));
}

#[test]
fn the_counter_menu_reads_the_canvas() {
    let mut roman = counter("a");
    let entry = roman.style.as_mut().unwrap();
    entry.counter_style = Some(CounterStyle::Roman);
    entry.counter_start = Some(10);
    assert_eq!(counter_sequence(&[roman]), Some((CounterStyle::Roman, 10)));
    assert_eq!(counter_sequence(&[create(Tool::Rectangle, (0., 0.))]), None);
}

#[test]
fn a_bowed_arrow_is_not_hit_on_its_chord() {
    let mut settings = settings();
    settings.arrow_style = ArrowStyle::Curved;
    let mut arrow = new_annotation(Tool::Arrow, &settings, (0., 0.), "a".into()).unwrap();
    arrow.width = 200.;
    arrow.style.as_mut().unwrap().bend = Some(0.5);
    assert_eq!(hit_styled(&arrow, (100., 0.), 2.), Some(false));
}

#[test]
fn saved_colours_from_two_editors_merge() {
    let stored = vec!["#111111".to_string()];
    let ops = favorite_ops(&[], &["#222222".to_string()]);
    let mut list = stored.clone();
    apply_favorite_ops(&mut list, &ops);
    assert_eq!(list, ["#222222", "#111111"]);
    let removal = favorite_ops(&list, &["#111111".to_string()]);
    apply_favorite_ops(&mut list, &removal);
    assert_eq!(list, ["#111111"]);
}

#[test]
fn an_updated_saved_colour_keeps_its_slot() {
    let before: Vec<String> = ["#AAAAAA", "#BBBBBB", "#CCCCCC"].map(String::from).into();
    let mut after = before.clone();
    after[1] = "#DDDDDD".into();
    let ops = favorite_ops(&before, &after);
    assert_eq!(ops, [FavoriteOp::Replace("#BBBBBB".into(), "#DDDDDD".into())]);
    let mut stored = before.clone();
    apply_favorite_ops(&mut stored, &ops);
    assert_eq!(stored, after);

    let mut elsewhere: Vec<String> = ["#EEEEEE", "#AAAAAA", "#CCCCCC"].map(String::from).into();
    apply_favorite_ops(&mut elsewhere, &ops);
    assert_eq!(elsewhere, ["#DDDDDD", "#EEEEEE", "#AAAAAA", "#CCCCCC"]);
}

#[test]
fn every_tool_sits_in_exactly_one_toolbar_slot() {
    for tool in Tool::ALL {
        let slots = TOOL_SLOTS
            .iter()
            .filter(|slot| match slot {
                ToolSlot::Single(single) => *single == tool,
                ToolSlot::Group(group) => group.tools().contains(&tool),
            })
            .count();
        assert_eq!(slots, 1, "{tool:?}");
        assert!(TOOL_SLOTS.contains(&slot_of(tool)), "{tool:?}");
    }
    assert_eq!(
        ToolGroup::Shapes.tools(),
        [
            Tool::Rectangle,
            Tool::FilledRectangle,
            Tool::Circle,
            Tool::Line,
            Tool::Arrow
        ]
    );
}

#[test]
fn a_grouped_button_shows_the_active_tool_then_the_last_used() {
    let mut settings = ToolSettings::default();
    assert_eq!(settings.shown_in(ToolGroup::Shapes), Tool::Rectangle);
    assert_eq!(settings.shown_in(ToolGroup::Pens), Tool::Draw);
    settings.tool = Tool::Arrow;
    settings.remember_tool(Tool::Arrow);
    settings.tool = Tool::Text;
    settings.remember_tool(Tool::Text);
    assert_eq!(settings.shown_in(ToolGroup::Shapes), Tool::Arrow);

    let reloaded = ToolSettings::from_map(&settings.to_map());
    assert_eq!(reloaded.shown_in(ToolGroup::Shapes), Tool::Arrow);
    assert_eq!(reloaded.tool, Tool::Text);

    let mut stored = Map::new();
    stored.insert(keys::TOOL.into(), Value::from(Tool::Highlighter.id()));
    stored.insert(keys::LAST_SHAPE.into(), Value::from(Tool::Draw.id()));
    let loaded = ToolSettings::from_map(&stored);
    assert_eq!(loaded.last_in(ToolGroup::Pens), Tool::Highlighter);
    assert_eq!(loaded.last_in(ToolGroup::Shapes), Tool::Rectangle);
}

fn sized(tool: Tool, x: f64, y: f64, width: f64, height: f64) -> Annotation {
    let mut annotation = create(tool, (x, y));
    annotation.x = x;
    annotation.y = y;
    annotation.width = width;
    annotation.height = height;
    annotation
}

#[test]
fn a_drawing_press_inside_an_object_draws_and_its_edge_grabs() {
    let filled = sized(Tool::FilledRectangle, 100., 100., 200., 100.);
    assert!(
        !edge_hit(&filled, (200., 150.), 8.),
        "inside a filled box: text and shapes draw"
    );
    assert!(
        edge_hit(&filled, (100., 150.), 8.),
        "its edge still grabs it"
    );

    let outline = sized(Tool::Rectangle, 100., 100., 200., 100.);
    assert!(
        !edge_hit(&outline, (150., 130.), 8.),
        "an arrow starts inside a rectangle"
    );
    assert!(edge_hit(&outline, (300., 150.), 8.));

    let spotlight = sized(Tool::Spotlight, 100., 100., 200., 100.);
    for point in [(200., 150.), (100., 150.), (300., 100.)] {
        assert!(
            !edge_hit(&spotlight, point, 8.),
            "a spotlight never takes a press: {point:?}"
        );
    }

    let redaction = sized(Tool::Mask, 100., 100., 200., 100.);
    assert!(!edge_hit(&redaction, (200., 150.), 8.));

    let mut arrow = create(Tool::Arrow, (100., 100.));
    arrow.width = 200.;
    arrow.height = 0.;
    assert!(edge_hit(&arrow, (200., 100.), 8.), "an arrow is all edge");
}

#[test]
fn labels_move_with_any_tool_and_each_tool_takes_what_it_makes() {
    let text = create(Tool::Text, (0., 0.));
    let badge = counter("badge");
    let redaction = create(Tool::Mask, (0., 0.));
    let filled = create(Tool::FilledRectangle, (0., 0.));
    let spotlight = create(Tool::Spotlight, (0., 0.));
    let band = create(Tool::Highlighter, (0., 0.));
    let arrow = create(Tool::Arrow, (0., 0.));
    for tool in [Tool::Arrow, Tool::Rectangle, Tool::Draw, Tool::Mask] {
        assert_eq!(grab_for(tool, &text), Grab::Body, "{tool:?} text");
        assert_eq!(grab_for(tool, &badge), Grab::Body, "{tool:?} counter");
    }
    assert_eq!(grab_for(Tool::Mask, &redaction), Grab::Body);
    assert_eq!(grab_for(Tool::Arrow, &redaction), Grab::Edge);
    assert_eq!(grab_for(Tool::FilledRectangle, &filled), Grab::Body);
    assert_eq!(grab_for(Tool::Text, &filled), Grab::Edge);
    assert_eq!(grab_for(Tool::Spotlight, &spotlight), Grab::Body);
    assert_eq!(grab_for(Tool::Rectangle, &spotlight), Grab::Never);
    assert_eq!(grab_for(Tool::Highlighter, &band), Grab::Never);
    assert_eq!(grab_for(Tool::Arrow, &arrow), Grab::Edge);
    assert_eq!(
        grab_for(Tool::Rectangle, &create(Tool::Rectangle, (0., 0.))),
        Grab::Edge
    );
}

#[test]
fn the_grab_reach_is_the_same_on_screen_at_every_zoom() {
    // `handle_size` is ten screen pixels in frame units.
    assert_eq!(grab_reach(10.), GRAB_SLOP);
    assert_eq!(grab_reach(40.), GRAB_SLOP * 4.);
    assert_eq!(grab_reach(2.5), GRAB_SLOP / 4.);

    // A 2 px line on a capture shown at a quarter size: 20 frame px off the
    // line is 5 screen px, close enough to take it.
    let mut line = create(Tool::Line, (0., 0.));
    line.width = 400.;
    line.height = 0.;
    line.stroke_width = 2.;
    assert!(edge_hit(&line, (200., 20.), 40.));
    assert!(!edge_hit(&line, (200., 40.), 40.));
}

#[test]
fn a_pen_loop_is_taken_by_its_stroke_and_draws_inside() {
    let mut loop_stroke = create(Tool::Draw, (0., 0.));
    loop_stroke.x = 0.;
    loop_stroke.y = 0.;
    loop_stroke.width = 100.;
    loop_stroke.height = 100.;
    loop_stroke.stroke_width = 4.;
    loop_stroke.points = Some(vec![[0., 0.], [1., 0.], [1., 1.], [0., 1.], [0., 0.]]);
    assert!(edge_hit(&loop_stroke, (50., 3.), 10.), "on the stroke");
    assert!(
        !edge_hit(&loop_stroke, (50., 50.), 10.),
        "inside the loop draws"
    );

    // The canvas rounds the corner at (100, 0) through (87.5, 12.5).
    let mut corner = loop_stroke.clone();
    corner.points = Some(vec![[0., 0.], [1., 0.], [1., 1.]]);
    assert!(edge_hit(&corner, (87.5, 12.5), 10.));
}

#[test]
fn saved_colours_keep_their_order_once_the_writer_has_written_them() {
    let ops = [
        FavoriteOp::Replace("#AAAAAA".into(), "#BBBBBB".into()),
        FavoriteOp::Replace("#CCCCCC".into(), "#AAAAAA".into()),
    ];
    let mut favorites = None;
    record_favorite_ops(&mut favorites, || vec!["#CCCCCC".to_string()], &ops);
    let want = vec!["#BBBBBB".to_string(), "#AAAAAA".to_string()];
    assert_eq!(favorites.as_deref(), Some(&want[..]));
    // Replaying the same changes over the file the writer already wrote would swap them.
    let mut replayed = want.clone();
    apply_favorite_ops(&mut replayed, &ops);
    assert_eq!(replayed, ["#AAAAAA", "#BBBBBB"]);
    // A later change builds on the recorded list, not the file.
    record_favorite_ops(
        &mut favorites,
        || unreachable!(),
        &[FavoriteOp::Remove("#BBBBBB".into())],
    );
    assert_eq!(favorites.as_deref(), Some(&["#AAAAAA".to_string()][..]));
}

//! The theme the studio comes with. All of its values are here.

use gpui_kit::FontWeight;

use super::*;

const fn panel(initial: f32, min: f32) -> PanelHeight {
    PanelHeight { initial, min }
}

pub const DARK: Theme = Theme {
    name: "dark",
    appearance: Appearance::Dark,
    font: ".SystemUIFont",
    colors: StudioPalette {
        bg_dark: 0x1A1C1F,
        bg_panel: 0x222428,
        bg_surface: 0x2B2E33,
        bg_elevated: 0x33373E,
        bg_selected: 0x454C59,
        bg_lane: 0x26292E,
        bg_selected_soft: 0x393E48,
        bg_selected_lane: 0x2F333C,
        bg_selected_strong: 0x4A5260,
        selected_outline: 0x6E7684,
        border: 0x3E424A,
        border_strong: 0x565C67,
        accent: 0xE8A85A,
        accent_dim: 0x6E512E,
        text_primary: 0xE2E5EA,
        text_muted: 0x8E95A0,
        mute_active: 0xE8A85A,
        mute_off: 0x454A52,
        solo_active: 0x4B9CD3,
        arm_active: 0xE05A5A,
        meter_green: 0x52B788,
        meter_amber: 0xE8A85A,
        meter_red: 0xE05A5A,
        seam: 0x121316,
        seam_grip: 0x50565F,
        grid_bar: 0xFFFFFF33,
        grid_beat: 0xFFFFFF1C,
        grid_sub: 0xFFFFFF10,
        bar_shade: 0xFFFFFF0F,
        scroll_rail: 0x0D0F12AA,
        scroll_thumb: 0x8B949E88,
        bg_inset: 0x141619,
        bg_ruler: 0x191C22,
        bg_ruler_hover: 0x232833,
        bg_drop: 0x2D333E,
        border_faint: 0x2A2E37,
        clip_receded: 0x484C54,
        text_faint: 0x636B7A,
        text_selection: 0x2F92EE,
        warning: 0xE07A5F,
        shade: 0x000000,
        backdrop: 0x00000099,
        selection: 0x7CB8FF,
        selection_edge: 0xA8D4FF,
        insert_marker: 0x4DD6FF,
        region_edge: 0xE8ECF2,
        hover_outline: 0xB4C0D0,
        hover: 0xFFE082,
        bright: 0xFFFFFF,
        record: 0xE03E3E,
        record_dim: 0xB82828,
        record_edge: 0xFF5555,
        record_text: 0xFACDCD,
        automation: 0xFF5A5A,
        warp: 0xF2C94C,
        probability: 0x6BB5D8,
        expression: 0xD0B0FF,
        send_fill: 0x3D6A8A,
        wave_outside: 0x7A8290,
        key_white: 0x2F333C,
        key_black: 0x181A1F,
        key_line: 0x22252C,
        key_octave: 0x4A505C,
        format_vst3: 0x6BB5D8,
        format_clap: 0x7CC576,
        format_au: 0xE8A85A,
        format_native: 0xA78BFA,
    },
    kit: KitColors {
        background: 0x0A0A0A,
        foreground: 0xFAFAFA,
        border: 0x262626,
        input_border: 0x2F2F2F,
        ring: 0x737373,
        muted: 0x262626,
        muted_text: 0xA3A3A3,
        highlight: 0x262626,
        highlight_text: 0xFAFAFA,
        popover: 0x0A0A0A,
        popover_text: 0xFAFAFA,
        danger: 0xF87171,
        danger_text: 0xDC2626,
        list: 0x0A0A0A,
        list_match: 0x60A5FA,
        switch_off: 0x404040,
        scroll_thumb: 0x525252E6,
        scroll_thumb_hover: 0x525252FF,
        radius: 4.0,
        radius_large: 8.0,
        shadow: true,
    },
    text: TextSizes { caption: 9.0, label: 10.0, body: 11.0, title: 12.0, heading: 14.0 },
    weight: Weights {
        regular: FontWeight::NORMAL,
        medium: FontWeight::MEDIUM,
        strong: FontWeight::SEMIBOLD,
    },
    space: Spacing { s2: 2.0, s4: 4.0, s6: 6.0, s8: 8.0, s12: 12.0, s16: 16.0 },
    radius: Radii { small: 2.0, medium: 4.0, large: 8.0 },
    stroke: Strokes { thin: 1.0, thick: 2.0 },
    control: ControlHeights { small: 16.0, medium: 20.0, large: 24.0 },
    opacity: Opacities {
        disabled: 0.45,
        missing: 0.5,
        text_selection: 0.55,
        time_selection: 0.25,
        lane_selection: 0.2,
        lane_strip: 0.45,
        file_name: 0.69,
        marquee: 0.2,
        loop_fill: 0.05,
        loop_edge: 0.53,
        loop_edge_off: 0.27,
        region_fill: 0.09,
        region_edge: 0.67,
        outside_shade: 0.35,
        outside_wave: 0.35,
        outside_values: 0.35,
        bend_edge: 0.8,
        outside_note: 0.38,
        outside_note_edge: 0.55,
        mirror_fill: 0.10,
        mirror_edge: 0.35,
        mirror_content: 0.38,
        note_hover: 0.13,
        note_softest: 0.42,
        value_lowest: 0.65,
        value_pill: 0.85,
        warp_line: 0.8,
        warp_line_off: 0.33,
        warp_status: 0.15,
        automation_off: 0.45,
        automation_guide: 0.13,
        record_fill: 0.8,
        record_wave: 0.9,
        record_note: 0.95,
        meter_peak: 0.45,
    },
    glyph: Glyphs {
        play: "▶",
        stop: "■",
        mono: "|",
        stereo: "‖",
        record: "●",
        metronome: "○●",
        follow: "→┄",
        folded: "▶",
        unfolded: "▼",
        menu: "▾",
        check: "✓",
        add: "+",
        remove: "×",
        less: "−",
    },
    parts: PartMetrics {
        dot: 8.0,
        color_strip: 4.0,
        icon: 10.0,
        mute_w: 24.0,
        toggle_w: 20.0,
        field_min_w: 24.0,
    },
    window: WindowMetrics { initial: (1360.0, 930.0), min: (900.0, 560.0) },
    panels: PanelMetrics {
        gutter: 4.0,
        grip: 2.0,
        grip_idle: 28.0,
        grip_hover: 48.0,
        grip_drag: 64.0,
        browser_min_w: 200.0,
        browser_max_w: 560.0,
        beside_browser_min_w: 480.0,
        arrangement_min_h: 140.0,
        clip_detail: panel(190.0, 110.0),
        mixer: panel(320.0, 120.0),
    },
    slider: SliderMetrics {
        fader_w: 24.0,
        fader_rail: 4.0,
        fader_cap: 12.0,
        fader_grip: 12.0,
        knob: 28.0,
        knob_travel: 160.0,
    },
    meter: MeterMetrics {
        channel_w: 5.0,
        channel_gap: 2.0,
        marks_w: 6.0,
        mark: 2.0,
        zero_mark: 4.0,
    },
    menu: MenuMetrics { narrow_w: 160.0, wide_w: 200.0, max_h: 320.0 },
    scrollbar: ScrollbarMetrics { thickness: 8.0, min_thumb: 24.0 },
    transport: TransportMetrics {
        height: 40.0,
        button_w: 28.0,
        text_button_w: 56.0,
        metronome_menu_w: 16.0,
        readout_w: 80.0,
        bars_w: 64.0,
        info_max_w: 200.0,
    },
    timeline: TimelineMetrics {
        header_w: 220.0,
        ruler_h: 20.0,
        lane_h: 16.0,
        bar_label_w: 95.0,
        beat_label_w: 36.0,
        time_label_w: 72.0,
        scrub_tick_w: 40.0,
        min_grid_line: 6.0,
        min_bar_shade: 24.0,
        handle_w: 10.0,
        marker: (8.0, 6.0),
    },
    arrangement: ArrangementMetrics {
        track_h: 56.0,
        track_collapsed_h: 24.0,
        track_max_h: 360.0,
        return_or_master_h: 44.0,
        automation_lane_h: 64.0,
        resize_handle_h: 4.0,
    },
    clip: ClipMetrics {
        gap: 2.0,
        min_w: 4.0,
        named_w: 18.0,
        note_min_h: 2.0,
        note_max_h: 4.0,
        sample_dot: 4.0,
    },
    automation: AutomationMetrics { padding: 4.0, point: 8.0, point_center: 4.0, hit_radius: 6.0 },
    clip_detail: ClipDetailMetrics {
        gutter_w: 44.0,
        bar_h: 12.0,
        bar_min_h: 8.0,
        bar_max_h: 32.0,
        bars_h: 48.0,
        bars_max: 0.4,
        bars_edge_h: 4.0,
        warp_grid_beat: 8.0,
        warp_grid_sub: 4.0,
    },
    piano_roll: PianoRollMetrics {
        row_h: 16.0,
        note_min_w: 10.0,
        note_named_w: 26.0,
        probability_corner: 6.0,
        grid_min_h: 44.0,
        lanes_max: 0.5,
        lane_h: 64.0,
        lane_padding: 8.0,
        head: 3.0,
        head_active: 4.0,
        value_w: 56.0,
        bend_line: 3.0,
        bend_point: 10.0,
    },
    mixer: MixerMetrics {
        strip_w: 84.0,
        strip_io_w: 108.0,
        rail_w: 28.0,
        sends_max: 7,
        sends_io_max: 4,
        fader_min_h: 48.0,
        meter_min_h: 28.0,
        io_label_h: 12.0,
    },
    browser: BrowserMetrics { sidebar_w: 96.0, indent: 12.0, preview_h: 32.0 },
    devices: DeviceMetrics {
        card_min_w: 248.0,
        scope_w: 136.0,
        control_w: 64.0,
        control_h: 56.0,
        line_h: 12.0,
    },
    dialogs: DialogMetrics {
        confirm_w: 420.0,
        palette_w: 580.0,
        palette_list_h: 380.0,
        settings: (680.0, 540.0),
        settings_header_h: 40.0,
        settings_button_w: 72.0,
        settings_select_w: 280.0,
    },
};

#[cfg(test)]
mod tests {
    use super::DARK;

    /// Contrast of two colours as defined by the WCAG.
    fn contrast(a: u32, b: u32) -> f32 {
        let luminance = |color: u32| {
            let [_, rgb @ ..] = color.to_be_bytes();
            let [r, g, b] = rgb.map(|c| (f32::from(c) / 255.0).powf(2.2));
            0.2126 * r + 0.7152 * g + 0.0722 * b + 0.05
        };
        let (a, b) = (luminance(a), luminance(b));
        a.max(b) / a.min(b)
    }

    #[test]
    fn clips_that_make_way_are_near_the_background_but_can_be_seen() {
        let p = &DARK.colors;
        for background in [p.bg_lane, p.bg_panel, p.bg_ruler] {
            let receded = contrast(p.clip_receded, background);
            assert!((1.5..2.5).contains(&receded), "{receded}");
        }
        for daw_core::TrackColor(color) in daw_core::TrackColor::PALETTE {
            assert!(contrast(color, p.clip_receded) > 1.5, "{color:06X}");
        }
    }

    #[test]
    fn design_md_has_the_values_of_the_theme() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apps/daw/DESIGN.md");
        let text = std::fs::read_to_string(path).unwrap();
        let tokens = text.split("\n---\n").next().unwrap();
        // The lines of one group, up to the next one.
        let group = |name: &str| {
            let (_, rest) = tokens.split_once(&format!("\n{name}:\n")).unwrap();
            rest.lines().take_while(|line| line.starts_with(' ')).collect::<Vec<_>>()
        };

        let p = &DARK.colors;
        let colors = [
            ("primary", p.accent),
            ("accent-dim", p.accent_dim),
            ("bg-dark", p.bg_dark),
            ("bg-panel", p.bg_panel),
            ("bg-surface", p.bg_surface),
            ("bg-elevated", p.bg_elevated),
            ("bg-selected", p.bg_selected),
            ("bg-inset", p.bg_inset),
            ("seam", p.seam),
            ("border", p.border),
            ("border-strong", p.border_strong),
            ("text-primary", p.text_primary),
            ("text-muted", p.text_muted),
            ("clip-receded", p.clip_receded),
            ("mute-off", p.mute_off),
            ("solo-active", p.solo_active),
            ("arm-active", p.arm_active),
            ("record", p.record),
            ("automation", p.automation),
            ("probability", p.probability),
            ("expression", p.expression),
            ("selection", p.selection),
            ("warning", p.warning),
        ];
        assert_eq!(group("colors"), colors.map(|(name, hex)| format!("  {name}: \"#{hex:06X}\"")));

        let (s, c, r, f) = (&DARK.space, &DARK.control, &DARK.radius, &DARK.text);
        let spacing = [
            ("s2", s.s2),
            ("s4", s.s4),
            ("s6", s.s6),
            ("s8", s.s8),
            ("s12", s.s12),
            ("s16", s.s16),
            ("control-small", c.small),
            ("control-medium", c.medium),
            ("control-large", c.large),
        ];
        assert_eq!(group("spacing"), spacing.map(|(name, size)| format!("  {name}: {size}px")));
        let rounded = [("small", r.small), ("medium", r.medium), ("large", r.large)];
        assert_eq!(group("rounded"), rounded.map(|(name, size)| format!("  {name}: {size}px")));

        let sizes: Vec<_> =
            group("typography").into_iter().filter(|line| line.contains("fontSize")).collect();
        let text = [f.caption, f.label, f.body, f.title, f.heading];
        assert_eq!(sizes, text.map(|size| format!("    fontSize: {size}px")));
    }
}

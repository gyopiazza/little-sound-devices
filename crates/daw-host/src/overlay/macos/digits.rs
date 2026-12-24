//! The time and position readouts, drawn from pre-rendered digits.

use super::*;

pub(super) const TIME_SLOTS: usize = 9; // MM:SS.mmm
pub(super) const BARS_SLOTS: usize = 10; // BBBB.BB.SS (centered up to 10 chars)

pub(super) struct DigitAtlas {
    pub(super) scale: f64,
    pub(super) advances: [f32; 12],
    pub(super) render_w: [f32; 12],
    pub(super) slot_h: f32,
    /// Glyphs 0..=9 (tabular digits), 10 (':'), 11 ('.')
    pub(super) glyphs: [Option<CFRetained<CGImage>>; 12],
}

impl DigitAtlas {
    pub(super) fn new(scale: f64, font_size: f64, weight: NSFontWeight, color_hex: u32) -> Self {
        const GLYPH_STRS: [&str; 12] =
            ["0", "1", "2", "3", "4", "5", "6", "7", "8", "9", ":", "."];

        let font = NSFont::monospacedDigitSystemFontOfSize_weight(font_size, weight);
        let font_cf: &CFType = unsafe { &*(&*font as *const NSFont as *const CFType) };
        let color = cg_color(color_hex);

        let snap_up = |v: f64| (v * scale).ceil() / scale;
        let measure_str = |probe: &CATextLayer, text: &str| -> CGSize {
            let s = NSString::from_str(text);
            let obj: &AnyObject = s.as_ref();
            unsafe { probe.setString(Some(obj)) };
            probe.preferredFrameSize()
        };

        let probe = CATextLayer::layer();
        unsafe { probe.setFont(Some(font_cf)) };
        probe.setFontSize(font_size);
        probe.setContentsScale(scale);
        probe.setAlignmentMode(unsafe { kCAAlignmentCenter });

        let mut single_w = [0.0f64; 12];
        let mut raw_adv = [0.0f64; 12];
        let mut max_h = font_size * 1.15;
        for (idx, ch) in GLYPH_STRS.iter().enumerate() {
            let s1 = measure_str(&probe, ch);
            let s10 = measure_str(&probe, &ch.repeat(10));
            single_w[idx] = s1.width;
            raw_adv[idx] = ((s10.width - s1.width) / 9.0).max(0.0);
            if s1.height > max_h {
                max_h = s1.height;
            }
        }

        let digit_adv = raw_adv[..10]
            .iter()
            .copied()
            .fold(0.0f64, f64::max)
            .max(font_size * 0.45) as f32;
        let colon_adv = raw_adv[10].max(2.0) as f32;
        let dot_adv = raw_adv[11].max(2.0) as f32;
        let mut advances = [digit_adv; 12];
        advances[10] = colon_adv;
        advances[11] = dot_adv;

        let max_digit_single_w = single_w[..10].iter().copied().fold(0.0f64, f64::max);
        let digit_render_w =
            snap_up(max_digit_single_w.max(digit_adv as f64) + 1.0) as f32;
        let mut render_w = [digit_render_w; 12];
        render_w[10] = snap_up(single_w[10].max(colon_adv as f64) + 1.0) as f32;
        render_w[11] = snap_up(single_w[11].max(dot_adv as f64) + 1.0) as f32;
        let slot_h = snap_up(max_h) as f32;

        let mut glyphs: [Option<CFRetained<CGImage>>; 12] = Default::default();
        for (idx, ch) in GLYPH_STRS.iter().enumerate() {
            glyphs[idx] = render_glyph_image(
                ch,
                font_cf,
                font_size,
                &color,
                scale,
                render_w[idx] as f64,
                slot_h as f64,
            );
        }

        Self {
            scale,
            advances,
            render_w,
            slot_h,
            glyphs,
        }
    }

    #[inline]
    pub(super) fn get(&self, idx: u8) -> Option<&CGImage> {
        self.glyphs.get(idx as usize).and_then(|o| o.as_deref())
    }
}

pub(super) struct DigitSlotLayer {
    pub(super) layer: Retained<CALayer>,
    pub(super) cache: CachedLayerState,
}

pub(super) fn make_digit_slots(parent: &CALayer, count: usize, scale: f64) -> Vec<DigitSlotLayer> {
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let layer = CALayer::new();
        layer.setContentsScale(scale);
        layer.setHidden(true);
        parent.addSublayer(&layer);
        out.push(DigitSlotLayer {
            layer,
            cache: CachedLayerState {
                hidden: Some(true),
                glyph: 255,
                ..Default::default()
            },
        });
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_digit_readout(
    container: &CALayer,
    container_cache: &mut CachedLayerState,
    slots: &mut [DigitSlotLayer],
    rect: OverlayRect,
    codes: &[u8],
    atlas: &DigitAtlas,
    scale: f64,
    linear: &CAMediaTimingFunction,
    tx_open: &mut bool,
) {
    set_hidden_cached(container, container_cache, false, linear, tx_open);
    let c_rect = snap_rect(rect.x, rect.y, rect.w, rect.h, scale);
    set_frame_cached(container, container_cache, c_rect, linear, tx_open);

    let slot_h = atlas.slot_h.min(rect.h);
    let top_y = ((rect.h - slot_h) * 0.5).max(0.0);
    let total_w: f32 = codes
        .iter()
        .copied()
        .filter(|&c| c < 12)
        .map(|c| atlas.advances[c as usize])
        .sum();
    let start_x = ((rect.w - total_w) * 0.5).max(0.0);
    let mut cur_x = start_x;

    for (i, slot) in slots.iter_mut().enumerate() {
        let Some(&code) = codes.get(i) else {
            set_hidden_cached(&slot.layer, &mut slot.cache, true, linear, tx_open);
            continue;
        };
        if code >= 12 {
            set_hidden_cached(&slot.layer, &mut slot.cache, true, linear, tx_open);
            continue;
        }
        let adv = atlas.advances[code as usize];
        let rw = atlas.render_w[code as usize];
        let slot_x = cur_x - (rw - adv) * 0.5;
        set_hidden_cached(&slot.layer, &mut slot.cache, false, linear, tx_open);
        let f = snap_rect(slot_x, top_y, rw, slot_h, scale);
        cur_x += adv;
        set_frame_cached(&slot.layer, &mut slot.cache, f, linear, tx_open);
        if slot.cache.glyph != code {
            begin_tx(tx_open, linear);
            CATransaction::setDisableActions(true);
            if let Some(img) = atlas.get(code) {
                let obj: &objc2::runtime::AnyObject =
                    unsafe { &*(img as *const CGImage as *const _) };
                unsafe { slot.layer.setContents(Some(obj)) };
            } else {
                unsafe { slot.layer.setContents(None) };
            }
            CATransaction::setDisableActions(false);
            slot.cache.glyph = code;
        }
    }
}

/// Encode `secs` into 9 digit/separator codes (`MM:SS.mmm`).
pub(super) fn format_time_codes(secs: f64, out: &mut [u8; TIME_SLOTS]) {
    let total_ms = (secs.max(0.0) * 1000.0).floor() as u64;
    let ms = total_ms % 1000;
    let total_s = total_ms / 1000;
    let s = total_s % 60;
    let m = (total_s / 60).min(99);
    out[0] = (m / 10) as u8;
    out[1] = (m % 10) as u8;
    out[2] = 10; // ':'
    out[3] = (s / 10) as u8;
    out[4] = (s % 10) as u8;
    out[5] = 11; // '.'
    out[6] = ((ms / 100) % 10) as u8;
    out[7] = ((ms / 10) % 10) as u8;
    out[8] = (ms % 10) as u8;
}

/// Encode `beat` into `Bar.Beat.16th` codes returning used prefix length.
pub(super) fn format_bars_codes(beat: f64, beats_per_bar: u32, out: &mut [u8; BARS_SLOTS]) -> usize {
    let bpb = beats_per_bar.max(1) as u64;
    let total_sixteenths = (beat.max(0.0) * 4.0).floor() as u64;
    let sixteenths_per_bar = bpb * 4;
    let bar = total_sixteenths / sixteenths_per_bar + 1;
    let rem = total_sixteenths % sixteenths_per_bar;
    let beat_in_bar = rem / 4 + 1;
    let sixteenth = rem % 4 + 1;

    let mut len = 0usize;
    let mut bar_digits = [0u8; 5];
    let mut d_count = 0usize;
    let mut b = bar;
    loop {
        if d_count < bar_digits.len() {
            bar_digits[d_count] = (b % 10) as u8;
            d_count += 1;
        }
        b /= 10;
        if b == 0 {
            break;
        }
    }
    for i in (0..d_count).rev() {
        if len < out.len() {
            out[len] = bar_digits[i];
            len += 1;
        }
    }
    if len < out.len() {
        out[len] = 11; // '.'
        len += 1;
    }
    if beat_in_bar >= 10 && len < out.len() {
        out[len] = (beat_in_bar / 10) as u8;
        len += 1;
    }
    if len < out.len() {
        out[len] = (beat_in_bar % 10) as u8;
        len += 1;
    }
    if len < out.len() {
        out[len] = 11; // '.'
        len += 1;
    }
    if len < out.len() {
        out[len] = sixteenth as u8;
        len += 1;
    }
    len
}

/// Pre-rasterize a single system-font glyph (`NSFont::monospacedDigitSystemFontOfSize_weight`)
/// via `CATextLayer` into a Retina `CGImage` bitmap.
pub(super) fn render_glyph_image(
    ch: &str,
    font: &CFType,
    font_size: f64,
    color: &CGColor,
    scale: f64,
    slot_w: f64,
    slot_h: f64,
) -> Option<CFRetained<CGImage>> {
    let text = CATextLayer::layer();
    unsafe { text.setFont(Some(font)) };
    text.setFontSize(font_size);
    text.setAlignmentMode(unsafe { kCAAlignmentCenter });
    text.setForegroundColor(Some(color));
    text.setContentsScale(scale);
    text.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(slot_w, slot_h)));
    let s = NSString::from_str(ch);
    let obj: &AnyObject = s.as_ref();
    unsafe { text.setString(Some(obj)) };

    let px_w = ((slot_w * scale).ceil() as usize).max(1);
    let px_h = ((slot_h * scale).ceil() as usize).max(1);
    let cs = CGColorSpace::new_device_rgb()?;
    let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
    let ctx = unsafe {
        CGBitmapContextCreate(
            std::ptr::null_mut(),
            px_w,
            px_h,
            8,
            0,
            Some(&cs),
            info,
        )
    }?;
    CGContext::scale_ctm(Some(&ctx), scale, scale);
    text.renderInContext(&ctx);
    CGBitmapContextCreateImage(Some(&ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn inspect_cg_image_bgra(img: &CGImage) -> (usize, usize, Vec<u8>) {
        let w = CGImage::width(Some(img));
        let h = CGImage::height(Some(img));
        let mut buf = vec![0u8; w * h * 4];
        let cs = CGColorSpace::new_device_rgb().unwrap();
        let info = CGImageAlphaInfo::PremultipliedFirst.0 | CGImageByteOrderInfo::Order32Little.0;
        let ctx = unsafe {
            CGBitmapContextCreate(
                buf.as_mut_ptr().cast(),
                w,
                h,
                8,
                w * 4,
                Some(&cs),
                info,
            )
        }
        .unwrap();
        CGContext::draw_image(
            Some(&ctx),
            CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
            Some(img),
        );
        (w, h, buf)
    }

    fn check_atlas(atlas: &DigitAtlas, expected_rgb: (u8, u8, u8), label: &str) {
        let d0 = atlas.advances[0];
        for code in 0..10usize {
            assert!(
                (atlas.advances[code] - d0).abs() < 1e-4,
                "{label}: digits must have uniform advance width (got {} vs {d0})",
                atlas.advances[code]
            );
        }
        assert!(
            atlas.advances[10] < d0 && atlas.advances[11] < d0,
            "{label}: ':' ({}) and '.' ({}) should be narrower than digits ({d0})",
            atlas.advances[10],
            atlas.advances[11]
        );
        for code in 0..12usize {
            assert!(
                atlas.render_w[code] >= atlas.advances[code],
                "{label}: render_w ({}) must cover advance ({}) for code {code}",
                atlas.render_w[code],
                atlas.advances[code]
            );
        }

        for code in 0..12u8 {
            let img = atlas
                .get(code)
                .unwrap_or_else(|| panic!("{label}: missing CGImage for code {code}"));
            let (w, h, buf) = inspect_cg_image_bgra(img);
            let mut opaque_count = 0usize;
            let mut sum_a = 0f64;
            let mut weighted_row = 0f64;
            let mut max_rgb_dist = 0i32;

            for row in 0..h {
                for col in 0..w {
                    let i = (row * w + col) * 4;
                    let b = buf[i] as f64;
                    let g = buf[i + 1] as f64;
                    let r = buf[i + 2] as f64;
                    let a = buf[i + 3] as f64;
                    if a > 0.0 {
                        sum_a += a;
                        weighted_row += (row as f64) * a;
                    }
                    if buf[i + 3] >= 220 {
                        opaque_count += 1;
                        let unmul = 255.0 / a;
                        let dr = ((r * unmul).round() as i32 - expected_rgb.0 as i32).abs();
                        let dg = ((g * unmul).round() as i32 - expected_rgb.1 as i32).abs();
                        let db = ((b * unmul).round() as i32 - expected_rgb.2 as i32).abs();
                        max_rgb_dist = max_rgb_dist.max(dr).max(dg).max(db);
                    }
                }
            }

            assert!(
                sum_a > 10.0,
                "{label}: code {code} rendered near-blank pixels (sum_a={sum_a})"
            );
            if opaque_count > 0 {
                assert!(
                    max_rgb_dist <= 28,
                    "{label}: code {code} color drifted by {max_rgb_dist} from {:?}",
                    expected_rgb
                );
            }
            if code == 11 {
                let mean_row = weighted_row / sum_a;
                assert!(
                    mean_row > (h as f64) * 0.55,
                    "{label}: period '.' should sit in bottom half (mean_row={mean_row}, h={h})"
                );
            }
        }
    }

    #[test]
    fn overlay_digit_formatting_and_atlas_render_cleanly() {
        let mut time_codes = [0u8; TIME_SLOTS];
        format_time_codes(65.123, &mut time_codes);
        assert_eq!(time_codes, [0, 1, 10, 0, 5, 11, 1, 2, 3]);

        let mut bars_codes = [0u8; BARS_SLOTS];
        let used = format_bars_codes(9.5, 4, &mut bars_codes);
        assert_eq!(&bars_codes[..used], &[3, 11, 2, 11, 3]); // 3.2.3

        let time_atlas =
            DigitAtlas::new(2.0, 13.0, unsafe { NSFontWeightSemibold }, 0xE2E5EA);
        let bars_atlas =
            DigitAtlas::new(2.0, 12.0, unsafe { NSFontWeightMedium }, 0xE8A85A);

        check_atlas(&time_atlas, (0xE2, 0xE5, 0xEA), "time_atlas");
        check_atlas(&bars_atlas, (0xE8, 0xA8, 0x5A), "bars_atlas");

        let time_w: f32 = time_codes.iter().map(|&c| time_atlas.advances[c as usize]).sum();
        assert!(
            time_w <= 78.0,
            "00:00.000 width ({time_w}) must fit inside 78.0pt container"
        );

        // Check widest normal bar.beat.16th string ("999.4.4" = 5 digits + 2 dots) fits in 62pt.
        let wide_bars = [9u8, 9, 9, 11, 4, 11, 4];
        let bars_w: f32 = wide_bars.iter().map(|&c| bars_atlas.advances[c as usize]).sum();
        assert!(
            bars_w <= 62.0,
            "999.4.4 width ({bars_w}) must fit inside 62.0pt container"
        );
    }
}

use sro_core::SplashMessage;

pub const SPLASH_WIDTH: u32 = 480;
pub const SPLASH_HEIGHT: u32 = 260;

// Silkroad Online nocturnal obsidian & antique gold/bronze palette (`0x00RRGGBB`).
pub const COL_OBSIDIAN_DEEP: u32 = 0x090B12;
pub const COL_OBSIDIAN_MID: u32 = 0x131724;
pub const COL_OBSIDIAN_WARM: u32 = 0x1E1810;
pub const COL_GOLD_BRIGHT: u32 = 0xF3DA82;
pub const COL_GOLD: u32 = 0xD4AF37;
pub const COL_BRONZE: u32 = 0xB8860B;
pub const COL_BRONZE_DARK: u32 = 0x6E5010;
pub const COL_BRONZE_SHADOW: u32 = 0x3A2A0A;
pub const COL_IVORY: u32 = 0xEDE6D6;
pub const COL_PARCHMENT: u32 = 0xD2C19A;
pub const COL_MUTED: u32 = 0x9A9280;
pub const COL_FOOTER: u32 = 0x5E5849;
pub const COL_TRACK_BG: u32 = 0x07090F;
pub const COL_ERROR_BRIGHT: u32 = 0xE67461;
pub const COL_ERROR: u32 = 0xB83A2D;
pub const COL_ERROR_DARK: u32 = 0x6E1F18;

/// Geometry metrics shared between the pixel renderer and native text layer.
#[derive(Debug, Clone, Copy)]
pub struct LayoutMetrics {
    pub width: u32,
    pub height: u32,
    pub emblem_cx: f32,
    pub emblem_cy: f32,
    pub title_y: i32,
    pub server_y: i32,
    pub status_y: i32,
    pub bar_x: u32,
    pub bar_y: u32,
    pub bar_w: u32,
    pub bar_h: u32,
    pub detail_y: i32,
    pub margin_x: u32,
}

impl Default for LayoutMetrics {
    fn default() -> Self {
        Self {
            width: SPLASH_WIDTH,
            height: SPLASH_HEIGHT,
            emblem_cx: (SPLASH_WIDTH / 2) as f32,
            emblem_cy: 46.0,
            title_y: 96,
            server_y: 122,
            status_y: 170,
            bar_x: 38,
            bar_y: 184,
            bar_w: SPLASH_WIDTH - 76,
            bar_h: 14,
            detail_y: 222,
            margin_x: 38,
        }
    }
}

/// Live state rendered by the splash window.
#[derive(Debug, Clone)]
pub struct SplashState {
    pub title: String,
    pub subtitle: String,
    pub server: Option<String>,
    pub stage: String,
    pub message: String,
    pub detail: Option<String>,
    pub target_percent: Option<u8>,
    pub display_percent: f32,
    pub is_error: bool,
    pub is_done: bool,
    pub tick: u64,
}

impl SplashState {
    pub fn new(title: Option<String>, server: Option<String>) -> Self {
        Self {
            title: title
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "SILKROAD ONLINE".to_string()),
            subtitle: "LINUX RUNTIME".to_string(),
            server: server.filter(|s| !s.trim().is_empty()),
            stage: "init".to_string(),
            message: "Preparing runtime environment...".to_string(),
            detail: None,
            target_percent: Some(0),
            display_percent: 0.0,
            is_error: false,
            is_done: false,
            tick: 0,
        }
    }

    pub fn apply(&mut self, msg: SplashMessage) {
        match msg {
            SplashMessage::Init {
                title,
                subtitle,
                server,
            } => {
                if !title.trim().is_empty() {
                    self.title = title.to_uppercase();
                }
                if let Some(sub) = subtitle.filter(|s| !s.trim().is_empty()) {
                    self.subtitle = sub.to_uppercase();
                }
                if let Some(srv) = server.filter(|s| !s.trim().is_empty()) {
                    self.server = Some(srv);
                }
            }
            SplashMessage::Progress {
                stage,
                percent,
                message,
                detail,
            } => {
                self.is_error = false;
                self.stage = stage;
                self.message = message;
                self.detail = detail.filter(|s| !s.trim().is_empty());
                self.target_percent = percent.map(|p| p.min(100));
            }
            SplashMessage::Error { message } => {
                self.is_error = true;
                self.stage = "error".to_string();
                self.message = message;
                self.target_percent = Some(100);
                self.display_percent = 100.0;
            }
            SplashMessage::Done { message } => {
                self.is_done = true;
                self.is_error = false;
                self.stage = "ready".to_string();
                self.target_percent = Some(100);
                self.display_percent = 100.0;
                if let Some(msg) = message.filter(|s| !s.trim().is_empty()) {
                    self.message = msg;
                } else {
                    self.message = "Launching game...".to_string();
                }
            }
        }
    }

    /// Advances smooth progress interpolation and shimmer animation tick.
    pub fn step_animation(&mut self) {
        self.tick = self.tick.wrapping_add(1);
        if let Some(target) = self.target_percent {
            let goal = f32::from(target);
            let diff = goal - self.display_percent;
            if diff.abs() < 0.25 {
                self.display_percent = goal;
            } else {
                self.display_percent += diff * 0.28;
            }
        }
    }

    pub fn percent_label(&self) -> String {
        if self.is_error {
            "ERR".to_string()
        } else if let Some(target) = self.target_percent {
            let shown = self.display_percent.round().clamp(0.0, f32::from(target)) as u8;
            format!("{shown}%")
        } else {
            "...".to_string()
        }
    }
}

/// Pure-Rust 32-bit `0x00RRGGBB` pixel framebuffer suitable for X11 `ZPixmap`.
pub struct Canvas {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![COL_OBSIDIAN_DEEP; (width * height) as usize],
        }
    }

    #[inline]
    pub fn get(&self, x: u32, y: u32) -> u32 {
        self.pixels[(y * self.width + x) as usize]
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, color: u32) {
        if x >= 0 && y >= 0 && (x as u32) < self.width && (y as u32) < self.height {
            self.pixels[(y as u32 * self.width + x as u32) as usize] = color;
        }
    }

    #[inline]
    pub fn blend(&mut self, x: i32, y: i32, color: u32, alpha: f32) {
        if x < 0 || y < 0 || (x as u32) >= self.width || (y as u32) >= self.height {
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.001 {
            return;
        }
        let idx = (y as u32 * self.width + x as u32) as usize;
        self.pixels[idx] = lerp_color(self.pixels[idx], color, a);
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        for py in y..(y + h) {
            for px in x..(x + w) {
                self.set(px, py, color);
            }
        }
    }

    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32) {
        if w <= 0 || h <= 0 {
            return;
        }
        for px in x..(x + w) {
            self.set(px, y, color);
            self.set(px, y + h - 1, color);
        }
        for py in y..(y + h) {
            self.set(x, py, color);
            self.set(x + w - 1, py, color);
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        // Safety: `u32` has no invalid bit patterns; layout matches native-endian X11 32bpp ZPixmap.
        unsafe {
            std::slice::from_raw_parts(self.pixels.as_ptr().cast::<u8>(), self.pixels.len() * 4)
        }
    }
}

/// Caches the static backdrop and border so animated frames consume minimal CPU.
pub struct SplashRenderer {
    layout: LayoutMetrics,
    backdrop_normal: Vec<u32>,
    backdrop_error: Option<Vec<u32>>,
}

impl SplashRenderer {
    pub fn new(layout: LayoutMetrics) -> Self {
        let mut bg = Canvas::new(layout.width, layout.height);
        render_background(&mut bg, &layout, COL_GOLD);
        render_ornate_border(&mut bg, COL_GOLD_BRIGHT, COL_GOLD, COL_BRONZE);
        render_divider_line(&mut bg, layout.server_y + 18, COL_GOLD);
        Self {
            layout,
            backdrop_normal: bg.pixels,
            backdrop_error: None,
        }
    }

    pub fn render(&mut self, canvas: &mut Canvas, state: &SplashState) {
        let (accent_bright, accent_main, accent_dark) = if state.is_error {
            let err_pixels = self.backdrop_error.get_or_insert_with(|| {
                let mut bg = Canvas::new(self.layout.width, self.layout.height);
                render_background(&mut bg, &self.layout, COL_ERROR);
                render_ornate_border(&mut bg, COL_ERROR_BRIGHT, COL_ERROR, COL_ERROR_DARK);
                render_divider_line(&mut bg, self.layout.server_y + 18, COL_ERROR);
                bg.pixels
            });
            canvas.pixels.copy_from_slice(err_pixels);
            (COL_ERROR_BRIGHT, COL_ERROR, COL_ERROR_DARK)
        } else {
            canvas.pixels.copy_from_slice(&self.backdrop_normal);
            (COL_GOLD_BRIGHT, COL_GOLD, COL_BRONZE)
        };

        render_emblem(
            canvas,
            self.layout.emblem_cx,
            self.layout.emblem_cy,
            state.tick,
            accent_bright,
            accent_main,
            accent_dark,
        );
        render_progress_bar(
            canvas,
            state,
            &self.layout,
            accent_bright,
            accent_main,
            accent_dark,
        );
    }
}

/// Renders one complete Silkroad-themed frame into `canvas`.
pub fn render_splash_frame(canvas: &mut Canvas, state: &SplashState, layout: &LayoutMetrics) {
    let accent_bright = if state.is_error {
        COL_ERROR_BRIGHT
    } else {
        COL_GOLD_BRIGHT
    };
    let accent_main = if state.is_error { COL_ERROR } else { COL_GOLD };
    let accent_dark = if state.is_error {
        COL_ERROR_DARK
    } else {
        COL_BRONZE
    };

    render_background(canvas, layout, accent_main);
    render_ornate_border(canvas, accent_bright, accent_main, accent_dark);
    render_emblem(canvas, layout.emblem_cx, layout.emblem_cy, state.tick, accent_bright, accent_main, accent_dark);
    render_divider_line(canvas, layout.server_y + 18, accent_main);
    render_progress_bar(canvas, state, layout, accent_bright, accent_main, accent_dark);
}

fn render_background(canvas: &mut Canvas, layout: &LayoutMetrics, accent_main: u32) {
    let w = canvas.width as f32;
    let h = canvas.height as f32;
    let cx = w * 0.5;
    let cy = h * 0.34;

    for y in 0..canvas.height {
        let fy = y as f32;
        let v_grad = (fy / h).clamp(0.0, 1.0);
        for x in 0..canvas.width {
            let fx = x as f32;
            let dx = (fx - cx) / (w * 0.62);
            let dy = (fy - cy) / (h * 0.72);
            let dist = (dx * dx + dy * dy).sqrt().clamp(0.0, 1.0);
            let radial = (1.0 - dist) * (1.0 - dist);

            let mut col = lerp_color(COL_OBSIDIAN_MID, COL_OBSIDIAN_DEEP, (1.0 - radial) * 0.92);
            // Warm bronze aura near the emblem and title.
            col = lerp_color(col, COL_OBSIDIAN_WARM, radial * 0.58);
            // Slightly deeper base below the progress bar.
            col = lerp_color(col, COL_OBSIDIAN_DEEP, v_grad * 0.35);

            // Subtle silk lattice texture inside the inner border.
            if x > 14 && x + 14 < canvas.width && y > 14 && y + 14 < canvas.height {
                let d1 = (x + y) % 28;
                let d2 = (x + canvas.height - y) % 28;
                if d1 == 0 || d2 == 0 {
                    col = lerp_color(col, accent_main, 0.025);
                }
            }

            // Soft horizontal sheen across the title band.
            let horizon = ((fy - (layout.title_y as f32 - 8.0)) / 36.0).abs();
            if horizon < 1.0 {
                let edge_fade = (1.0 - ((fx - cx).abs() / (w * 0.48))).clamp(0.0, 1.0);
                col = lerp_color(col, accent_main, (1.0 - horizon) * edge_fade * 0.045);
            }

            canvas.pixels[(y * canvas.width + x) as usize] = col;
        }
    }
}

fn render_ornate_border(canvas: &mut Canvas, bright: u32, main: u32, bronze: u32) {
    let w = canvas.width as i32;
    let h = canvas.height as i32;

    // Outer bronze edge and subtle dark groove.
    canvas.stroke_rect(0, 0, w, h, bronze);
    canvas.stroke_rect(1, 1, w - 2, h - 2, COL_BRONZE_SHADOW);

    // Inner antique gold double border with slight top/bottom bevel.
    for x in 7..(w - 7) {
        let edge_t = ((x - w / 2).abs() as f32 / (w as f32 * 0.5)).clamp(0.0, 1.0);
        let top_col = lerp_color(bright, main, edge_t);
        let bot_col = lerp_color(main, COL_BRONZE_DARK, edge_t);
        canvas.set(x, 7, top_col);
        canvas.set(x, h - 8, bot_col);
    }
    for y in 7..(h - 7) {
        let t = (y as f32 / h as f32).clamp(0.0, 1.0);
        let side_col = lerp_color(main, bronze, t * 0.7);
        canvas.set(7, y, side_col);
        canvas.set(w - 8, y, side_col);
    }

    // Corner filigree brackets and small inlaid diamonds.
    let corners = [(7, 7, 1, 1), (w - 8, 7, -1, 1), (7, h - 8, 1, -1), (w - 8, h - 8, -1, -1)];
    for (cx, cy, sx, sy) in corners {
        for i in 0..22 {
            canvas.set(cx + sx * i, cy + sy * 4, lerp_color(bright, bronze, i as f32 / 22.0));
            canvas.set(cx + sx * 4, cy + sy * i, lerp_color(bright, bronze, i as f32 / 22.0));
        }
        draw_diamond(canvas, cx + sx * 8, cy + sy * 8, 3, main, bright);
    }

    // Top & bottom center accents.
    draw_diamond(canvas, w / 2, 7, 4, bright, main);
    draw_diamond(canvas, w / 2, h - 8, 3, main, bronze);
}

fn render_emblem(
    canvas: &mut Canvas,
    cx: f32,
    cy: f32,
    tick: u64,
    bright: u32,
    main: u32,
    bronze: u32,
) {
    let pulse = 0.85 + 0.15 * ((tick as f32) * 0.08).sin();

    // Soft radial aura behind the compass emblem.
    for dy in -28..=28 {
        for dx in -28..=28 {
            let r = ((dx * dx + dy * dy) as f32).sqrt();
            if r < 27.0 {
                let a = (1.0 - r / 27.0).powi(2) * 0.18 * pulse;
                canvas.blend(cx as i32 + dx, cy as i32 + dy, main, a);
            }
            // Outer bronze ring.
            let ring1 = (r - 19.0).abs();
            if ring1 < 1.2 {
                canvas.blend(cx as i32 + dx, cy as i32 + dy, bronze, (1.2 - ring1) * 0.85);
            }
            // Inner gold ring.
            let ring2 = (r - 14.5).abs();
            if ring2 < 0.9 {
                canvas.blend(cx as i32 + dx, cy as i32 + dy, main, (0.9 - ring2) * 0.95);
            }
        }
    }

    // Minor diagonal compass rays.
    for i in -12i32..=12 {
        let d = (i as f32 * 0.72).round() as i32;
        let t = 1.0 - (i.abs() as f32 / 13.0);
        canvas.blend(cx as i32 + d, cy as i32 + d, bronze, t * 0.75);
        canvas.blend(cx as i32 + d, cy as i32 - d, bronze, t * 0.75);
    }

    // Four-point cardinal Silkroad star.
    for dy in -18i32..=18 {
        for dx in -18i32..=18 {
            let ax = dx.abs() as f32;
            let ay = dy.abs() as f32;
            let star: f32 = (ax / 17.5).powf(0.45) + (ay / 17.5).powf(0.45);
            if star <= 1.02 {
                let bevel = if dx <= 0 && dy <= 0 { bright } else { main };
                let col = lerp_color(bright, bevel, (ax + ay) / 24.0);
                let edge_alpha = ((1.02_f32 - star) * 6.0).clamp(0.0, 1.0);
                canvas.blend(cx as i32 + dx, cy as i32 + dy, col, edge_alpha);
            }
        }
    }

    // Inner obsidian jewel framed in bright gold.
    draw_diamond(canvas, cx as i32, cy as i32, 4, COL_OBSIDIAN_DEEP, bright);
    draw_diamond(canvas, cx as i32, cy as i32, 2, bright, bright);
}

fn render_divider_line(canvas: &mut Canvas, y: i32, accent_main: u32) {
    let w = canvas.width as i32;
    let center = w / 2;
    let half_span: i32 = 165;
    for dx in -half_span..=half_span {
        let t = (dx.abs() as f32 / half_span as f32).clamp(0.0, 1.0);
        let alpha = (1.0 - t) * 0.55;
        canvas.blend(center + dx, y, accent_main, alpha);
    }
    draw_diamond(canvas, center, y, 2, COL_GOLD_BRIGHT, accent_main);
}

fn render_progress_bar(
    canvas: &mut Canvas,
    state: &SplashState,
    layout: &LayoutMetrics,
    bright: u32,
    main: u32,
    bronze: u32,
) {
    let bx = layout.bar_x as i32;
    let by = layout.bar_y as i32;
    let bw = layout.bar_w as i32;
    let bh = layout.bar_h as i32;

    // Track interior.
    canvas.fill_rect(bx + 1, by + 1, bw - 2, bh - 2, COL_TRACK_BG);

    // Subtle inner bevel around track.
    for x in bx..(bx + bw) {
        let is_corner = x == bx || x == bx + bw - 1;
        if !is_corner {
            canvas.set(x, by, COL_BRONZE_DARK);
            canvas.set(x, by + bh - 1, bronze);
        }
    }
    for y in (by + 1)..(by + bh - 1) {
        canvas.set(bx, y, COL_BRONZE_DARK);
        canvas.set(bx + bw - 1, y, bronze);
    }

    let inner_x = bx + 2;
    let inner_y = by + 2;
    let inner_w = (bw - 4).max(0);
    let inner_h = (bh - 4).max(0);
    if inner_w == 0 || inner_h == 0 {
        return;
    }

    let (fill_start, fill_end) = match state.target_percent {
        Some(_) => {
            let ratio = (state.display_percent / 100.0).clamp(0.0, 1.0);
            let filled = (inner_w as f32 * ratio).round() as i32;
            (0, filled.clamp(0, inner_w))
        }
        None => {
            // Indeterminate traveling gold beacon.
            let seg = (inner_w / 4).max(40);
            let span = inner_w + seg;
            let pos = ((state.tick as i32 * 6) % span) - seg;
            (pos.max(0), (pos + seg).min(inner_w))
        }
    };

    let shimmer_x = ((state.tick as i32 * 5) % (inner_w + 80)) - 40;

    for rx in fill_start..fill_end {
        let px = inner_x + rx;
        let dist_shimmer = (rx - shimmer_x).abs() as f32;
        let shimmer = if dist_shimmer < 28.0 && !state.is_error {
            (1.0 - dist_shimmer / 28.0).powi(2) * 0.55
        } else {
            0.0
        };

        for ry in 0..inner_h {
            let py = inner_y + ry;
            let v = ry as f32 / (inner_h - 1).max(1) as f32;
            let base = if v < 0.45 {
                lerp_color(bright, main, v / 0.45)
            } else {
                lerp_color(main, COL_BRONZE_DARK, (v - 0.45) / 0.55)
            };
            let col = lerp_color(base, 0xFFF3C4, shimmer);
            canvas.set(px, py, col);
        }
    }

    // Subtle warm glow near the leading edge of a partial bar.
    if state.target_percent.is_some() && fill_end > 2 && fill_end < inner_w {
        let tip_x = inner_x + fill_end;
        for dy in -3..=bh + 2 {
            for dx in -4..=4 {
                let dist = ((dx * dx + dy * dy) as f32).sqrt();
                if dist < 5.0 && (dy < 0 || dy >= bh) {
                    canvas.blend(tip_x + dx, by + dy, bright, (1.0 - dist / 5.0) * 0.25);
                }
            }
        }
    }
}

fn draw_diamond(canvas: &mut Canvas, cx: i32, cy: i32, radius: i32, fill: u32, edge: u32) {
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            let d = dx.abs() + dy.abs();
            if d == radius {
                canvas.set(cx + dx, cy + dy, edge);
            } else if d < radius {
                canvas.set(cx + dx, cy + dy, fill);
            }
        }
    }
}

#[inline]
pub fn lerp_color(a: u32, b: u32, t: f32) -> u32 {
    let t = t.clamp(0.0, 1.0);
    let ar = ((a >> 16) & 0xFF) as f32;
    let ag = ((a >> 8) & 0xFF) as f32;
    let ab = (a & 0xFF) as f32;
    let br = ((b >> 16) & 0xFF) as f32;
    let bg = ((b >> 8) & 0xFF) as f32;
    let bb = (b & 0xFF) as f32;
    let r = (ar + (br - ar) * t).round() as u32;
    let g = (ag + (bg - ag) * t).round() as u32;
    let bl = (ab + (bb - ab) * t).round() as u32;
    (r << 16) | (g << 8) | bl
}

/// Truncates a string to fit within `max_chars`, appending `"..."` if needed.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars <= 3 {
        return text.chars().take(max_chars).collect();
    }
    let count = text.chars().count();
    if count <= max_chars {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(max_chars - 3).collect();
        out.push_str("...");
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_gold_border_and_progress_bar_fill_ratios() {
        let layout = LayoutMetrics::default();
        let mut canvas = Canvas::new(layout.width, layout.height);

        let mut state = SplashState::new(Some("Silkroad Online".into()), Some("Golden".into()));
        state.target_percent = Some(0);
        state.display_percent = 0.0;
        render_splash_frame(&mut canvas, &state, &layout);

        assert_eq!(canvas.get(0, 0), COL_BRONZE);
        let mid_y = layout.bar_y + layout.bar_h / 2;
        assert_eq!(canvas.get(layout.bar_x + 40, mid_y), COL_TRACK_BG);

        state.target_percent = Some(50);
        state.display_percent = 50.0;
        render_splash_frame(&mut canvas, &state, &layout);
        assert_ne!(canvas.get(layout.bar_x + 40, mid_y), COL_TRACK_BG);
        assert_eq!(canvas.get(layout.bar_x + layout.bar_w - 20, mid_y), COL_TRACK_BG);

        state.apply(SplashMessage::Done {
            message: Some("Launched".into()),
        });
        assert!(state.is_done);
        assert_eq!(state.percent_label(), "100%");
        render_splash_frame(&mut canvas, &state, &layout);
        assert_ne!(canvas.get(layout.bar_x + layout.bar_w - 20, mid_y), COL_TRACK_BG);
    }

    #[test]
    fn error_state_switches_accent_to_crimson() {
        let layout = LayoutMetrics::default();
        let mut canvas = Canvas::new(layout.width, layout.height);
        let mut state = SplashState::new(None, None);
        state.apply(SplashMessage::Error {
            message: "Wine missing".into(),
        });
        render_splash_frame(&mut canvas, &state, &layout);
        assert_eq!(canvas.get(0, 0), COL_ERROR_DARK);
        assert_eq!(state.percent_label(), "ERR");
    }

    #[test]
    fn indeterminate_progress_animates_traveling_segment() {
        let layout = LayoutMetrics::default();
        let mut c1 = Canvas::new(layout.width, layout.height);
        let mut c2 = Canvas::new(layout.width, layout.height);
        let mut state = SplashState::new(None, None);
        state.apply(SplashMessage::Progress {
            stage: "prefix".into(),
            percent: None,
            message: "Preparing prefix".into(),
            detail: None,
        });
        assert_eq!(state.percent_label(), "...");
        state.tick = 10;
        render_splash_frame(&mut c1, &state, &layout);
        state.tick = 36;
        render_splash_frame(&mut c2, &state, &layout);
        assert_ne!(c1.pixels, c2.pixels);
    }

    #[test]
    fn truncates_long_utf8_text_cleanly() {
        assert_eq!(truncate_chars("Kısa", 10), "Kısa");
        assert_eq!(truncate_chars("Çok uzun durum mesajı örneği", 12), "Çok uzun ...");
    }
}

//! Embedded original Silkroad Launcher PNG assets (MIT License — JellyBitz/SilkroadLauncher)
//! plus the Silkroad Linux Runtime application icon.

pub const APP_ICON_PNG: &[u8] = include_bytes!("../../assets/app_icon.png");

/// Decoded RGBA8 bitmap.
#[derive(Debug, Clone)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    pub fn decode_png(bytes: &[u8]) -> Result<Self, String> {
        let mut decoder = png::Decoder::new(bytes);
        decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = decoder.read_info().map_err(|e| format!("png header: {e}"))?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).map_err(|e| format!("png frame: {e}"))?;
        let raw = &buf[..info.buffer_size()];
        let rgba = match info.color_type {
            png::ColorType::Rgba => raw.to_vec(),
            png::ColorType::Rgb => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for px in raw.as_chunks::<3>().0 {
                    out.extend_from_slice(&[px[0], px[1], px[2], 255]);
                }
                out
            }
            png::ColorType::GrayscaleAlpha => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for px in raw.as_chunks::<2>().0 {
                    out.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
                out
            }
            png::ColorType::Grayscale => {
                let mut out = Vec::with_capacity((info.width * info.height * 4) as usize);
                for &g in raw {
                    out.extend_from_slice(&[g, g, g, 255]);
                }
                out
            }
            other => return Err(format!("unsupported PNG color type: {other:?}")),
        };
        Ok(Self {
            width: info.width,
            height: info.height,
            data: rgba,
        })
    }

    pub fn from_png_bytes(bytes: &[u8], name: &str) -> Self {
        Self::decode_png(bytes).unwrap_or_else(|e| panic!("failed to decode asset {name}: {e}"))
    }
}

/// Normal / hover / pressed sprite trio for interactive launcher buttons.
pub struct ButtonSprites {
    pub normal: RgbaImage,
    pub hover: RgbaImage,
    pub pressed: RgbaImage,
}

impl ButtonSprites {
    pub fn pick(&self, hovered: bool, pressed: bool) -> &RgbaImage {
        if pressed {
            &self.pressed
        } else if hovered {
            &self.hover
        } else {
            &self.normal
        }
    }
}

/// Complete skin atlas decoded once at startup.
pub struct SkinAssets {
    pub background: RgbaImage,
    pub divisions_bg: RgbaImage,
    pub divisions_selected: RgbaImage,
    pub home_icon: RgbaImage,
    pub home_icon_hover: RgbaImage,
    pub notice_selected: RgbaImage,
    pub scroll_bg: RgbaImage,
    pub scroll_thumb: RgbaImage,
    pub scroll_up: ButtonSprites,
    pub scroll_down: ButtonSprites,
    pub option_btn: ButtonSprites,
    pub select_exe_btn: ButtonSprites,
    pub exit_btn: ButtonSprites,
    pub start_btn: ButtonSprites,
    pub start_updating: RgbaImage,
    pub updating_bg: RgbaImage,
    pub updating_bar: RgbaImage,
    pub settings_top: RgbaImage,
    pub settings_combo_bg: RgbaImage,
    pub settings_combo_arrow: ButtonSprites,
    pub settings_checkbox: RgbaImage,
    pub settings_checkbox_checked: RgbaImage,
    pub settings_save: ButtonSprites,
}

macro_rules! load_png {
    ($rel:literal) => {
        RgbaImage::from_png_bytes(include_bytes!(concat!("../../assets/", $rel)), $rel)
    };
}

impl SkinAssets {
    pub fn load() -> Self {
        Self {
            background: load_png!("background.dat"),
            divisions_bg: load_png!("divisions_background.dat"),
            divisions_selected: load_png!("divisions_selected_icon.dat"),
            home_icon: load_png!("home_icon.dat"),
            home_icon_hover: load_png!("home_icon_onhover.dat"),
            notice_selected: load_png!("notice/selected_icon.dat"),
            scroll_bg: load_png!("notice/scroll_background.dat"),
            scroll_thumb: load_png!("notice/scroll_thumb.dat"),
            scroll_up: ButtonSprites {
                normal: load_png!("notice/scroll_arrow_up.dat"),
                hover: load_png!("notice/scroll_arrow_up_onhover.dat"),
                pressed: load_png!("notice/scroll_arrow_up_onpressed.dat"),
            },
            scroll_down: ButtonSprites {
                normal: load_png!("notice/scroll_arrow_down.dat"),
                hover: load_png!("notice/scroll_arrow_down_onhover.dat"),
                pressed: load_png!("notice/scroll_arrow_down_onpressed.dat"),
            },
            option_btn: ButtonSprites {
                normal: load_png!("option_button.dat"),
                hover: load_png!("option_button_onhover.dat"),
                pressed: load_png!("option_button_onpressed.dat"),
            },
            select_exe_btn: ButtonSprites {
                normal: load_png!("guide_button.dat"),
                hover: load_png!("guide_button_onhover.dat"),
                pressed: load_png!("guide_button_onpressed.dat"),
            },
            exit_btn: ButtonSprites {
                normal: load_png!("exit_button.dat"),
                hover: load_png!("exit_button_onhover.dat"),
                pressed: load_png!("exit_button_onpressed.dat"),
            },
            start_btn: ButtonSprites {
                normal: load_png!("start_button.dat"),
                hover: load_png!("start_button_onhover.dat"),
                pressed: load_png!("start_button_onpressed.dat"),
            },
            start_updating: load_png!("start_button_updating.dat"),
            updating_bg: load_png!("updating_background.dat"),
            updating_bar: load_png!("updating_bar.dat"),
            settings_top: load_png!("settings/frame_top.dat"),
            settings_combo_bg: load_png!("settings/combobox_background.dat"),
            settings_combo_arrow: ButtonSprites {
                normal: load_png!("settings/combobox_arrow.dat"),
                hover: load_png!("settings/combobox_arrow_onhover.dat"),
                pressed: load_png!("settings/combobox_arrow_onpressed.dat"),
            },
            settings_checkbox: load_png!("settings/checkbox.dat"),
            settings_checkbox_checked: load_png!("settings/checkbox_checked.dat"),
            settings_save: ButtonSprites {
                normal: load_png!("settings/save_button.dat"),
                hover: load_png!("settings/save_button_onhover.dat"),
                pressed: load_png!("settings/save_button_onpressed.dat"),
            },
        }
    }
}

/// ARGB/BGRA (`0x00RRGGBB` little-endian bytes B,G,R,0) framebuffer matching X11 depth 24/32 ZPixmap.
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u8; (width * height * 4) as usize],
        }
    }

    pub fn blit(&mut self, img: &RgbaImage, dst_x: i32, dst_y: i32) {
        self.blit_region(img, 0, 0, img.width, img.height, dst_x, dst_y);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn blit_region(
        &mut self,
        img: &RgbaImage,
        src_x: u32,
        src_y: u32,
        region_w: u32,
        region_h: u32,
        dst_x: i32,
        dst_y: i32,
    ) {
        let max_w = region_w.min(img.width.saturating_sub(src_x));
        let max_h = region_h.min(img.height.saturating_sub(src_y));
        for row in 0..max_h {
            let py = dst_y + row as i32;
            if py < 0 || py >= self.height as i32 {
                continue;
            }
            for col in 0..max_w {
                let px = dst_x + col as i32;
                if px < 0 || px >= self.width as i32 {
                    continue;
                }
                let si = (((src_y + row) * img.width + (src_x + col)) * 4) as usize;
                let di = ((py as u32 * self.width + px as u32) * 4) as usize;
                let a = u32::from(img.data[si + 3]);
                if a == 0 {
                    continue;
                }
                let sr = u32::from(img.data[si]);
                let sg = u32::from(img.data[si + 1]);
                let sb = u32::from(img.data[si + 2]);
                if a == 255 {
                    self.pixels[di] = sb as u8;
                    self.pixels[di + 1] = sg as u8;
                    self.pixels[di + 2] = sr as u8;
                    self.pixels[di + 3] = 255;
                } else {
                    let inv = 255 - a;
                    self.pixels[di] = ((sb * a + u32::from(self.pixels[di]) * inv) / 255) as u8;
                    self.pixels[di + 1] =
                        ((sg * a + u32::from(self.pixels[di + 1]) * inv) / 255) as u8;
                    self.pixels[di + 2] =
                        ((sr * a + u32::from(self.pixels[di + 2]) * inv) / 255) as u8;
                    self.pixels[di + 3] = 255;
                }
            }
        }
    }

    pub fn blit_scaled_bar(&mut self, img: &RgbaImage, dst_x: i32, dst_y: i32, draw_w: u32, draw_h: u32) {
        if draw_w == 0 || draw_h == 0 || img.width == 0 || img.height == 0 {
            return;
        }
        for row in 0..draw_h {
            let py = dst_y + row as i32;
            if py < 0 || py >= self.height as i32 {
                continue;
            }
            let sy = (row * img.height) / draw_h;
            for col in 0..draw_w {
                let px = dst_x + col as i32;
                if px < 0 || px >= self.width as i32 {
                    continue;
                }
                let sx = ((col * img.width) / draw_w).min(img.width - 1);
                let si = ((sy * img.width + sx) * 4) as usize;
                let di = ((py as u32 * self.width + px as u32) * 4) as usize;
                let a = u32::from(img.data[si + 3]);
                if a == 0 {
                    continue;
                }
                let inv = 255 - a;
                let sr = u32::from(img.data[si]);
                let sg = u32::from(img.data[si + 1]);
                let sb = u32::from(img.data[si + 2]);
                self.pixels[di] = ((sb * a + u32::from(self.pixels[di]) * inv) / 255) as u8;
                self.pixels[di + 1] = ((sg * a + u32::from(self.pixels[di + 1]) * inv) / 255) as u8;
                self.pixels[di + 2] = ((sr * a + u32::from(self.pixels[di + 2]) * inv) / 255) as u8;
                self.pixels[di + 3] = 255;
            }
        }
    }

    pub fn fill_rect_alpha(&mut self, x: i32, y: i32, w: u32, h: u32, rgb: u32, alpha: u8) {
        let a = u32::from(alpha);
        let inv = 255 - a;
        let sr = (rgb >> 16) & 0xFF;
        let sg = (rgb >> 8) & 0xFF;
        let sb = rgb & 0xFF;
        for row in 0..h {
            let py = y + row as i32;
            if py < 0 || py >= self.height as i32 {
                continue;
            }
            for col in 0..w {
                let px = x + col as i32;
                if px < 0 || px >= self.width as i32 {
                    continue;
                }
                let di = ((py as u32 * self.width + px as u32) * 4) as usize;
                self.pixels[di] = ((sb * a + u32::from(self.pixels[di]) * inv) / 255) as u8;
                self.pixels[di + 1] = ((sg * a + u32::from(self.pixels[di + 1]) * inv) / 255) as u8;
                self.pixels[di + 2] = ((sr * a + u32::from(self.pixels[di + 2]) * inv) / 255) as u8;
                self.pixels[di + 3] = 255;
            }
        }
    }

    pub fn draw_rect_outline(&mut self, x: i32, y: i32, w: u32, h: u32, rgb: u32, alpha: u8) {
        self.fill_rect_alpha(x, y, w, 1, rgb, alpha);
        self.fill_rect_alpha(x, y + h as i32 - 1, w, 1, rgb, alpha);
        self.fill_rect_alpha(x, y, 1, h, rgb, alpha);
        self.fill_rect_alpha(x + w as i32 - 1, y, 1, h, rgb, alpha);
    }

    /// Tiles clean blank textured background columns (`sample_x..sample_x+16`) over `dst_start_x..dst_start_x+span_w`
    /// to cleanly erase baked text while keeping button bevel and diamond icon intact.
    pub fn patch_textured_span(
        &mut self,
        img: &RgbaImage,
        dst_x: i32,
        dst_y: i32,
        sample_x: u32,
        dst_start_x: u32,
        span_w: u32,
    ) {
        let sample_w = 16u32.min(img.width.saturating_sub(sample_x)).max(1);
        for row in 2..img.height.saturating_sub(2) {
            for col in 0..span_w {
                let sx = (sample_x + (col % sample_w)).min(img.width - 1);
                let sy = row;
                let si = ((sy * img.width + sx) * 4) as usize;
                let px = dst_x + (dst_start_x + col) as i32;
                let py = dst_y + row as i32;
                if px < 0 || py < 0 || px >= self.width as i32 || py >= self.height as i32 {
                    continue;
                }
                let di = ((py as u32 * self.width + px as u32) * 4) as usize;
                self.pixels[di] = img.data[si + 2];
                self.pixels[di + 1] = img.data[si + 1];
                self.pixels[di + 2] = img.data[si];
                self.pixels[di + 3] = 255;
            }
        }
    }
}

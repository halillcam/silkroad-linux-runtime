use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::mem::{self, MaybeUninit};
use std::ptr;

use crate::theme::{
    truncate_chars, Canvas, LayoutMetrics, SplashRenderer, SplashState, COL_ERROR_BRIGHT,
    COL_FOOTER, COL_GOLD, COL_GOLD_BRIGHT, COL_IVORY, COL_MUTED, COL_PARCHMENT,
};

const RTLD_NOW: c_int = 2;
const Z_PIXMAP: c_int = 2;
const PROP_MODE_REPLACE: c_int = 0;
const EXPOSURE_MASK: c_long = 1 << 15;
const KEY_PRESS_MASK: c_long = 1 << 0;
const KEY_PRESS: c_int = 2;
const EXPOSE: c_int = 12;
const CLIENT_MESSAGE: c_int = 33;
const XK_ESCAPE: c_ulong = 0xff1b;
const XA_ATOM: c_ulong = 4;

const US_POSITION: c_long = 1 << 0;
const P_POSITION: c_long = 1 << 2;
const P_SIZE: c_long = 1 << 3;
const P_MIN_SIZE: c_long = 1 << 4;
const P_MAX_SIZE: c_long = 1 << 5;

#[link(name = "dl")]
extern "C" {
    fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

enum Display {}
enum Visual {}
enum GcOpaque {}
enum XftDraw {}
enum XftFont {}

type Xid = c_ulong;
type Atom = c_ulong;
type Window = Xid;
type Drawable = Xid;
type Pixmap = Xid;
type Colormap = Xid;
type Gc = *mut GcOpaque;

#[repr(C)]
struct XImageFuncs {
    create_image: *const c_void,
    destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
    get_pixel: *const c_void,
    put_pixel: *const c_void,
    sub_image: *const c_void,
    add_pixel: *const c_void,
}

#[repr(C)]
struct XImage {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut c_char,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
    obdata: *mut c_char,
    f: XImageFuncs,
}

#[repr(C)]
struct XAspect {
    x: c_int,
    y: c_int,
}

#[repr(C)]
struct XSizeHints {
    flags: c_long,
    x: c_int,
    y: c_int,
    width: c_int,
    height: c_int,
    min_width: c_int,
    min_height: c_int,
    max_width: c_int,
    max_height: c_int,
    width_inc: c_int,
    height_inc: c_int,
    min_aspect: XAspect,
    max_aspect: XAspect,
    base_width: c_int,
    base_height: c_int,
    win_gravity: c_int,
}

#[repr(C)]
struct MotifWmHints {
    flags: c_ulong,
    functions: c_ulong,
    decorations: c_ulong,
    input_mode: c_long,
    status: c_ulong,
}

#[repr(C)]
struct XClientMessageEvent {
    event_type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: Window,
    message_type: Atom,
    format: c_int,
    data: [c_long; 5],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct XEvent {
    raw: [u64; 24],
}

#[repr(C)]
struct XRenderColor {
    red: u16,
    green: u16,
    blue: u16,
    alpha: u16,
}

#[repr(C)]
struct XftColor {
    pixel: c_ulong,
    color: XRenderColor,
}

#[repr(C)]
#[derive(Default)]
struct XGlyphInfo {
    width: u16,
    height: u16,
    x: i16,
    y: i16,
    x_off: i16,
    y_off: i16,
}

#[repr(C)]
struct XineramaScreenInfo {
    screen_number: c_int,
    x_org: i16,
    y_org: i16,
    width: i16,
    height: i16,
}

type FnOpenDisplay = unsafe extern "C" fn(*const c_char) -> *mut Display;
type FnCloseDisplay = unsafe extern "C" fn(*mut Display) -> c_int;
type FnDefaultScreen = unsafe extern "C" fn(*mut Display) -> c_int;
type FnDefaultRootWindow = unsafe extern "C" fn(*mut Display) -> Window;
type FnDefaultVisual = unsafe extern "C" fn(*mut Display, c_int) -> *mut Visual;
type FnDefaultColormap = unsafe extern "C" fn(*mut Display, c_int) -> Colormap;
type FnDefaultDepth = unsafe extern "C" fn(*mut Display, c_int) -> c_int;
type FnDisplayWidth = unsafe extern "C" fn(*mut Display, c_int) -> c_int;
type FnDisplayHeight = unsafe extern "C" fn(*mut Display, c_int) -> c_int;
type FnCreateSimpleWindow = unsafe extern "C" fn(
    *mut Display,
    Window,
    c_int,
    c_int,
    c_uint,
    c_uint,
    c_uint,
    c_ulong,
    c_ulong,
) -> Window;
type FnDestroyWindow = unsafe extern "C" fn(*mut Display, Window) -> c_int;
type FnUnmapWindow = unsafe extern "C" fn(*mut Display, Window) -> c_int;
type FnStoreName = unsafe extern "C" fn(*mut Display, Window, *const c_char) -> c_int;
type FnInternAtom = unsafe extern "C" fn(*mut Display, *const c_char, c_int) -> Atom;
type FnChangeProperty = unsafe extern "C" fn(
    *mut Display,
    Window,
    Atom,
    Atom,
    c_int,
    c_int,
    *const u8,
    c_int,
) -> c_int;
type FnSetWmProtocols = unsafe extern "C" fn(*mut Display, Window, *mut Atom, c_int) -> c_int;
type FnAllocSizeHints = unsafe extern "C" fn() -> *mut XSizeHints;
type FnSetWmNormalHints = unsafe extern "C" fn(*mut Display, Window, *mut XSizeHints);
type FnSelectInput = unsafe extern "C" fn(*mut Display, Window, c_long) -> c_int;
type FnMapRaised = unsafe extern "C" fn(*mut Display, Window) -> c_int;
type FnMoveWindow = unsafe extern "C" fn(*mut Display, Window, c_int, c_int) -> c_int;
type FnCreateGc = unsafe extern "C" fn(*mut Display, Drawable, c_ulong, *mut c_void) -> Gc;
type FnFreeGc = unsafe extern "C" fn(*mut Display, Gc) -> c_int;
type FnCreatePixmap = unsafe extern "C" fn(*mut Display, Drawable, c_uint, c_uint, c_uint) -> Pixmap;
type FnFreePixmap = unsafe extern "C" fn(*mut Display, Pixmap) -> c_int;
type FnCreateImage = unsafe extern "C" fn(
    *mut Display,
    *mut Visual,
    c_uint,
    c_int,
    c_int,
    *mut c_char,
    c_uint,
    c_uint,
    c_int,
    c_int,
) -> *mut XImage;
type FnPutImage = unsafe extern "C" fn(
    *mut Display,
    Drawable,
    Gc,
    *mut XImage,
    c_int,
    c_int,
    c_int,
    c_int,
    c_uint,
    c_uint,
) -> c_int;
type FnCopyArea = unsafe extern "C" fn(
    *mut Display,
    Drawable,
    Drawable,
    Gc,
    c_int,
    c_int,
    c_uint,
    c_uint,
    c_int,
    c_int,
) -> c_int;
type FnFlush = unsafe extern "C" fn(*mut Display) -> c_int;
type FnSync = unsafe extern "C" fn(*mut Display, c_int) -> c_int;
type FnPending = unsafe extern "C" fn(*mut Display) -> c_int;
type FnNextEvent = unsafe extern "C" fn(*mut Display, *mut XEvent) -> c_int;
type FnLookupKeysym = unsafe extern "C" fn(*mut XEvent, c_int) -> c_ulong;
type FnSetForeground = unsafe extern "C" fn(*mut Display, Gc, c_ulong) -> c_int;
type FnDrawString =
    unsafe extern "C" fn(*mut Display, Drawable, Gc, c_int, c_int, *const c_char, c_int) -> c_int;
type FnFree = unsafe extern "C" fn(*mut c_void) -> c_int;

type FnXftDrawCreate =
    unsafe extern "C" fn(*mut Display, Drawable, *mut Visual, Colormap) -> *mut XftDraw;
type FnXftDrawDestroy = unsafe extern "C" fn(*mut XftDraw);
type FnXftFontOpenName = unsafe extern "C" fn(*mut Display, c_int, *const c_char) -> *mut XftFont;
type FnXftFontClose = unsafe extern "C" fn(*mut Display, *mut XftFont);
type FnXftColorAllocValue = unsafe extern "C" fn(
    *mut Display,
    *mut Visual,
    Colormap,
    *const XRenderColor,
    *mut XftColor,
) -> c_int;
type FnXftColorFree = unsafe extern "C" fn(*mut Display, *mut Visual, Colormap, *mut XftColor);
type FnXftTextExtentsUtf8 =
    unsafe extern "C" fn(*mut Display, *mut XftFont, *const u8, c_int, *mut XGlyphInfo);
type FnXftDrawStringUtf8 = unsafe extern "C" fn(
    *mut XftDraw,
    *const XftColor,
    *mut XftFont,
    c_int,
    c_int,
    *const u8,
    c_int,
);

type FnXineramaIsActive = unsafe extern "C" fn(*mut Display) -> c_int;
type FnXineramaQueryScreens = unsafe extern "C" fn(*mut Display, *mut c_int) -> *mut XineramaScreenInfo;

struct DynLib(*mut c_void);

impl DynLib {
    fn open(soname: &str) -> Result<Self, String> {
        let cname = CString::new(soname).map_err(|_| "invalid library name".to_string())?;
        let handle = unsafe { dlopen(cname.as_ptr(), RTLD_NOW) };
        if handle.is_null() {
            Err(format!("failed to load {soname}"))
        } else {
            Ok(Self(handle))
        }
    }

    unsafe fn sym<T: Copy>(&self, name: &str) -> Result<T, String> {
        let cname = CString::new(name).map_err(|_| "invalid symbol name".to_string())?;
        let ptr = dlsym(self.0, cname.as_ptr());
        if ptr.is_null() {
            return Err(format!("missing symbol {name}"));
        }
        Ok(mem::transmute_copy::<*mut c_void, T>(&ptr))
    }
}

// Intentionally omit `dlclose` on `DynLib`: libX11, libXft/Xrender, and libXinerama
// register XCloseDisplay extension hooks and atexit handlers that segfault if unmapped.

struct X11Api {
    _lib: DynLib,
    open_display: FnOpenDisplay,
    close_display: FnCloseDisplay,
    default_screen: FnDefaultScreen,
    default_root_window: FnDefaultRootWindow,
    default_visual: FnDefaultVisual,
    default_colormap: FnDefaultColormap,
    default_depth: FnDefaultDepth,
    display_width: FnDisplayWidth,
    display_height: FnDisplayHeight,
    create_simple_window: FnCreateSimpleWindow,
    unmap_window: FnUnmapWindow,
    destroy_window: FnDestroyWindow,
    store_name: FnStoreName,
    intern_atom: FnInternAtom,
    change_property: FnChangeProperty,
    set_wm_protocols: FnSetWmProtocols,
    alloc_size_hints: FnAllocSizeHints,
    set_wm_normal_hints: FnSetWmNormalHints,
    select_input: FnSelectInput,
    map_raised: FnMapRaised,
    move_window: FnMoveWindow,
    create_gc: FnCreateGc,
    free_gc: FnFreeGc,
    create_pixmap: FnCreatePixmap,
    free_pixmap: FnFreePixmap,
    create_image: FnCreateImage,
    put_image: FnPutImage,
    copy_area: FnCopyArea,
    flush: FnFlush,
    sync: FnSync,
    pending: FnPending,
    next_event: FnNextEvent,
    lookup_keysym: FnLookupKeysym,
    set_foreground: FnSetForeground,
    draw_string: FnDrawString,
    free: FnFree,
}

impl X11Api {
    fn load() -> Result<Self, String> {
        let lib = DynLib::open("libX11.so.6")?;
        unsafe {
            Ok(Self {
                open_display: lib.sym("XOpenDisplay")?,
                close_display: lib.sym("XCloseDisplay")?,
                default_screen: lib.sym("XDefaultScreen")?,
                default_root_window: lib.sym("XDefaultRootWindow")?,
                default_visual: lib.sym("XDefaultVisual")?,
                default_colormap: lib.sym("XDefaultColormap")?,
                default_depth: lib.sym("XDefaultDepth")?,
                display_width: lib.sym("XDisplayWidth")?,
                display_height: lib.sym("XDisplayHeight")?,
                create_simple_window: lib.sym("XCreateSimpleWindow")?,
                unmap_window: lib.sym("XUnmapWindow")?,
                destroy_window: lib.sym("XDestroyWindow")?,
                store_name: lib.sym("XStoreName")?,
                intern_atom: lib.sym("XInternAtom")?,
                change_property: lib.sym("XChangeProperty")?,
                set_wm_protocols: lib.sym("XSetWMProtocols")?,
                alloc_size_hints: lib.sym("XAllocSizeHints")?,
                set_wm_normal_hints: lib.sym("XSetWMNormalHints")?,
                select_input: lib.sym("XSelectInput")?,
                map_raised: lib.sym("XMapRaised")?,
                move_window: lib.sym("XMoveWindow")?,
                create_gc: lib.sym("XCreateGC")?,
                free_gc: lib.sym("XFreeGC")?,
                create_pixmap: lib.sym("XCreatePixmap")?,
                free_pixmap: lib.sym("XFreePixmap")?,
                create_image: lib.sym("XCreateImage")?,
                put_image: lib.sym("XPutImage")?,
                copy_area: lib.sym("XCopyArea")?,
                flush: lib.sym("XFlush")?,
                sync: lib.sym("XSync")?,
                pending: lib.sym("XPending")?,
                next_event: lib.sym("XNextEvent")?,
                lookup_keysym: lib.sym("XLookupKeysym")?,
                set_foreground: lib.sym("XSetForeground")?,
                draw_string: lib.sym("XDrawString")?,
                free: lib.sym("XFree")?,
                _lib: lib,
            })
        }
    }
}

struct XftRenderer {
    _lib: DynLib,
    draw_destroy: FnXftDrawDestroy,
    font_close: FnXftFontClose,
    color_free: FnXftColorFree,
    text_extents: FnXftTextExtentsUtf8,
    draw_string: FnXftDrawStringUtf8,
    display: *mut Display,
    visual: *mut Visual,
    colormap: Colormap,
    draw: *mut XftDraw,
    font_title: *mut XftFont,
    font_server: *mut XftFont,
    font_status: *mut XftFont,
    font_small: *mut XftFont,
    col_shadow: XftColor,
    col_gold_bright: XftColor,
    col_gold: XftColor,
    col_parchment: XftColor,
    col_ivory: XftColor,
    col_muted: XftColor,
    col_footer: XftColor,
    col_error: XftColor,
}

impl XftRenderer {
    fn try_create(
        display: *mut Display,
        screen: c_int,
        drawable: Drawable,
        visual: *mut Visual,
        colormap: Colormap,
    ) -> Option<Self> {
        let lib = DynLib::open("libXft.so.2").ok()?;
        let (
            draw_create,
            draw_destroy,
            font_open,
            font_close,
            color_alloc,
            color_free,
            text_extents,
            draw_string,
        ) = unsafe {
            (
                lib.sym::<FnXftDrawCreate>("XftDrawCreate").ok()?,
                lib.sym::<FnXftDrawDestroy>("XftDrawDestroy").ok()?,
                lib.sym::<FnXftFontOpenName>("XftFontOpenName").ok()?,
                lib.sym::<FnXftFontClose>("XftFontClose").ok()?,
                lib.sym::<FnXftColorAllocValue>("XftColorAllocValue").ok()?,
                lib.sym::<FnXftColorFree>("XftColorFree").ok()?,
                lib.sym::<FnXftTextExtentsUtf8>("XftTextExtentsUtf8").ok()?,
                lib.sym::<FnXftDrawStringUtf8>("XftDrawStringUtf8").ok()?,
            )
        };

        let draw = unsafe { draw_create(display, drawable, visual, colormap) };
        if draw.is_null() {
            return None;
        }

        let open_first = |patterns: &[&str]| -> *mut XftFont {
            for pat in patterns {
                if let Ok(c_pat) = CString::new(*pat) {
                    let f = unsafe { font_open(display, screen, c_pat.as_ptr()) };
                    if !f.is_null() {
                        return f;
                    }
                }
            }
            ptr::null_mut()
        };

        let font_title = open_first(&[
            "Liberation Serif:bold:pixelsize=21",
            "DejaVu Serif:bold:pixelsize=21",
            "serif:bold:pixelsize=21",
        ]);
        let font_server = open_first(&[
            "Liberation Sans:bold:pixelsize=11",
            "DejaVu Sans:bold:pixelsize=11",
            "sans:bold:pixelsize=11",
        ]);
        let font_status = open_first(&[
            "Liberation Sans:pixelsize=12",
            "DejaVu Sans:pixelsize=12",
            "sans:pixelsize=12",
        ]);
        let font_small = open_first(&[
            "Liberation Sans:pixelsize=10",
            "DejaVu Sans:pixelsize=10",
            "sans:pixelsize=10",
        ]);

        if font_title.is_null() || font_status.is_null() {
            unsafe {
                for f in [font_title, font_server, font_status, font_small] {
                    if !f.is_null() {
                        font_close(display, f);
                    }
                }
                draw_destroy(draw);
            }
            return None;
        }

        let alloc = |rgb: u32, alpha: u16| -> XftColor {
            let r = (((rgb >> 16) & 0xFF) as u16) * 257;
            let g = (((rgb >> 8) & 0xFF) as u16) * 257;
            let b = ((rgb & 0xFF) as u16) * 257;
            let rc = XRenderColor {
                red: ((u32::from(r) * u32::from(alpha)) / 0xFFFF) as u16,
                green: ((u32::from(g) * u32::from(alpha)) / 0xFFFF) as u16,
                blue: ((u32::from(b) * u32::from(alpha)) / 0xFFFF) as u16,
                alpha,
            };
            let mut out = MaybeUninit::<XftColor>::zeroed();
            unsafe {
                let _ = color_alloc(display, visual, colormap, &rc, out.as_mut_ptr());
                out.assume_init()
            }
        };

        Some(Self {
            _lib: lib,
            draw_destroy,
            font_close,
            color_free,
            text_extents,
            draw_string,
            display,
            visual,
            colormap,
            draw,
            font_title,
            font_server: if font_server.is_null() {
                font_status
            } else {
                font_server
            },
            font_status,
            font_small: if font_small.is_null() {
                font_status
            } else {
                font_small
            },
            col_shadow: alloc(0x040508, 0xD800),
            col_gold_bright: alloc(COL_GOLD_BRIGHT, 0xFFFF),
            col_gold: alloc(COL_GOLD, 0xFFFF),
            col_parchment: alloc(COL_PARCHMENT, 0xFFFF),
            col_ivory: alloc(COL_IVORY, 0xFFFF),
            col_muted: alloc(COL_MUTED, 0xFFFF),
            col_footer: alloc(COL_FOOTER, 0xFFFF),
            col_error: alloc(COL_ERROR_BRIGHT, 0xFFFF),
        })
    }

    fn text_width(&self, font: *mut XftFont, text: &str) -> i32 {
        let mut ext = XGlyphInfo::default();
        unsafe {
            (self.text_extents)(
                self.display,
                font,
                text.as_ptr(),
                text.len() as c_int,
                &mut ext,
            );
        }
        i32::from(ext.x_off)
    }

    fn draw_text(&self, font: *mut XftFont, color: &XftColor, x: i32, y: i32, text: &str) {
        if text.is_empty() {
            return;
        }
        unsafe {
            (self.draw_string)(
                self.draw,
                &self.col_shadow,
                font,
                x + 1,
                y + 1,
                text.as_ptr(),
                text.len() as c_int,
            );
            (self.draw_string)(
                self.draw,
                color,
                font,
                x,
                y,
                text.as_ptr(),
                text.len() as c_int,
            );
        }
    }

    fn draw_centered(&self, font: *mut XftFont, color: &XftColor, width: i32, y: i32, text: &str) {
        let tw = self.text_width(font, text);
        let x = ((width - tw) / 2).max(12);
        self.draw_text(font, color, x, y, text);
    }

    fn render_labels(&self, state: &SplashState, layout: &LayoutMetrics) {
        let w = layout.width as i32;
        let title_col = if state.is_error {
            &self.col_error
        } else {
            &self.col_gold_bright
        };

        let title = truncate_chars(&state.title, 28);
        self.draw_centered(self.font_title, title_col, w, layout.title_y, &title);

        let badge = match &state.server {
            Some(srv) => format!("{}  ·  {}", srv.to_uppercase(), state.subtitle),
            None => state.subtitle.clone(),
        };
        let badge = truncate_chars(&badge, 46);
        self.draw_centered(
            self.font_server,
            &self.col_parchment,
            w,
            layout.server_y,
            &badge,
        );

        let pct = state.percent_label();
        let pct_w = self.text_width(self.font_server, &pct);
        let pct_x = (layout.bar_x + layout.bar_w) as i32 - pct_w;
        let pct_col = if state.is_error {
            &self.col_error
        } else {
            &self.col_gold
        };
        self.draw_text(self.font_server, pct_col, pct_x, layout.status_y, &pct);

        let msg_col = if state.is_error {
            &self.col_error
        } else {
            &self.col_ivory
        };
        let max_msg_w = (pct_x - layout.margin_x as i32 - 14).max(80);
        let msg = fit_xft_text(self, self.font_status, &state.message, max_msg_w);
        self.draw_text(
            self.font_status,
            msg_col,
            layout.margin_x as i32,
            layout.status_y,
            &msg,
        );

        let footer = "sro-linux-runtime";
        let footer_w = self.text_width(self.font_small, footer);
        let footer_x = (layout.bar_x + layout.bar_w) as i32 - footer_w;
        self.draw_text(
            self.font_small,
            &self.col_footer,
            footer_x,
            layout.detail_y,
            footer,
        );

        if let Some(detail) = &state.detail {
            let max_det_w = (footer_x - layout.margin_x as i32 - 12).max(60);
            let det = fit_xft_text(self, self.font_small, detail, max_det_w);
            self.draw_text(
                self.font_small,
                &self.col_muted,
                layout.margin_x as i32,
                layout.detail_y,
                &det,
            );
        }
    }
}

impl Drop for XftRenderer {
    fn drop(&mut self) {
        unsafe {
            for col in [
                &mut self.col_shadow,
                &mut self.col_gold_bright,
                &mut self.col_gold,
                &mut self.col_parchment,
                &mut self.col_ivory,
                &mut self.col_muted,
                &mut self.col_footer,
                &mut self.col_error,
            ] {
                (self.color_free)(self.display, self.visual, self.colormap, col);
            }
            if self.font_small != self.font_status {
                (self.font_close)(self.display, self.font_small);
            }
            if self.font_server != self.font_status {
                (self.font_close)(self.display, self.font_server);
            }
            (self.font_close)(self.display, self.font_status);
            (self.font_close)(self.display, self.font_title);
            (self.draw_destroy)(self.draw);
        }
    }
}

fn fit_xft_text(xft: &XftRenderer, font: *mut XftFont, text: &str, max_width: i32) -> String {
    if xft.text_width(font, text) <= max_width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while chars.len() > 3 {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push_str("...");
        if xft.text_width(font, &candidate) <= max_width {
            return candidate;
        }
    }
    "...".to_string()
}

pub enum WindowEvent {
    CloseRequested,
    Expose,
}

/// Borderless, centered, double-buffered native X11 splash window.
pub struct X11SplashWindow {
    x11: X11Api,
    display: *mut Display,
    window: Window,
    pixmap: Pixmap,
    gc: Gc,
    image: *mut XImage,
    wm_delete_window: Atom,
    canvas: Canvas,
    renderer: SplashRenderer,
    layout: LayoutMetrics,
    xft: Option<XftRenderer>,
}

impl X11SplashWindow {
    pub fn open(layout: LayoutMetrics) -> Result<Self, String> {
        let display_env = std::env::var_os("DISPLAY").filter(|v| !v.is_empty());
        if display_env.is_none() {
            return Err("DISPLAY is not set".to_string());
        }

        let x11 = X11Api::load()?;
        let display = unsafe { (x11.open_display)(ptr::null()) };
        if display.is_null() {
            return Err("XOpenDisplay failed".to_string());
        }

        let screen = unsafe { (x11.default_screen)(display) };
        let root = unsafe { (x11.default_root_window)(display) };
        let visual = unsafe { (x11.default_visual)(display, screen) };
        let colormap = unsafe { (x11.default_colormap)(display, screen) };
        let depth = unsafe { (x11.default_depth)(display, screen) };
        if depth < 24 {
            unsafe {
                (x11.close_display)(display);
            }
            return Err(format!("unsupported X11 color depth: {depth}"));
        }

        let (mon_x, mon_y, mon_w, mon_h) = primary_monitor_rect(&x11, display, screen);
        let pos_x = mon_x + (mon_w - layout.width as i32) / 2;
        let pos_y = mon_y + (mon_h - layout.height as i32) / 2;

        let window = unsafe {
            (x11.create_simple_window)(
                display,
                root,
                pos_x,
                pos_y,
                layout.width,
                layout.height,
                0,
                0,
                0x090B12,
            )
        };

        unsafe {
            let title = CString::new("Silkroad Online - Launching").unwrap();
            (x11.store_name)(display, window, title.as_ptr());

            // Borderless window hints (Motif / Cinnamon / GNOME / KDE / XFCE / Openbox).
            let motif_atom = intern(&x11, display, "_MOTIF_WM_HINTS");
            let hints = MotifWmHints {
                flags: 2,
                functions: 0,
                decorations: 0,
                input_mode: 0,
                status: 0,
            };
            (x11.change_property)(
                display,
                window,
                motif_atom,
                motif_atom,
                32,
                PROP_MODE_REPLACE,
                (&hints as *const MotifWmHints).cast::<u8>(),
                5,
            );

            // EWMH splash window type and stacking flags.
            let win_type = intern(&x11, display, "_NET_WM_WINDOW_TYPE");
            let splash_type = intern(&x11, display, "_NET_WM_WINDOW_TYPE_SPLASH");
            (x11.change_property)(
                display,
                window,
                win_type,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                (&splash_type as *const Atom).cast::<u8>(),
                1,
            );

            let wm_state = intern(&x11, display, "_NET_WM_STATE");
            let states = [
                intern(&x11, display, "_NET_WM_STATE_ABOVE"),
                intern(&x11, display, "_NET_WM_STATE_SKIP_TASKBAR"),
            ];
            (x11.change_property)(
                display,
                window,
                wm_state,
                XA_ATOM,
                32,
                PROP_MODE_REPLACE,
                states.as_ptr().cast::<u8>(),
                states.len() as c_int,
            );

            // Lock dimensions and request centered position.
            let size_hints = (x11.alloc_size_hints)();
            if !size_hints.is_null() {
                (*size_hints).flags = US_POSITION | P_POSITION | P_SIZE | P_MIN_SIZE | P_MAX_SIZE;
                (*size_hints).x = pos_x;
                (*size_hints).y = pos_y;
                (*size_hints).width = layout.width as c_int;
                (*size_hints).height = layout.height as c_int;
                (*size_hints).min_width = layout.width as c_int;
                (*size_hints).min_height = layout.height as c_int;
                (*size_hints).max_width = layout.width as c_int;
                (*size_hints).max_height = layout.height as c_int;
                (x11.set_wm_normal_hints)(display, window, size_hints);
                (x11.free)(size_hints.cast::<c_void>());
            }

            let mut wm_delete = intern(&x11, display, "WM_DELETE_WINDOW");
            (x11.set_wm_protocols)(display, window, &mut wm_delete, 1);
            (x11.select_input)(display, window, EXPOSURE_MASK | KEY_PRESS_MASK);
            (x11.map_raised)(display, window);
            (x11.move_window)(display, window, pos_x, pos_y);
            (x11.flush)(display);

            let gc = (x11.create_gc)(display, window, 0, ptr::null_mut());
            let pixmap = (x11.create_pixmap)(display, window, layout.width, layout.height, depth as c_uint);
            let mut canvas = Canvas::new(layout.width, layout.height);
            let renderer = SplashRenderer::new(layout);
            let image = (x11.create_image)(
                display,
                visual,
                depth as c_uint,
                Z_PIXMAP,
                0,
                canvas.pixels.as_mut_ptr().cast::<c_char>(),
                layout.width,
                layout.height,
                32,
                (layout.width * 4) as c_int,
            );
            if image.is_null() {
                (x11.free_pixmap)(display, pixmap);
                (x11.free_gc)(display, gc);
                (x11.destroy_window)(display, window);
                (x11.close_display)(display);
                return Err("XCreateImage failed".to_string());
            }

            let xft = XftRenderer::try_create(display, screen, pixmap, visual, colormap);

            Ok(Self {
                x11,
                display,
                window,
                pixmap,
                gc,
                image,
                wm_delete_window: wm_delete,
                canvas,
                renderer,
                layout,
                xft,
            })
        }
    }

    pub fn poll_events(&self) -> Vec<WindowEvent> {
        let mut events = Vec::new();
        unsafe {
            while (self.x11.pending)(self.display) > 0 {
                let mut ev = XEvent { raw: [0; 24] };
                (self.x11.next_event)(self.display, &mut ev);
                let ev_type = *ev.raw.as_ptr().cast::<c_int>();
                match ev_type {
                    EXPOSE => events.push(WindowEvent::Expose),
                    CLIENT_MESSAGE => {
                        let msg = &*(&ev as *const XEvent).cast::<XClientMessageEvent>();
                        if msg.data[0] as Atom == self.wm_delete_window {
                            events.push(WindowEvent::CloseRequested);
                        }
                    }
                    KEY_PRESS => {
                        let sym = (self.x11.lookup_keysym)(&mut ev, 0);
                        if sym == XK_ESCAPE {
                            events.push(WindowEvent::CloseRequested);
                        }
                    }
                    _ => {}
                }
            }
        }
        events
    }

    pub fn draw_frame(&mut self, state: &SplashState) {
        self.renderer.render(&mut self.canvas, state);
        unsafe {
            (*self.image).data = self.canvas.pixels.as_mut_ptr().cast::<c_char>();
            (self.x11.put_image)(
                self.display,
                self.pixmap,
                self.gc,
                self.image,
                0,
                0,
                0,
                0,
                self.layout.width,
                self.layout.height,
            );

            if let Some(xft) = &self.xft {
                xft.render_labels(state, &self.layout);
            } else {
                self.draw_fallback_labels(state);
            }

            (self.x11.copy_area)(
                self.display,
                self.pixmap,
                self.window,
                self.gc,
                0,
                0,
                self.layout.width,
                self.layout.height,
                0,
                0,
            );
            (self.x11.flush)(self.display);
        }
    }

    unsafe fn draw_fallback_labels(&self, state: &SplashState) {
        let draw_line = |x: i32, y: i32, color: u32, text: &str| {
            let safe = text.as_bytes();
            (self.x11.set_foreground)(self.display, self.gc, c_ulong::from(color));
            (self.x11.draw_string)(
                self.display,
                self.pixmap,
                self.gc,
                x,
                y,
                safe.as_ptr().cast::<c_char>(),
                safe.len() as c_int,
            );
        };
        let title = truncate_chars(&state.title, 28);
        draw_line(165, self.layout.title_y, COL_GOLD_BRIGHT, &title);
        if let Some(srv) = &state.server {
            let srv_line = truncate_chars(srv, 36);
            draw_line(175, self.layout.server_y, COL_PARCHMENT, &srv_line);
        }
        let msg = truncate_chars(&state.message, 46);
        draw_line(self.layout.margin_x as i32, self.layout.status_y, COL_IVORY, &msg);
        let pct = state.percent_label();
        draw_line(
            (self.layout.bar_x + self.layout.bar_w) as i32 - 32,
            self.layout.status_y,
            COL_GOLD,
            &pct,
        );
        if let Some(det) = &state.detail {
            let clipped = truncate_chars(det, 50);
            draw_line(self.layout.margin_x as i32, self.layout.detail_y, COL_MUTED, &clipped);
        }
    }
}

impl Drop for X11SplashWindow {
    fn drop(&mut self) {
        // Drop Xft renderer before freeing the X11 pixmap and closing the display.
        self.xft.take();
        unsafe {
            if !self.image.is_null() {
                // Prevent Xlib's destroy_image from calling free() on Rust-owned Vec memory.
                (*self.image).data = ptr::null_mut();
                if let Some(destroy) = (*self.image).f.destroy_image {
                    destroy(self.image);
                }
                self.image = ptr::null_mut();
            }
            (self.x11.free_pixmap)(self.display, self.pixmap);
            (self.x11.free_gc)(self.display, self.gc);
            // Explicitly unmap, destroy, and sync with the X server before closing the display
            // so the compositor immediately clears the window region without a blank frame flash.
            (self.x11.unmap_window)(self.display, self.window);
            (self.x11.destroy_window)(self.display, self.window);
            (self.x11.sync)(self.display, 0);
            (self.x11.close_display)(self.display);
        }
    }
}

unsafe fn intern(x11: &X11Api, display: *mut Display, name: &str) -> Atom {
    let cname = CString::new(name).unwrap();
    (x11.intern_atom)(display, cname.as_ptr(), 0)
}

fn primary_monitor_rect(x11: &X11Api, display: *mut Display, screen: c_int) -> (i32, i32, i32, i32) {
    if let Ok(lib) = DynLib::open("libXinerama.so.1") {
        unsafe {
            if let (Ok(is_active), Ok(query)) = (
                lib.sym::<FnXineramaIsActive>("XineramaIsActive"),
                lib.sym::<FnXineramaQueryScreens>("XineramaQueryScreens"),
            ) {
                if is_active(display) != 0 {
                    let mut count: c_int = 0;
                    let screens = query(display, &mut count);
                    if !screens.is_null() && count > 0 {
                        let first = &*screens;
                        let rect = (
                            i32::from(first.x_org),
                            i32::from(first.y_org),
                            i32::from(first.width),
                            i32::from(first.height),
                        );
                        (x11.free)(screens.cast::<c_void>());
                        return rect;
                    }
                }
            }
        }
    }

    unsafe {
        (
            0,
            0,
            (x11.display_width)(display, screen),
            (x11.display_height)(display, screen),
        )
    }
}

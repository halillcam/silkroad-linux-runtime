use std::ffi::{c_char, c_int, c_long, c_uint, c_ulong, c_void, CString};
use std::mem::{self, MaybeUninit};
use std::ptr;

use sro_core::LaunchMode;

use crate::controller::UiAction;
use crate::state::{
    layout, truncate_chars, HitTarget, LauncherState, APP_VERSION_LABEL, WIN_HEIGHT, WIN_WIDTH,
};
use crate::ui::assets::{Framebuffer, RgbaImage, SkinAssets, APP_ICON_PNG};

const RTLD_NOW: c_int = 2;
const Z_PIXMAP: c_int = 2;
const PROP_MODE_REPLACE: c_int = 0;

const EXPOSURE_MASK: c_long = 1 << 15;
const KEY_PRESS_MASK: c_long = 1 << 0;
const BUTTON_PRESS_MASK: c_long = 1 << 2;
const BUTTON_RELEASE_MASK: c_long = 1 << 3;
const POINTER_MOTION_MASK: c_long = 1 << 6;

const KEY_PRESS: c_int = 2;
const BUTTON_PRESS: c_int = 4;
const BUTTON_RELEASE: c_int = 5;
const MOTION_NOTIFY: c_int = 6;
const EXPOSE: c_int = 12;
const CLIENT_MESSAGE: c_int = 33;

const XK_ESCAPE: c_ulong = 0xff1b;
const XK_RETURN: c_ulong = 0xff0d;
const XA_CARDINAL: c_ulong = 6;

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
struct XButtonEvent {
    event_type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: Window,
    root: Window,
    subwindow: Window,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    button: c_uint,
}

#[repr(C)]
struct XMotionEvent {
    event_type: c_int,
    serial: c_ulong,
    send_event: c_int,
    display: *mut Display,
    window: Window,
    root: Window,
    subwindow: Window,
    time: c_ulong,
    x: c_int,
    y: c_int,
    x_root: c_int,
    y_root: c_int,
    state: c_uint,
    is_hint: c_char,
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
                free: lib.sym("XFree")?,
                _lib: lib,
            })
        }
    }
}

struct XftText {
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
    font_regular: *mut XftFont,
    font_bold: *mut XftFont,
    font_small: *mut XftFont,
    font_logo_sub: *mut XftFont,
    col_shadow: XftColor,
}

impl XftText {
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
        let font_regular = open_first(&[
            "Liberation Sans:pixelsize=11",
            "DejaVu Sans:pixelsize=11",
            "sans:pixelsize=11",
        ]);
        let font_bold = open_first(&[
            "Liberation Sans:bold:pixelsize=11",
            "DejaVu Sans:bold:pixelsize=11",
            "sans:bold:pixelsize=11",
        ]);
        let font_small = open_first(&[
            "Liberation Sans:pixelsize=10",
            "DejaVu Sans:pixelsize=10",
            "sans:pixelsize=10",
        ]);
        let font_logo_sub = open_first(&[
            "Liberation Serif:bold:pixelsize=10",
            "DejaVu Serif:bold:pixelsize=10",
            "serif:bold:pixelsize=10",
        ]);
        if font_regular.is_null() {
            unsafe {
                draw_destroy(draw);
            }
            return None;
        }

        let col_shadow = alloc_xft_color(color_alloc, display, visual, colormap, 0x050505, 0xE000);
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
            font_regular,
            font_bold: if font_bold.is_null() {
                font_regular
            } else {
                font_bold
            },
            font_small: if font_small.is_null() {
                font_regular
            } else {
                font_small
            },
            font_logo_sub: if font_logo_sub.is_null() {
                font_regular
            } else {
                font_logo_sub
            },
            col_shadow,
        })
    }

    fn color(&self, rgb: u32) -> XftColor {
        let alloc_fn = unsafe { self._lib.sym::<FnXftColorAllocValue>("XftColorAllocValue").ok() };
        if let Some(f) = alloc_fn {
            alloc_xft_color(f, self.display, self.visual, self.colormap, rgb, 0xFFFF)
        } else {
            XftColor {
                pixel: self.col_shadow.pixel,
                color: XRenderColor {
                    red: self.col_shadow.color.red,
                    green: self.col_shadow.color.green,
                    blue: self.col_shadow.color.blue,
                    alpha: self.col_shadow.color.alpha,
                },
            }
        }
    }

    fn width(&self, font: *mut XftFont, text: &str) -> i32 {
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

    fn draw_text(&self, font: *mut XftFont, rgb: u32, x: i32, y: i32, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut col = self.color(rgb);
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
                &col,
                font,
                x,
                y,
                text.as_ptr(),
                text.len() as c_int,
            );
            (self.color_free)(self.display, self.visual, self.colormap, &mut col);
        }
    }

    fn draw_centered(&self, font: *mut XftFont, rgb: u32, cx: i32, y: i32, text: &str) {
        let tw = self.width(font, text);
        self.draw_text(font, rgb, cx - tw / 2, y, text);
    }

    fn draw_centered_outlined(&self, font: *mut XftFont, rgb: u32, cx: i32, y: i32, text: &str) {
        let tw = self.width(font, text);
        let x = cx - tw / 2;
        let mut col = self.color(rgb);
        unsafe {
            for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1), (1, 1)] {
                (self.draw_string)(
                    self.draw,
                    &self.col_shadow,
                    font,
                    x + dx,
                    y + dy,
                    text.as_ptr(),
                    text.len() as c_int,
                );
            }
            (self.draw_string)(
                self.draw,
                &col,
                font,
                x,
                y,
                text.as_ptr(),
                text.len() as c_int,
            );
            (self.color_free)(self.display, self.visual, self.colormap, &mut col);
        }
    }

    fn render_overlay(&self, state: &LauncherState) {
        // Header left: version
        self.draw_text(
            self.font_small,
            0xE0D4B4,
            16,
            35,
            &format!("ver {APP_VERSION_LABEL}"),
        );

        // Header center: "SILKROAD" calligraphy + matching "L I N U X   R U N T I M E" subtitle
        self.draw_centered_outlined(
            self.font_logo_sub,
            0xEFE4C6,
            (WIN_WIDTH / 2) as i32,
            48,
            "L I N U X   R U N T I M E",
        );

        // Header right: clickable GitHub repository link
        let link_col = if state.hover == Some(HitTarget::RepoLink) {
            0xFFD200
        } else {
            0xF0E6CC
        };
        let sub_col = if state.hover == Some(HitTarget::RepoLink) {
            0xFFE27A
        } else {
            0xC8BFA8
        };
        let title_w = self.width(self.font_bold, "GitHub Repository");
        self.draw_text(self.font_bold, link_col, 742 - title_w, 22, "GitHub Repository");
        let repo_label = "github.com/halillcam/silkroad-linux-runtime";
        let repo_w = self.width(self.font_small, repo_label);
        self.draw_text(self.font_small, sub_col, 742 - repo_w, 36, repo_label);

        // Notice header ("Notice" title is already baked into background.dat)
        let status = truncate_chars(&state.status_bar_text(), 48);
        self.draw_text(self.font_bold, 0xFFFFFF, 428, 88, &status);
        self.draw_text(
            self.font_small,
            0xC8BFA8,
            420,
            110,
            &format!("[Info] sro-linux-runtime v{APP_VERSION_LABEL} (MIT)"),
        );
        self.draw_text(
            self.font_small,
            0xC8BFA8,
            420,
            125,
            "[Info] KGuardEDGE & MaxiGuard Supported",
        );

        // Divisions box list
        if state.has_many_divisions() {
            for (i, (name, path, role)) in state.division_entries().into_iter().enumerate().take(4) {
                let y = layout::DIVISIONS_LIST.y + i as i32 * layout::DIVISION_ROW_H + 15;
                let selected = state.selected_exe.as_ref() == Some(&path);
                let label = format!("{} [{}]", truncate_chars(&name, 22), role.as_str());
                let col = if selected {
                    0xFFD200
                } else if state.hover == Some(HitTarget::DivisionRow(i)) {
                    0xFFFFFF
                } else {
                    0xD8D0C0
                };
                self.draw_text(
                    if selected { self.font_bold } else { self.font_regular },
                    col,
                    layout::DIVISIONS_LIST.x + 22,
                    y,
                    &label,
                );
            }
        }

        // Notice article OR Options panel (expanded to full right column without Language section)
        if state.viewing_options {
            self.render_options_text(state);
        } else {
            let lines = state.notice_lines();
            for (idx, line) in lines.iter().skip(state.notice_scroll).take(15).enumerate() {
                let y = layout::NOTICE_ARTICLE.y + 16 + idx as i32 * 16;
                let font = if line.bold {
                    self.font_bold
                } else {
                    self.font_regular
                };
                let clipped = truncate_chars(&line.text, 44);
                self.draw_text(font, line.color, layout::NOTICE_ARTICLE.x + 8, y, &clipped);
            }
        }

        // Simplified bottom bar: Select .EXE button + Selected Server display box
        let select_col = if state.hover == Some(HitTarget::SelectExeBtn) {
            0xFFD200
        } else {
            0xF0E6CC
        };
        self.draw_text(
            self.font_bold,
            select_col,
            layout::BTN_SELECT_EXE.x + 32,
            layout::BTN_SELECT_EXE.y + 16,
            "Select .exe",
        );

        let exe_box_cx = layout::SELECTED_EXE_BOX.x + layout::SELECTED_EXE_BOX.w as i32 / 2;
        let exe_text = truncate_chars(&state.exe_slot_label(), 19);
        let exe_col = if state.selected_exe.is_some() {
            0xFFD200
        } else {
            0xA89C84
        };
        self.draw_centered(
            self.font_bold,
            exe_col,
            exe_box_cx,
            layout::SELECTED_EXE_BOX.y + 16,
            &exe_text,
        );

        // Bottom Updating / Footer bar
        if state.is_updating {
            let pct_str = format!("{}%", state.progress_pct);
            self.draw_centered(
                self.font_small,
                0xFFFFFF,
                (WIN_WIDTH / 2) as i32,
                layout::BAR_TOP_Y + 9,
                &pct_str,
            );
            let msg = truncate_chars(&state.progress_msg, 88);
            self.draw_centered(
                self.font_small,
                0xFFFFFF,
                (WIN_WIDTH / 2) as i32,
                layout::BAR_BOT_Y + 9,
                &msg,
            );
        } else {
            self.draw_centered(
                self.font_small,
                0x8C7E66,
                (WIN_WIDTH / 2) as i32,
                458,
                "SILKROAD LINUX RUNTIME (ALPHA) - DEVELOPERNATANZ - MIT LICENSE",
            );
        }
    }

    fn render_options_text(&self, state: &LauncherState) {
        self.draw_text(self.font_small, 0xFAE9B6, 430, 191, "Resolution");
        self.draw_text(
            self.font_small,
            0xFFD200,
            layout::OPT_RES_BOX.x + 6,
            layout::OPT_RES_BOX.y + 14,
            &state.config.resolution,
        );

        self.draw_text(self.font_small, 0xFAE9B6, 588, 191, "Wine Runner");
        self.draw_text(
            self.font_small,
            0xFFD200,
            layout::OPT_RUNNER_BOX.x + 6,
            layout::OPT_RUNNER_BOX.y + 14,
            &truncate_chars(&state.config.runner, 15),
        );

        self.draw_text(self.font_small, 0xFAE9B6, 430, 239, "Launch Mode");
        let mode_str = match state.config.launch_mode {
            LaunchMode::Launcher => "Native (Default)",
            LaunchMode::DirectClient => "Inject (Bypass)",
        };
        self.draw_text(
            self.font_small,
            0xFFD200,
            layout::OPT_MODE_BOX.x + 6,
            layout::OPT_MODE_BOX.y + 14,
            mode_str,
        );

        self.draw_text(self.font_small, 0xFAE9B6, 588, 239, "TR-Q ı/I Fix");
        self.draw_text(
            self.font_small,
            0xFFD200,
            layout::OPT_KBD_BOX.x + 6,
            layout::OPT_KBD_BOX.y + 14,
            &truncate_chars(state.config.tr_keyboard_mode.label(), 15),
        );

        self.draw_text(
            self.font_small,
            0xEAE3D2,
            layout::OPT_DXVK_CHECK.x + 26,
            layout::OPT_DXVK_CHECK.y + 14,
            if state.config.dxvk_enabled {
                "DXVK Vulkan Enabled (GPL)"
            } else {
                "WineD3D Fallback"
            },
        );
    }
}

impl Drop for XftText {
    fn drop(&mut self) {
        unsafe {
            (self.color_free)(self.display, self.visual, self.colormap, &mut self.col_shadow);
            if self.font_bold != self.font_regular {
                (self.font_close)(self.display, self.font_bold);
            }
            if self.font_small != self.font_regular {
                (self.font_close)(self.display, self.font_small);
            }
            if self.font_logo_sub != self.font_regular {
                (self.font_close)(self.display, self.font_logo_sub);
            }
            (self.font_close)(self.display, self.font_regular);
            (self.draw_destroy)(self.draw);
        }
    }
}

fn alloc_xft_color(
    color_alloc: FnXftColorAllocValue,
    display: *mut Display,
    visual: *mut Visual,
    colormap: Colormap,
    rgb: u32,
    alpha: u16,
) -> XftColor {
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
}

pub enum X11Event {
    Expose,
    NeedsRedraw,
    Action(UiAction),
}

/// Borderless, draggable, 1:1 `758x473` Silkroad Launcher X11 view window.
pub struct X11LauncherWindow {
    x11: X11Api,
    display: *mut Display,
    window: Window,
    pixmap: Pixmap,
    gc: Gc,
    image: *mut XImage,
    wm_delete_window: Atom,
    fb: Framebuffer,
    assets: SkinAssets,
    xft: Option<XftText>,
    dragging: bool,
    drag_start_root: (i32, i32),
    drag_start_win: (i32, i32),
    win_pos: (i32, i32),
}

impl X11LauncherWindow {
    pub fn open() -> Result<Self, String> {
        if std::env::var_os("DISPLAY").is_none_or(|v| v.is_empty()) {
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

        let (mx, my, mw, mh) = primary_monitor_rect(&x11, display, screen);
        let pos_x = mx + (mw - WIN_WIDTH as i32) / 2;
        let pos_y = my + (mh - WIN_HEIGHT as i32) / 2;

        let window = unsafe {
            (x11.create_simple_window)(
                display,
                root,
                pos_x,
                pos_y,
                WIN_WIDTH,
                WIN_HEIGHT,
                0,
                0,
                0x0C0906,
            )
        };

        unsafe {
            let title = CString::new("Silkroad Linux Runtime").unwrap();
            (x11.store_name)(display, window, title.as_ptr());

            // Set _NET_WM_ICON (64x64 ARGB) so taskbar and Alt-Tab show the Silkroad Linux Runtime icon.
            if let Ok(icon) = RgbaImage::decode_png(APP_ICON_PNG) {
                let net_wm_icon = intern(&x11, display, "_NET_WM_ICON");
                let icon_data = build_net_wm_icon_64(&icon);
                (x11.change_property)(
                    display,
                    window,
                    net_wm_icon,
                    XA_CARDINAL,
                    32,
                    PROP_MODE_REPLACE,
                    icon_data.as_ptr().cast::<u8>(),
                    icon_data.len() as c_int,
                );
            }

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

            let size_hints = (x11.alloc_size_hints)();
            if !size_hints.is_null() {
                (*size_hints).flags = US_POSITION | P_POSITION | P_SIZE | P_MIN_SIZE | P_MAX_SIZE;
                (*size_hints).x = pos_x;
                (*size_hints).y = pos_y;
                (*size_hints).width = WIN_WIDTH as c_int;
                (*size_hints).height = WIN_HEIGHT as c_int;
                (*size_hints).min_width = WIN_WIDTH as c_int;
                (*size_hints).min_height = WIN_HEIGHT as c_int;
                (*size_hints).max_width = WIN_WIDTH as c_int;
                (*size_hints).max_height = WIN_HEIGHT as c_int;
                (x11.set_wm_normal_hints)(display, window, size_hints);
                (x11.free)(size_hints.cast::<c_void>());
            }

            let mut wm_delete = intern(&x11, display, "WM_DELETE_WINDOW");
            (x11.set_wm_protocols)(display, window, &mut wm_delete, 1);
            (x11.select_input)(
                display,
                window,
                EXPOSURE_MASK
                    | KEY_PRESS_MASK
                    | BUTTON_PRESS_MASK
                    | BUTTON_RELEASE_MASK
                    | POINTER_MOTION_MASK,
            );
            (x11.map_raised)(display, window);
            (x11.move_window)(display, window, pos_x, pos_y);
            (x11.flush)(display);

            let gc = (x11.create_gc)(display, window, 0, ptr::null_mut());
            let pixmap = (x11.create_pixmap)(display, window, WIN_WIDTH, WIN_HEIGHT, depth as c_uint);
            let mut fb = Framebuffer::new(WIN_WIDTH, WIN_HEIGHT);
            let assets = SkinAssets::load();
            let image = (x11.create_image)(
                display,
                visual,
                depth as c_uint,
                Z_PIXMAP,
                0,
                fb.pixels.as_mut_ptr().cast::<c_char>(),
                WIN_WIDTH,
                WIN_HEIGHT,
                32,
                (WIN_WIDTH * 4) as c_int,
            );
            if image.is_null() {
                (x11.free_pixmap)(display, pixmap);
                (x11.free_gc)(display, gc);
                (x11.destroy_window)(display, window);
                (x11.close_display)(display);
                return Err("XCreateImage failed".to_string());
            }

            let xft = XftText::try_create(display, screen, pixmap, visual, colormap);
            Ok(Self {
                x11,
                display,
                window,
                pixmap,
                gc,
                image,
                wm_delete_window: wm_delete,
                fb,
                assets,
                xft,
                dragging: false,
                drag_start_root: (0, 0),
                drag_start_win: (pos_x, pos_y),
                win_pos: (pos_x, pos_y),
            })
        }
    }

    pub fn poll_events(&mut self, state: &mut LauncherState) -> Vec<X11Event> {
        let mut out = Vec::new();
        unsafe {
            while (self.x11.pending)(self.display) > 0 {
                let mut ev = XEvent { raw: [0; 24] };
                (self.x11.next_event)(self.display, &mut ev);
                let ev_type = *ev.raw.as_ptr().cast::<c_int>();
                match ev_type {
                    EXPOSE => out.push(X11Event::Expose),
                    CLIENT_MESSAGE => {
                        let msg = &*(&ev as *const XEvent).cast::<XClientMessageEvent>();
                        if msg.data[0] as Atom == self.wm_delete_window {
                            out.push(X11Event::Action(UiAction::CloseRequested));
                        }
                    }
                    KEY_PRESS => {
                        let sym = (self.x11.lookup_keysym)(&mut ev, 0);
                        if sym == XK_ESCAPE {
                            if state.viewing_options {
                                out.push(X11Event::Action(UiAction::Click(HitTarget::OptionBtn)));
                            } else {
                                out.push(X11Event::Action(UiAction::CloseRequested));
                            }
                        } else if sym == XK_RETURN {
                            out.push(X11Event::Action(UiAction::KeyEnter));
                        }
                    }
                    MOTION_NOTIFY => {
                        let m = &*(&ev as *const XEvent).cast::<XMotionEvent>();
                        if self.dragging {
                            let nx = self.drag_start_win.0 + (m.x_root - self.drag_start_root.0);
                            let ny = self.drag_start_win.1 + (m.y_root - self.drag_start_root.1);
                            self.win_pos = (nx, ny);
                            (self.x11.move_window)(self.display, self.window, nx, ny);
                            (self.x11.flush)(self.display);
                        } else {
                            let next_hover = state.hit_test(m.x, m.y);
                            if next_hover != state.hover {
                                state.hover = next_hover;
                                out.push(X11Event::NeedsRedraw);
                            }
                        }
                    }
                    BUTTON_PRESS => {
                        let b = &*(&ev as *const XEvent).cast::<XButtonEvent>();
                        if b.button == 4 {
                            out.push(X11Event::Action(UiAction::ScrollNotice(-2)));
                            continue;
                        }
                        if b.button == 5 {
                            out.push(X11Event::Action(UiAction::ScrollNotice(2)));
                            continue;
                        }
                        if b.button == 1 {
                            let hit = state.hit_test(b.x, b.y);
                            if hit == Some(HitTarget::HeaderDrag) {
                                self.dragging = true;
                                self.drag_start_root = (b.x_root, b.y_root);
                                self.drag_start_win = self.win_pos;
                            } else {
                                state.pressed = hit;
                                out.push(X11Event::NeedsRedraw);
                            }
                        }
                    }
                    BUTTON_RELEASE => {
                        let b = &*(&ev as *const XEvent).cast::<XButtonEvent>();
                        if b.button == 1 {
                            if self.dragging {
                                self.dragging = false;
                            } else {
                                let down = state.pressed.take();
                                let up = state.hit_test(b.x, b.y);
                                if down.is_some() && down == up {
                                    if let Some(target) = up {
                                        out.push(X11Event::Action(UiAction::Click(target)));
                                    }
                                }
                                out.push(X11Event::NeedsRedraw);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        out
    }

    pub fn draw_frame(&mut self, state: &LauncherState) {
        composite_frame(&mut self.fb, &self.assets, state);
        unsafe {
            (*self.image).data = self.fb.pixels.as_mut_ptr().cast::<c_char>();
            (self.x11.put_image)(
                self.display,
                self.pixmap,
                self.gc,
                self.image,
                0,
                0,
                0,
                0,
                WIN_WIDTH,
                WIN_HEIGHT,
            );
            if let Some(xft) = &self.xft {
                xft.render_overlay(state);
            }
            (self.x11.copy_area)(
                self.display,
                self.pixmap,
                self.window,
                self.gc,
                0,
                0,
                WIN_WIDTH,
                WIN_HEIGHT,
                0,
                0,
            );
            (self.x11.flush)(self.display);
        }
    }
}

/// Pure software compositor rendering all original Silkroad Launcher PNG layers into `fb`.
pub fn composite_frame(fb: &mut Framebuffer, assets: &SkinAssets, state: &LauncherState) {
    // 1. Original 758x473 background skin
    fb.blit(&assets.background, 0, 0);

    // 1b. Seamlessly erase baked "O N L I N E" under "SILKROAD" using matching header-border rows.
    fb.blit_region(&assets.background, 230, 40, 110, 10, 326, 40);

    // 2. Top-right home icon beside "GitHub Repository"
    let home = if state.hover == Some(HitTarget::RepoLink) {
        &assets.home_icon_hover
    } else {
        &assets.home_icon
    };
    fb.blit(home, 616, 12);

    // 3. Green / red status bar inside Notice panel
    let bar_rgb = if state.last_error.is_some() {
        0x8A1F1F
    } else {
        0x1D7A2A
    };
    fb.fill_rect_alpha(
        layout::NOTICE_STATUS_BAR.x,
        layout::NOTICE_STATUS_BAR.y,
        layout::NOTICE_STATUS_BAR.w,
        layout::NOTICE_STATUS_BAR.h,
        bar_rgb,
        220,
    );
    fb.draw_rect_outline(
        layout::NOTICE_STATUS_BAR.x,
        layout::NOTICE_STATUS_BAR.y,
        layout::NOTICE_STATUS_BAR.w,
        layout::NOTICE_STATUS_BAR.h,
        0x59D168,
        180,
    );
    fb.blit(
        &assets.notice_selected,
        layout::NOTICE_STATUS_BAR.x + 4,
        layout::NOTICE_STATUS_BAR.y + 3,
    );

    // 4. Notice article backdrop or Options controls
    fb.fill_rect_alpha(
        layout::NOTICE_ARTICLE.x,
        layout::NOTICE_ARTICLE.y,
        layout::NOTICE_ARTICLE.w,
        layout::NOTICE_ARTICLE.h,
        0x070504,
        190,
    );
    fb.draw_rect_outline(
        layout::NOTICE_ARTICLE.x,
        layout::NOTICE_ARTICLE.y,
        layout::NOTICE_ARTICLE.w,
        layout::NOTICE_ARTICLE.h,
        0x6B5A3A,
        160,
    );

    if state.viewing_options {
        fb.blit(&assets.settings_top, 417, 144);
        for box_rect in [
            layout::OPT_RES_BOX,
            layout::OPT_RUNNER_BOX,
            layout::OPT_MODE_BOX,
            layout::OPT_KBD_BOX,
        ] {
            fb.blit_region(
                &assets.settings_combo_bg,
                0,
                0,
                box_rect.w,
                box_rect.h,
                box_rect.x,
                box_rect.y,
            );
            let arrow = assets.settings_combo_arrow.pick(false, false);
            fb.blit(arrow, box_rect.x + box_rect.w as i32 - 20, box_rect.y);
        }
        let chk = if state.config.dxvk_enabled {
            &assets.settings_checkbox_checked
        } else {
            &assets.settings_checkbox
        };
        fb.blit(chk, layout::OPT_DXVK_CHECK.x, layout::OPT_DXVK_CHECK.y);
        let save = assets.settings_save.pick(
            state.hover == Some(HitTarget::OptSave),
            state.pressed == Some(HitTarget::OptSave),
        );
        fb.blit(save, layout::OPT_SAVE.x, layout::OPT_SAVE.y);
    } else {
        fb.fill_rect_alpha(
            layout::SCROLL_TRACK.x,
            layout::SCROLL_TRACK.y,
            layout::SCROLL_TRACK.w,
            layout::SCROLL_TRACK.h,
            0x0E0B08,
            235,
        );
        fb.blit_region(
            &assets.scroll_bg,
            0,
            0,
            18,
            194,
            layout::SCROLL_TRACK.x,
            layout::SCROLL_TRACK.y,
        );
        fb.blit_region(
            &assets.scroll_bg,
            0,
            40,
            18,
            62,
            layout::SCROLL_TRACK.x,
            layout::SCROLL_TRACK.y + 194,
        );
        let up = assets.scroll_up.pick(
            state.hover == Some(HitTarget::ScrollUp),
            state.pressed == Some(HitTarget::ScrollUp),
        );
        let down = assets.scroll_down.pick(
            state.hover == Some(HitTarget::ScrollDown),
            state.pressed == Some(HitTarget::ScrollDown),
        );
        fb.blit(up, layout::SCROLL_UP.x, layout::SCROLL_UP.y);
        fb.blit(down, layout::SCROLL_DOWN.x, layout::SCROLL_DOWN.y);

        let max_s = state.max_notice_scroll();
        let track_span = 204i32;
        let thumb_y = if max_s == 0 {
            156
        } else {
            156 + ((state.notice_scroll as i32 * track_span) / max_s as i32)
        };
        fb.blit(&assets.scroll_thumb, 732, thumb_y);
    }

    // 5. Left Divisions selector when folder has multiple executables
    if state.has_many_divisions() {
        fb.blit(&assets.divisions_bg, layout::DIVISIONS_BOX.x, layout::DIVISIONS_BOX.y);
        fb.fill_rect_alpha(
            layout::DIVISIONS_LIST.x,
            layout::DIVISIONS_LIST.y,
            layout::DIVISIONS_LIST.w,
            layout::DIVISIONS_LIST.h,
            0x000000,
            192,
        );
        for (i, (_, path, _)) in state.division_entries().into_iter().enumerate().take(4) {
            if state.selected_exe.as_ref() == Some(&path) {
                let ry = layout::DIVISIONS_LIST.y + i as i32 * layout::DIVISION_ROW_H;
                fb.fill_rect_alpha(layout::DIVISIONS_LIST.x + 2, ry + 1, 266, 20, 0x3B2E16, 180);
                fb.blit(&assets.divisions_selected, layout::DIVISIONS_LIST.x + 4, ry + 3);
            }
        }
    }

    // 6. Simplified Bottom Bar: Option | Select .EXE | [Selected Server] | Exit | Start
    fb.blit(
        assets.option_btn.pick(
            state.hover == Some(HitTarget::OptionBtn),
            state.pressed == Some(HitTarget::OptionBtn),
        ),
        layout::BTN_OPTION.x,
        layout::BTN_OPTION.y,
    );

    let select_sprite = assets.select_exe_btn.pick(
        state.hover == Some(HitTarget::SelectExeBtn),
        state.pressed == Some(HitTarget::SelectExeBtn),
    );
    fb.blit(select_sprite, layout::BTN_SELECT_EXE.x, layout::BTN_SELECT_EXE.y);
    fb.patch_textured_span(
        select_sprite,
        layout::BTN_SELECT_EXE.x,
        layout::BTN_SELECT_EXE.y,
        92,
        26,
        96,
    );

    // Selected .exe recessed bronze display box
    fb.fill_rect_alpha(
        layout::SELECTED_EXE_BOX.x,
        layout::SELECTED_EXE_BOX.y,
        layout::SELECTED_EXE_BOX.w,
        layout::SELECTED_EXE_BOX.h,
        0x140F0A,
        235,
    );
    let box_border = if state.hover == Some(HitTarget::SelectedExeBox) {
        0xFFD200
    } else {
        0x8A7348
    };
    fb.draw_rect_outline(
        layout::SELECTED_EXE_BOX.x,
        layout::SELECTED_EXE_BOX.y,
        layout::SELECTED_EXE_BOX.w,
        layout::SELECTED_EXE_BOX.h,
        box_border,
        220,
    );

    fb.blit(
        assets.exit_btn.pick(
            state.hover == Some(HitTarget::ExitBtn),
            state.pressed == Some(HitTarget::ExitBtn),
        ),
        layout::BTN_EXIT.x,
        layout::BTN_EXIT.y,
    );
    if state.is_updating {
        fb.blit(&assets.start_updating, layout::BTN_START.x, layout::BTN_START.y);
    } else {
        fb.blit(
            assets.start_btn.pick(
                state.hover == Some(HitTarget::StartBtn),
                state.pressed == Some(HitTarget::StartBtn),
            ),
            layout::BTN_START.x,
            layout::BTN_START.y,
        );
    }

    // 8. Bottom 40px Purple Dual-Row Patch Loading Bar
    if state.is_updating {
        fb.blit_region(&assets.updating_bg, 0, 0, WIN_WIDTH, 40, 0, layout::UPDATE_BAR_AREA.y);
        fb.fill_rect_alpha(
            layout::BAR_TOP_X,
            layout::BAR_TOP_Y,
            layout::BAR_W,
            layout::BAR_H,
            0x000000,
            140,
        );
        fb.fill_rect_alpha(
            layout::BAR_BOT_X,
            layout::BAR_BOT_Y,
            layout::BAR_W,
            layout::BAR_H,
            0x000000,
            140,
        );
        let fill_w = (layout::BAR_W * u32::from(state.progress_pct.min(100))) / 100;
        if fill_w > 0 {
            fb.blit_scaled_bar(
                &assets.updating_bar,
                layout::BAR_TOP_X,
                layout::BAR_TOP_Y,
                fill_w,
                layout::BAR_H,
            );
            fb.blit_scaled_bar(
                &assets.updating_bar,
                layout::BAR_BOT_X,
                layout::BAR_BOT_Y,
                fill_w,
                layout::BAR_H,
            );
        }
    } else {
        fb.fill_rect_alpha(0, layout::UPDATE_BAR_AREA.y, WIN_WIDTH, 40, 0x070605, 255);
        fb.fill_rect_alpha(8, 444, WIN_WIDTH - 16, 1, 0x3D3220, 180);
        fb.fill_rect_alpha(8, 466, WIN_WIDTH - 16, 1, 0x3D3220, 180);
    }
}

impl Drop for X11LauncherWindow {
    fn drop(&mut self) {
        self.xft.take();
        unsafe {
            if !self.image.is_null() {
                (*self.image).data = ptr::null_mut();
                if let Some(destroy) = (*self.image).f.destroy_image {
                    destroy(self.image);
                }
                self.image = ptr::null_mut();
            }
            (self.x11.free_pixmap)(self.display, self.pixmap);
            (self.x11.free_gc)(self.display, self.gc);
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

fn build_net_wm_icon_64(img: &RgbaImage) -> Vec<c_ulong> {
    let size = 64u32;
    let mut out = Vec::with_capacity((2 + size * size) as usize);
    out.push(c_ulong::from(size));
    out.push(c_ulong::from(size));
    for y in 0..size {
        let sy = (y * img.height) / size;
        for x in 0..size {
            let sx = (x * img.width) / size;
            let idx = ((sy * img.width + sx) * 4) as usize;
            let r = u32::from(img.data[idx]);
            let g = u32::from(img.data[idx + 1]);
            let b = u32::from(img.data[idx + 2]);
            let a = u32::from(img.data[idx + 3]);
            out.push(c_ulong::from((a << 24) | (r << 16) | (g << 8) | b));
        }
    }
    out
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

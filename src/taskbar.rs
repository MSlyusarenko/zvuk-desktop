use tao::event_loop::EventLoopProxy;
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, TaskbarList,
    THBF_ENABLED, THB_FLAGS, THB_ICON, THB_TOOLTIP, THUMBBUTTON,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, DestroyIcon, RegisterWindowMessageW, HICON, ICONINFO, WM_COMMAND,
    WM_NCDESTROY,
};

use crate::app::AppEvent;

const SUBCLASS_ID: usize = 0x5A56_554B; // "ZVUK"
const THBN_CLICKED: u32 = 0x1800;

const BTN_ID_PREV: u32 = 1001;
const BTN_ID_PLAY_PAUSE: u32 = 1002;
const BTN_ID_NEXT: u32 = 1003;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThumbAction {
    Prev,
    PlayPause,
    Next,
}

struct SubclassData {
    taskbar_created_msg: u32,
    proxy: EventLoopProxy<AppEvent>,
}

pub struct TaskbarControls {
    hwnd: HWND,
    taskbar: Option<ITaskbarList3>,
    icon_prev: HICON,
    icon_play: HICON,
    icon_pause: HICON,
    icon_next: HICON,
    buttons_added: bool,
    is_playing: bool,
}

impl Drop for TaskbarControls {
    fn drop(&mut self) {
        unsafe {
            for ic in [self.icon_prev, self.icon_play, self.icon_pause, self.icon_next] {
                if !ic.is_invalid() {
                    let _ = DestroyIcon(ic);
                }
            }
        }
    }
}

impl TaskbarControls {
    pub fn install(hwnd_raw: isize, proxy: EventLoopProxy<AppEvent>) -> Option<Self> {
        if hwnd_raw == 0 {
            return None;
        }
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);

        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarButtonCreated"));

            let data = Box::new(SubclassData {
                taskbar_created_msg,
                proxy,
            });
            let data_ptr = Box::into_raw(data);
            if !SetWindowSubclass(hwnd, Some(taskbar_subclass_proc), SUBCLASS_ID, data_ptr as usize)
                .as_bool()
            {
                let _ = Box::from_raw(data_ptr);
                return None;
            }

            let taskbar: Option<ITaskbarList3> =
                CoCreateInstance(&TaskbarList, None, CLSCTX_INPROC_SERVER).ok();
            if let Some(ref tb) = taskbar {
                let _ = tb.HrInit();
            }

            Some(Self {
                hwnd,
                taskbar,
                icon_prev: create_glyph_hicon(GlyphKind::Prev),
                icon_play: create_glyph_hicon(GlyphKind::Play),
                icon_pause: create_glyph_hicon(GlyphKind::Pause),
                icon_next: create_glyph_hicon(GlyphKind::Next),
                buttons_added: false,
                is_playing: false,
            })
        }
    }

    pub fn ensure_buttons_added(&mut self) {
        let Some(ref tb) = self.taskbar else {
            return;
        };
        let buttons = self.build_thumb_buttons();
        unsafe {
            if !self.buttons_added {
                if tb.ThumbBarAddButtons(self.hwnd, &buttons).is_ok() {
                    self.buttons_added = true;
                }
            } else {
                let _ = tb.ThumbBarUpdateButtons(self.hwnd, &buttons);
            }
        }
    }

    pub fn on_taskbar_recreated(&mut self) {
        self.buttons_added = false;
        self.ensure_buttons_added();
    }

    pub fn set_playing(&mut self, playing: bool) {
        if self.is_playing == playing && self.buttons_added {
            return;
        }
        self.is_playing = playing;
        if self.buttons_added {
            if let Some(ref tb) = self.taskbar {
                let buttons = self.build_thumb_buttons();
                unsafe {
                    let _ = tb.ThumbBarUpdateButtons(self.hwnd, &buttons);
                }
            }
        } else {
            self.ensure_buttons_added();
        }
    }

    fn build_thumb_buttons(&self) -> [THUMBBUTTON; 3] {
        let mask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
        let play_tip = if self.is_playing {
            "Пауза"
        } else {
            "Воспроизвести"
        };
        let play_icon = if self.is_playing {
            self.icon_pause
        } else {
            self.icon_play
        };

        [
            make_thumb_button(BTN_ID_PREV, self.icon_prev, "Предыдущий трек", mask),
            make_thumb_button(BTN_ID_PLAY_PAUSE, play_icon, play_tip, mask),
            make_thumb_button(BTN_ID_NEXT, self.icon_next, "Следующий трек", mask),
        ]
    }
}

fn make_thumb_button(
    id: u32,
    icon: HICON,
    tooltip: &str,
    dw_mask: windows::Win32::UI::Shell::THUMBBUTTONMASK,
) -> THUMBBUTTON {
    let mut sz_tip = [0u16; 260];
    for (dst, src) in sz_tip.iter_mut().take(259).zip(tooltip.encode_utf16()) {
        *dst = src;
    }
    THUMBBUTTON {
        dwMask: dw_mask,
        iId: id,
        iBitmap: 0,
        hIcon: icon,
        szTip: sz_tip,
        dwFlags: THBF_ENABLED,
    }
}

unsafe extern "system" fn taskbar_subclass_proc(
    hwnd: HWND,
    umsg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _uidsubclass: usize,
    dwrefdata: usize,
) -> LRESULT {
    if dwrefdata != 0 {
        let data = &*(dwrefdata as *const SubclassData);

        if data.taskbar_created_msg != 0 && umsg == data.taskbar_created_msg {
            let _ = data.proxy.send_event(AppEvent::TaskbarCreated);
        } else if umsg == WM_COMMAND {
            let notif = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let id = (wparam.0 & 0xFFFF) as u32;
            if notif == THBN_CLICKED {
                let action = match id {
                    BTN_ID_PREV => Some(ThumbAction::Prev),
                    BTN_ID_PLAY_PAUSE => Some(ThumbAction::PlayPause),
                    BTN_ID_NEXT => Some(ThumbAction::Next),
                    _ => None,
                };
                if let Some(act) = action {
                    let _ = data.proxy.send_event(AppEvent::ThumbBarClicked(act));
                    return LRESULT(0);
                }
            }
        } else if umsg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(taskbar_subclass_proc), SUBCLASS_ID);
            let _ = Box::from_raw(dwrefdata as *mut SubclassData);
            return DefSubclassProc(hwnd, umsg, wparam, lparam);
        }
    }
    DefSubclassProc(hwnd, umsg, wparam, lparam)
}

#[derive(Clone, Copy)]
enum GlyphKind {
    Prev,
    Play,
    Pause,
    Next,
}

/// Renders a crisp 24x24 32-bit ARGB white media control icon in memory.
fn create_glyph_hicon(kind: GlyphKind) -> HICON {
    const SIZE: i32 = 24;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -SIZE, // Top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    unsafe {
        let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(hbm_color) =
            CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
        else {
            return HICON::default();
        };

        if !bits_ptr.is_null() {
            let pixels = std::slice::from_raw_parts_mut(bits_ptr as *mut u32, (SIZE * SIZE) as usize);
            pixels.fill(0x0000_0000);
            draw_glyph_pixels(pixels, SIZE, kind);
        }

        let mask_bytes = [0u8; ((SIZE * SIZE) / 8) as usize];
        let hbm_mask = CreateBitmap(
            SIZE,
            SIZE,
            1,
            1,
            Some(mask_bytes.as_ptr() as *const core::ffi::c_void),
        );

        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };

        let hicon = CreateIconIndirect(&icon_info).unwrap_or_default();
        let _ = DeleteObject(HGDIOBJ(hbm_color.0));
        if !hbm_mask.is_invalid() {
            let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
        }
        hicon
    }
}

fn draw_glyph_pixels(pixels: &mut [u32], size: i32, kind: GlyphKind) {
    // 4x supersampled coverage for clean anti-aliased edges
    for y in 0..size {
        for x in 0..size {
            let mut hits = 0u32;
            for sy in 0..4 {
                for sx in 0..4 {
                    let fx = (x as f32 + (sx as f32 + 0.5) * 0.25) / size as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) * 0.25) / size as f32;
                    if hit_test_glyph(fx, fy, kind) {
                        hits += 1;
                    }
                }
            }
            if hits > 0 {
                let alpha = ((hits * 255) / 16) as u32;
                // Premultiplied BGRA pure white (`R=G=B=alpha`)
                pixels[(y * size + x) as usize] =
                    (alpha << 24) | (alpha << 16) | (alpha << 8) | alpha;
            }
        }
    }
}

fn hit_test_glyph(x: f32, y: f32, kind: GlyphKind) -> bool {
    match kind {
        GlyphKind::Play => {
            // Right-pointing triangle (0.30..0.78, 0.22..0.78)
            if x < 0.30 || x > 0.78 {
                return false;
            }
            let t = (x - 0.30) / (0.78 - 0.30);
            let half_h = 0.28 * (1.0 - t);
            (y - 0.50).abs() <= half_h
        }
        GlyphKind::Pause => {
            // Two vertical rounded bars
            let in_y = (0.23..=0.77).contains(&y);
            let left_bar = (0.27..=0.43).contains(&x);
            let right_bar = (0.57..=0.73).contains(&x);
            in_y && (left_bar || right_bar)
        }
        GlyphKind::Next => {
            // Triangle (0.22..0.64) + vertical bar (0.68..0.78)
            let bar = (0.67..=0.78).contains(&x) && (0.24..=0.76).contains(&y);
            if bar {
                return true;
            }
            if (0.22..=0.64).contains(&x) {
                let t = (x - 0.22) / (0.64 - 0.22);
                let half_h = 0.26 * (1.0 - t);
                return (y - 0.50).abs() <= half_h;
            }
            false
        }
        GlyphKind::Prev => {
            hit_test_glyph(1.0 - x, y, GlyphKind::Next)
        }
    }
}

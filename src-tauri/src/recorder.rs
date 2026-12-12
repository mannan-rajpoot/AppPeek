// ─────────────────────────────────────────────────────────────────────────────────────────────
//  AppPeek native recording engine (Windows).
//
//  Pipeline (the browser is only used to draw the app; nothing is recorded through JavaScript):
//
//    capture thread  : Windows Graphics Capture of this window  →  GPU crop of the phone  →  mailbox
//    pacer thread    : fixed 60 Hz clock  →  composites the phone onto the showcase canvas
//                      (white background + soft shadow + rounded corners, built once by the UI)
//    encoder thread  : bounded queue  →  BGRA→NV12 (BT.709)  →  Media Foundation H.264  →  MP4
//
//  • The capture thread never waits for the encoder. The newest captured frame wins the mailbox.
//  • The encoder is fed from a bounded queue. If it cannot keep up, frames are DROPPED and COUNTED,
//    never silently duplicated. A screen that did not change is re-sent on the next tick (that is what a
//    constant-frame-rate file needs) and is counted separately as "held", not as captured.
//  • Hardware H.264 (Intel Quick Sync, NVENC, AMD VCN) is requested first, software is the fallback.
//  • After saving, the MP4 is re-opened and inspected (resolution, frames, duration, bitrate, profile).
// ─────────────────────────────────────────────────────────────────────────────────────────────

use serde::Serialize;

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Probe {
    pub available: bool,
    pub hardware: bool,
    pub encoders: Vec<String>,
    pub reason: String,
}

// What AppPeek knows about the hardware (Intel Quick Sync, NVENC, AMD) H.264 encoder on this PC.
// status: "available" (verified by a real test encode) | "registered-unavailable" (listed by Windows but cannot be started)
//       | "not-detected" (none listed) | "verification-failed" (started, but the test encode failed) | "not-checked"
#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct HwReport {
    pub status: String,
    pub detail: String,
    pub encoder: String,
    pub clsid: String,
    pub dll_registered: String,
    pub dll_actual: String,
    pub method: String, // "windows" (normal registration) or "driver-folder" (registration outdated; loaded from the driver's own folder)
    pub needs_d3d: bool,
    pub intel: bool,
    pub registered: Vec<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct PrepareInfo {
    pub encoder: String,
    pub hardware: bool,
    pub cursor_excluded: bool,
    pub path: String,
    pub queue: usize,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct BenchResult {
    pub ok: bool,
    pub fps: f64,
    pub hardware: bool,
    pub encoder: String,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub running: bool,
    pub elapsed: f64,
    pub delivered_fps: f64,
    pub capture_fps: f64,
    pub encoder_busy: f64,
    pub cpu: f64,
    pub ram_free_mb: u64,
    pub queue: usize,
    pub dropped: u64,
    pub warn: Option<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Inspect {
    pub container: String,
    pub codec: String,
    pub profile: String,
    pub level: String,
    pub width: u32,
    pub height: u32,
    pub frames: u64,
    pub duration: f64,
    pub avg_fps: f64,
    pub bitrate: u64,
    pub file_bytes: u64,
    pub faststart: bool,
    pub by: String,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub path: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub fps_target: u32,
    pub duration: f64,
    pub avg_fps: f64,
    pub min_fps: f64,
    pub delivered: u64,
    pub unique_frames: u64,
    pub held_frames: u64,
    pub dropped_queue: u64,
    pub dropped_late: u64,
    pub dropped: u64,
    pub encoder: String,
    pub hardware: bool,
    pub bitrate_target: u32,
    pub sustained: bool,
    pub hw_status: String,
    pub hw_detail: String,
    pub convert_ms: f64,
    pub encode_ms: f64,
    pub notes: Vec<String>,
    pub inspect: Option<Inspect>,
}

/* ───────────────────────────── Tauri commands ───────────────────────────── */

#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_probe() -> Probe {
    tauri::async_runtime::spawn_blocking(win::probe)
        .await
        .unwrap_or_else(|_| Probe {
            reason: "probe crashed".into(),
            ..Default::default()
        })
}

#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_hw_status(force: Option<bool>) -> HwReport {
    tauri::async_runtime::spawn_blocking(move || win::hw_status(force.unwrap_or(false)))
        .await
        .unwrap_or_default()
}

#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_bench(w: u32, h: u32, fps: u32) -> BenchResult {
    tauri::async_runtime::spawn_blocking(move || win::bench(w, h, fps))
        .await
        .unwrap_or_default()
}

// Body (raw bytes, see parse_payload): canvas size / fps / bitrate / placement / crop + name + background + mask.
#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_prepare(
    window: tauri::WebviewWindow,
    request: tauri::ipc::Request<'_>,
) -> Result<PrepareInfo, String> {
    let data = match request.body() {
        tauri::ipc::InvokeBody::Raw(d) => d.clone(),
        _ => return Err("expected a binary payload".into()),
    };
    let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    tauri::async_runtime::spawn_blocking(move || win::prepare(hwnd, data))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_layout(request: tauri::ipc::Request<'_>) -> Result<(), String> {
    let data = match request.body() {
        tauri::ipc::InvokeBody::Raw(d) => d.clone(),
        _ => return Err("expected a binary payload".into()),
    };
    tauri::async_runtime::spawn_blocking(move || win::set_layout(data))
        .await
        .map_err(|e| e.to_string())?
}

#[derive(serde::Deserialize, Clone, Copy, Default, Debug)]
pub struct RectArg {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

#[cfg(windows)]
#[tauri::command]
pub fn rec_native_rect(rect: RectArg) {
    win::set_rect(rect);
}

#[cfg(windows)]
#[tauri::command]
pub fn rec_native_begin() -> Result<(), String> {
    win::begin()
}

#[cfg(windows)]
#[tauri::command]
pub fn rec_native_stats() -> Stats {
    win::stats()
}

#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_stop() -> Result<Report, String> {
    tauri::async_runtime::spawn_blocking(win::stop)
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(windows)]
#[tauri::command]
pub async fn rec_native_cancel() {
    let _ = tauri::async_runtime::spawn_blocking(win::cancel).await;
}

#[cfg(windows)]
#[tauri::command]
pub fn rec_reveal(path: String) {
    use std::os::windows::process::CommandExt;
    let _ = std::process::Command::new("explorer")
        .arg(format!("/select,{}", path))
        .creation_flags(0x0800_0000)
        .spawn();
}

/* Other platforms: the UI falls back to its browser recorder. */
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_probe() -> Probe {
    Probe {
        reason: "native recording is Windows only".into(),
        ..Default::default()
    }
}
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_hw_status(_force: Option<bool>) -> HwReport {
    HwReport {
        status: "not-detected".into(),
        detail: "Hardware encoding is only used on Windows.".into(),
        ..Default::default()
    }
}
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_bench(_w: u32, _h: u32, _fps: u32) -> BenchResult {
    BenchResult::default()
}
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_prepare(_request: tauri::ipc::Request<'_>) -> Result<PrepareInfo, String> {
    Err("native recording is Windows only".into())
}
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_layout(_request: tauri::ipc::Request<'_>) -> Result<(), String> {
    Err("native recording is Windows only".into())
}
#[cfg(not(windows))]
#[tauri::command]
pub fn rec_native_rect(_rect: RectArg) {}
#[cfg(not(windows))]
#[tauri::command]
pub fn rec_native_begin() -> Result<(), String> {
    Err("native recording is Windows only".into())
}
#[cfg(not(windows))]
#[tauri::command]
pub fn rec_native_stats() -> Stats {
    Stats::default()
}
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_stop() -> Result<Report, String> {
    Err("native recording is Windows only".into())
}
#[cfg(not(windows))]
#[tauri::command]
pub async fn rec_native_cancel() {}
#[cfg(not(windows))]
#[tauri::command]
pub fn rec_reveal(_path: String) {}

/* ───────────────────── platform independent pixel code ───────────────────── */

#[allow(dead_code)]
mod px {
    // Pixels are tightly packed BGRA, top row first.

    pub struct Layout {
        pub w: usize,
        pub h: usize,
        pub dx: usize,
        pub dy: usize,
        pub dw: usize,
        pub dh: usize,
        pub bg: Vec<u8>,          // w*h*4, BGRA, opaque
        pub mask: Vec<u8>,        // dw*dh, coverage of the rounded phone shape
        pub span: Vec<(usize, usize)>, // per phone row: [left, right) fully opaque run
    }

    impl Layout {
        pub fn new(
            w: usize,
            h: usize,
            dx: usize,
            dy: usize,
            dw: usize,
            dh: usize,
            bg_rgba: &[u8],
            mask: &[u8],
        ) -> Layout {
            let mut bg = bg_rgba.to_vec();
            for p in bg.chunks_exact_mut(4) {
                p.swap(0, 2); // RGBA → BGRA
                p[3] = 255;
            }
            let mut span = Vec::with_capacity(dh);
            for r in 0..dh {
                let row = &mask[r * dw..(r + 1) * dw];
                let left = row.iter().position(|&a| a == 255);
                match left {
                    Some(l) => {
                        let rt = row.iter().rposition(|&a| a == 255).unwrap() + 1;
                        span.push((l, rt));
                    }
                    None => span.push((dw, dw)),
                }
            }
            Layout {
                w,
                h,
                dx,
                dy,
                dw,
                dh,
                bg,
                mask: mask.to_vec(),
                span,
            }
        }
    }

    #[inline(always)]
    fn mix(s: u8, b: u8, a: u32) -> u8 {
        ((s as u32 * a + b as u32 * (255 - a) + 127) / 255) as u8
    }

    fn blend_run(dst: &mut [u8], src: &[u8], mask: &[u8], bg: &[u8]) {
        for i in 0..mask.len() {
            let a = mask[i] as u32;
            let o = i * 4;
            if a == 0 {
                dst[o..o + 4].copy_from_slice(&bg[o..o + 4]);
            } else if a == 255 {
                dst[o..o + 4].copy_from_slice(&src[o..o + 4]);
            } else {
                dst[o] = mix(src[o], bg[o], a);
                dst[o + 1] = mix(src[o + 1], bg[o + 1], a);
                dst[o + 2] = mix(src[o + 2], bg[o + 2], a);
                dst[o + 3] = 255;
            }
        }
    }

    // Draws the phone (`src`, exactly dw×dh) onto the background. Almost every pixel is a straight row copy;
    // only the few pixels along the rounded corners are blended.
    pub fn compose(l: &Layout, src: &[u8], out: &mut [u8]) {
        let stride = l.w * 4;
        for y in 0..l.h {
            let orow = &mut out[y * stride..(y + 1) * stride];
            let brow = &l.bg[y * stride..(y + 1) * stride];
            if y < l.dy || y >= l.dy + l.dh {
                orow.copy_from_slice(brow);
                continue;
            }
            let r = y - l.dy;
            orow[..l.dx * 4].copy_from_slice(&brow[..l.dx * 4]);
            orow[(l.dx + l.dw) * 4..].copy_from_slice(&brow[(l.dx + l.dw) * 4..]);
            let s = &src[r * l.dw * 4..(r + 1) * l.dw * 4];
            let m = &l.mask[r * l.dw..(r + 1) * l.dw];
            let b = &brow[l.dx * 4..(l.dx + l.dw) * 4];
            let d = &mut orow[l.dx * 4..(l.dx + l.dw) * 4];
            let (a, z) = l.span[r];
            blend_run(&mut d[..a * 4], &s[..a * 4], &m[..a], &b[..a * 4]);
            d[a * 4..z * 4].copy_from_slice(&s[a * 4..z * 4]);
            blend_run(&mut d[z * 4..], &s[z * 4..], &m[z..], &b[z * 4..]);
        }
    }

    /* ---- high quality resize (only used when the captured phone is not exactly the size it is drawn at) ---- */

    struct Taps {
        start: Vec<usize>,
        len: Vec<usize>,
        w: Vec<i32>, // 14 bit fixed point, `max` per output pixel
        max: usize,
    }

    // Triangle filter whose width follows the scale: area-correct (anti-aliased) when shrinking, smooth when enlarging.
    fn taps(src: usize, dst: usize) -> Taps {
        let scale = src as f64 / dst as f64;
        let fs = scale.max(1.0);
        let support = fs; // triangle radius
        let max = (support * 2.0).ceil() as usize + 2;
        let mut t = Taps {
            start: Vec::with_capacity(dst),
            len: Vec::with_capacity(dst),
            w: vec![0; dst * max],
            max,
        };
        for i in 0..dst {
            let c = (i as f64 + 0.5) * scale;
            let lo = ((c - support + 0.5).floor().max(0.0)) as usize;
            let hi = (((c + support + 0.5).floor()) as usize).min(src);
            let mut ws: Vec<f64> = (lo..hi)
                .map(|j| {
                    let x = ((j as f64 + 0.5) - c) / fs;
                    (1.0 - x.abs()).max(0.0)
                })
                .collect();
            let sum: f64 = ws.iter().sum();
            if sum <= 0.0 {
                ws = vec![1.0];
            }
            let sum: f64 = ws.iter().sum();
            let n = ws.len().min(max);
            t.start.push(lo.min(src - 1));
            t.len.push(n);
            for (k, wv) in ws.iter().take(n).enumerate() {
                t.w[i * max + k] = ((wv / sum) * 16384.0).round() as i32;
            }
        }
        t
    }

    pub struct Resizer {
        key: (usize, usize, usize, usize),
        tx: Option<Taps>,
        ty: Option<Taps>,
        tmp: Vec<u8>,
    }

    impl Resizer {
        pub fn new() -> Resizer {
            Resizer {
                key: (0, 0, 0, 0),
                tx: None,
                ty: None,
                tmp: Vec::new(),
            }
        }

        pub fn run(&mut self, src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize, out: &mut Vec<u8>) {
            if self.key != (sw, sh, dw, dh) {
                self.key = (sw, sh, dw, dh);
                self.tx = Some(taps(sw, dw));
                self.ty = Some(taps(sh, dh));
                self.tmp = vec![0; dw * sh * 4];
            }
            out.resize(dw * dh * 4, 0);
            let tx = self.tx.as_ref().unwrap();
            let ty = self.ty.as_ref().unwrap();
            // horizontal pass
            for y in 0..sh {
                let srow = &src[y * sw * 4..(y + 1) * sw * 4];
                let trow = &mut self.tmp[y * dw * 4..(y + 1) * dw * 4];
                for x in 0..dw {
                    let (st, n) = (tx.start[x], tx.len[x]);
                    let ws = &tx.w[x * tx.max..x * tx.max + n];
                    let (mut b, mut g, mut r) = (0i32, 0i32, 0i32);
                    for k in 0..n {
                        let o = (st + k) * 4;
                        let wv = ws[k];
                        b += srow[o] as i32 * wv;
                        g += srow[o + 1] as i32 * wv;
                        r += srow[o + 2] as i32 * wv;
                    }
                    let o = x * 4;
                    trow[o] = ((b + 8192) >> 14).clamp(0, 255) as u8;
                    trow[o + 1] = ((g + 8192) >> 14).clamp(0, 255) as u8;
                    trow[o + 2] = ((r + 8192) >> 14).clamp(0, 255) as u8;
                    trow[o + 3] = 255;
                }
            }
            // vertical pass: whole rows at a time (cache friendly, auto-vectorised)
            let rowlen = dw * 4;
            let mut acc = vec![0i32; rowlen];
            for y in 0..dh {
                let (st, n) = (ty.start[y], ty.len[y]);
                let ws = &ty.w[y * ty.max..y * ty.max + n];
                acc.iter_mut().for_each(|a| *a = 8192);
                for k in 0..n {
                    let row = &self.tmp[(st + k) * rowlen..(st + k + 1) * rowlen];
                    let wv = ws[k];
                    for (a, &p) in acc.iter_mut().zip(row) {
                        *a += p as i32 * wv;
                    }
                }
                let orow = &mut out[y * rowlen..(y + 1) * rowlen];
                for (o, a) in orow.iter_mut().zip(&acc) {
                    *o = (a >> 14).clamp(0, 255) as u8;
                }
                for x in 0..dw {
                    orow[x * 4 + 3] = 255;
                }
            }
        }
    }

    /* ---- BGRA → NV12 (BT.709, limited range; chroma = average of each 2×2 block) ---- */

    #[inline(always)]
    fn luma(r: i32, g: i32, b: i32) -> u8 {
        (((47 * r + 157 * g + 16 * b + 128) >> 8) + 16) as u8
    }

    fn convert_rows(src: &[u8], w: usize, rows: usize, y_out: &mut [u8], uv_out: &mut [u8]) {
        for r in 0..rows / 2 {
            let s0 = &src[(2 * r) * w * 4..(2 * r + 1) * w * 4];
            let s1 = &src[(2 * r + 1) * w * 4..(2 * r + 2) * w * 4];
            let (ya, yb) = y_out[(2 * r) * w..(2 * r + 2) * w].split_at_mut(w);
            let uv = &mut uv_out[r * w..(r + 1) * w];
            for ((((p0, p1), y0), y1), c) in s0
                .chunks_exact(8)
                .zip(s1.chunks_exact(8))
                .zip(ya.chunks_exact_mut(2))
                .zip(yb.chunks_exact_mut(2))
                .zip(uv.chunks_exact_mut(2))
            {
                let (b00, g00, r00) = (p0[0] as i32, p0[1] as i32, p0[2] as i32);
                let (b01, g01, r01) = (p0[4] as i32, p0[5] as i32, p0[6] as i32);
                let (b10, g10, r10) = (p1[0] as i32, p1[1] as i32, p1[2] as i32);
                let (b11, g11, r11) = (p1[4] as i32, p1[5] as i32, p1[6] as i32);
                y0[0] = luma(r00, g00, b00);
                y0[1] = luma(r01, g01, b01);
                y1[0] = luma(r10, g10, b10);
                y1[1] = luma(r11, g11, b11);
                let b = (b00 + b01 + b10 + b11 + 2) >> 2;
                let g = (g00 + g01 + g10 + g11 + 2) >> 2;
                let rr = (r00 + r01 + r10 + r11 + 2) >> 2;
                c[0] = (((-26 * rr - 86 * g + 112 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
                c[1] = (((112 * rr - 102 * g - 10 * b + 128) >> 8) + 128).clamp(0, 255) as u8;
            }
        }
    }

    pub fn bgra_to_nv12(src: &[u8], w: usize, h: usize, dst: &mut [u8], threads: usize) {
        let (y_plane, uv_plane) = dst.split_at_mut(w * h);
        let threads = threads.clamp(1, 8);
        // bands of an even number of rows
        let band = ((h / threads) + 1) & !1;
        let band = band.max(2);
        std::thread::scope(|sc| {
            let mut y_rest: &mut [u8] = y_plane;
            let mut uv_rest: &mut [u8] = uv_plane;
            let mut row = 0usize;
            while row < h {
                let rows = band.min(h - row);
                let (y_part, y_next) = y_rest.split_at_mut(rows * w);
                let (uv_part, uv_next) = uv_rest.split_at_mut(rows / 2 * w);
                y_rest = y_next;
                uv_rest = uv_next;
                let s = &src[row * w * 4..(row + rows) * w * 4];
                if row + rows >= h {
                    convert_rows(s, w, rows, y_part, uv_part); // last band on this thread
                } else {
                    sc.spawn(move || convert_rows(s, w, rows, y_part, uv_part));
                }
                row += rows;
            }
        });
    }
}

/* ───────────────────────────── the Windows engine ───────────────────────────── */

#[cfg(windows)]
#[allow(dead_code)]
mod win {
    use super::px::{bgra_to_nv12, compose, Layout, Resizer};
    use super::{BenchResult, HwReport, Inspect, PrepareInfo, Probe, RectArg, Report, Stats};
    use std::{
        ffi::c_void,
        io::{Read, Seek, SeekFrom},
        mem::size_of,
        path::{Path, PathBuf},
        sync::{
            atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*},
            mpsc, Arc, Condvar, Mutex,
        },
        thread::{self, JoinHandle},
        time::{Duration, Instant},
    };
    use windows::{
        core::{factory, s, Error, IInspectable, IUnknown, Interface, GUID, HRESULT, PCWSTR, PWSTR},
        Foundation::TypedEventHandler,
        Graphics::{
            Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
            DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        },
        Win32::{
            Foundation::{E_FAIL, FILETIME, HMODULE, HWND, POINT, RECT},
            Graphics::{
                Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP},
                Direct3D11::*,
                Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS},
                Gdi::ClientToScreen,
                Dxgi::IDXGIDevice,
            },
            Media::{timeBeginPeriod, timeEndPeriod, MediaFoundation::*},
            System::{
                Com::{CoInitializeEx, CoTaskMemFree, IClassFactory, COINIT_MULTITHREADED},
                LibraryLoader::{GetProcAddress, LoadLibraryExW, SetDllDirectoryW, LOAD_WITH_ALTERED_SEARCH_PATH},
                Registry::{RegGetValueW, HKEY_CLASSES_ROOT, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ},
                SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX},
                Variant::{VARIANT, VT_UI4},
                Threading::{GetCurrentThread, GetSystemTimes, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL},
                WinRT::{
                    Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
                    Graphics::Capture::IGraphicsCaptureItemInterop,
                    RoInitialize, RO_INIT_MULTITHREADED,
                },
            },
            UI::{
                Shell::{FOLDERID_Videos, SHGetKnownFolderPath, KF_FLAG_DEFAULT},
                WindowsAndMessaging::GetWindowRect,
            },
        },
    };

    type WResult<T> = windows::core::Result<T>;

    fn err(msg: &str) -> Error {
        Error::new(E_FAIL, msg)
    }

    #[derive(Clone, Copy, Default, Debug)]
    struct RectI {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
    }

    struct Meta {
        w: usize,
        h: usize,
        fps: u32,
        bitrate: u32,
        dx: usize,
        dy: usize,
        dw: usize,
        dh: usize,
        rect: RectI,
        name: String,
    }

    // Payload: 13 little-endian u32 (w,h,fps,bitrate,dx,dy,dw,dh,rx,ry,rw,rh,nameLen), name, background RGBA (w*h*4), mask (dw*dh)
    fn parse_payload(data: &[u8]) -> Result<(Meta, Layout), String> {
        const HDR: usize = 13 * 4;
        if data.len() < HDR {
            return Err("payload too short".into());
        }
        let u = |i: usize| u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap());
        let (w, h, fps, bitrate) = (u(0) as usize, u(1) as usize, u(2), u(3));
        let (dx, dy, dw, dh) = (u(4) as usize, u(5) as usize, u(6) as usize, u(7) as usize);
        let rect = RectI {
            x: u(8) as i32,
            y: u(9) as i32,
            w: u(10) as i32,
            h: u(11) as i32,
        };
        let nl = u(12) as usize;
        if w < 2 || h < 2 || w % 2 != 0 || h % 2 != 0 || w > 8192 || h > 8192 {
            return Err(format!("bad output size {}x{}", w, h));
        }
        if fps == 0 || fps > 120 || dw == 0 || dh == 0 || dx + dw > w || dy + dh > h {
            return Err("bad layout".into());
        }
        let p = HDR + nl;
        if data.len() != p + w * h * 4 + dw * dh {
            return Err("payload size does not match the layout".into());
        }
        let name: String = String::from_utf8_lossy(&data[HDR..p])
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' { c } else { '-' })
            .take(90)
            .collect();
        let bg = &data[p..p + w * h * 4];
        let mask = &data[p + w * h * 4..];
        Ok((
            Meta {
                w,
                h,
                fps,
                bitrate,
                dx,
                dy,
                dw,
                dh,
                rect,
                name,
            },
            Layout::new(w, h, dx, dy, dw, dh, bg, mask),
        ))
    }

    /* ───────────── shared state ───────────── */

    struct Frame {
        data: Vec<u8>,
        w: usize,
        h: usize,
    }

    struct EncFrame {
        data: Arc<Vec<u8>>,
        id: u64,
        ts: i64,
        dur: i64,
    }

    #[derive(Default)]
    struct Live {
        delivered_fps: f64,
        capture_fps: f64,
        encoder_busy: f64,
        cpu: f64,
        ram_free_mb: u64,
        warn: Option<String>,
        bad_secs: u32,
        elapsed: f64,
    }

    struct Shared {
        stop: AtomicBool,
        begun: AtomicBool,
        has_frame: AtomicBool,
        cursor_excluded: AtomicBool,
        rect: Mutex<RectI>,
        layout: Mutex<Arc<Layout>>,
        mailbox: Mutex<Option<Frame>>,
        pool: Mutex<Vec<Vec<u8>>>,
        wgc_frames: AtomicU64,
        superseded: AtomicU64,
        unique: AtomicU64,
        held: AtomicU64,
        delivered: AtomicU64,
        drop_queue: AtomicU64,
        drop_late: AtomicU64,
        enc_written: AtomicU64,
        enc_busy_ns: AtomicU64,
        conv_ns: AtomicU64,
        write_ns: AtomicU64,
        queue_len: AtomicUsize,
        ticks: AtomicU64,
        live: Mutex<Live>,
        secs: Mutex<Vec<u32>>,
        fps: u32,
    }

    struct Engine {
        shared: Arc<Shared>,
        threads: Vec<JoinHandle<()>>,
        done_rx: mpsc::Receiver<Result<EncDone, String>>,
        path: PathBuf,
        tmp: PathBuf,
        meta: Meta,
        enc: EncInfo,
    }

    static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);

    #[derive(Clone, Default)]
    struct EncInfo {
        name: String,
        hardware: bool,
        note: String,
    }

    struct EncDone {
        enc: EncInfo,
        error: Option<String>,
    }

    fn co_init() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED).ok();
        }
    }

    /* ───────────── capture (Windows Graphics Capture) ───────────── */

    fn client_offset(hwnd: HWND, tex_w: i32, tex_h: i32) -> (i32, i32) {
        unsafe {
            let mut ext = RECT::default();
            let ok = DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                &mut ext as *mut RECT as *mut c_void,
                size_of::<RECT>() as u32,
            )
            .is_ok();
            let mut win = RECT::default();
            let _ = GetWindowRect(hwnd, &mut win);
            // the capture covers either the visible frame or the whole window rectangle: use the closer match
            let d = |r: &RECT| ((r.right - r.left) - tex_w).abs() + ((r.bottom - r.top) - tex_h).abs();
            let frame = if ok && d(&ext) <= d(&win) { ext } else { win };
            let mut pt = POINT { x: 0, y: 0 };
            let _ = ClientToScreen(hwnd, &mut pt);
            ((pt.x - frame.left).max(0), (pt.y - frame.top).max(0))
        }
    }

    // GPU crop + scale (D3D11 video processor). Used whenever the captured phone is not exactly the size it is drawn at,
    // so scaling never costs CPU time. If the driver has no video processor the CPU resizer is the fallback.
    struct Vp {
        vdev: ID3D11VideoDevice,
        vctx: ID3D11VideoContext,
        enumr: ID3D11VideoProcessorEnumerator,
        vp: ID3D11VideoProcessor,
        out_tex: ID3D11Texture2D,
        out_view: ID3D11VideoProcessorOutputView,
        stage: ID3D11Texture2D,
        key: (u32, u32, u32, u32),
    }

    unsafe fn make_vp(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        iw: u32,
        ih: u32,
        ow: u32,
        oh: u32,
    ) -> WResult<Vp> {
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext = context.cast()?;
        let rate = windows::Win32::Graphics::Dxgi::Common::DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
        let cd = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: iw,
            InputHeight: ih,
            OutputFrameRate: rate,
            OutputWidth: ow,
            OutputHeight: oh,
            Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
        };
        let enumr = vdev.CreateVideoProcessorEnumerator(&cd)?;
        let vp = vdev.CreateVideoProcessor(&enumr, 0)?;
        let mut d = D3D11_TEXTURE2D_DESC {
            Width: ow,
            Height: oh,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut out_tex: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&d, None, Some(&mut out_tex))?;
        let out_tex = out_tex.ok_or_else(|| err("video processor target"))?;
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut stage: Option<ID3D11Texture2D> = None;
        device.CreateTexture2D(&d, None, Some(&mut stage))?;
        let stage = stage.ok_or_else(|| err("video processor staging"))?;
        let od = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        let mut out_view: Option<ID3D11VideoProcessorOutputView> = None;
        vdev.CreateVideoProcessorOutputView(&out_tex, &enumr, &od, Some(&mut out_view))?;
        let out_view = out_view.ok_or_else(|| err("video processor view"))?;
        Ok(Vp { vdev, vctx, enumr, vp, out_tex, out_view, stage, key: (iw, ih, ow, oh) })
    }

    unsafe fn vp_blt(v: &Vp, input: &ID3D11Texture2D, src: RECT, ow: u32, oh: u32) -> WResult<()> {
        let id = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
            },
        };
        let mut view: Option<ID3D11VideoProcessorInputView> = None;
        v.vdev.CreateVideoProcessorInputView(input, &v.enumr, &id, Some(&mut view))?;
        let dst = RECT { left: 0, top: 0, right: ow as i32, bottom: oh as i32 };
        v.vctx.VideoProcessorSetStreamSourceRect(&v.vp, 0, true, Some(&src));
        v.vctx.VideoProcessorSetStreamDestRect(&v.vp, 0, true, Some(&dst));
        v.vctx.VideoProcessorSetOutputTargetRect(&v.vp, true, Some(&dst));
        let mut streams = [D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: std::mem::ManuallyDrop::new(view),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: std::mem::ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        }];
        let r = v.vctx.VideoProcessorBlt(&v.vp, &v.out_view, 0, &streams);
        // release the input view we wrapped in ManuallyDrop
        std::mem::ManuallyDrop::drop(&mut streams[0].pInputSurface);
        r
    }

    struct CapInfo {
        cursor_excluded: bool,
    }

    fn capture_main(hwnd_v: isize, sh: Arc<Shared>, init: mpsc::Sender<Result<CapInfo, String>>) {
        let res = capture_run(hwnd_v, &sh, &init);
        if let Err(e) = res {
            // if init was not reported yet this tells the UI why; afterwards it just ends capture
            let _ = init.send(Err(e.message()));
        }
    }

    fn capture_run(hwnd_v: isize, sh: &Arc<Shared>, init: &mpsc::Sender<Result<CapInfo, String>>) -> WResult<()> {
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            if !GraphicsCaptureSession::IsSupported()? {
                return Err(err("Windows Graphics Capture is not supported on this Windows version"));
            }
            let hwnd = HWND(hwnd_v as *mut c_void);

            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let mk = |dt, dev: &mut Option<ID3D11Device>, ctx: &mut Option<ID3D11DeviceContext>| {
                D3D11CreateDevice(
                    None,
                    dt,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(dev),
                    None,
                    Some(ctx),
                )
            };
            if mk(D3D_DRIVER_TYPE_HARDWARE, &mut device, &mut context).is_err() {
                mk(D3D_DRIVER_TYPE_WARP, &mut device, &mut context)?;
            }
            let device = device.ok_or_else(|| err("no D3D11 device"))?;
            let context = context.ok_or_else(|| err("no D3D11 context"))?;
            let dxgi: IDXGIDevice = device.cast()?;
            let d3d_dev: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&dxgi)?.cast()?;

            let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
            let item: GraphicsCaptureItem = interop.CreateForWindow(hwnd)?;
            let fmt = DirectXPixelFormat::B8G8R8A8UIntNormalized;
            let mut size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d_dev, fmt, 3, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            let cursor_excluded = session.SetIsCursorCaptureEnabled(false).is_ok();
            let _ = session.SetIsBorderRequired(false); // Windows 11: no yellow border (best effort)

            let notify = Arc::new((Mutex::new(false), Condvar::new()));
            let n2 = notify.clone();
            let token = pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                move |_, _| {
                    let (m, c) = &*n2;
                    *m.lock().unwrap() = true;
                    c.notify_one();
                    Ok(())
                },
            ))?;
            session.StartCapture()?;
            sh.cursor_excluded.store(cursor_excluded, Release);
            let _ = init.send(Ok(CapInfo { cursor_excluded }));

            let mut staging: Option<(ID3D11Texture2D, u32, u32)> = None;
            let mut vp: Option<Vp> = None;
            let mut vp_ok = true;
            while !sh.stop.load(Acquire) {
                {
                    let (m, c) = &*notify;
                    let mut g = m.lock().unwrap();
                    if !*g {
                        g = c.wait_timeout(g, Duration::from_millis(100)).unwrap().0;
                    }
                    *g = false;
                }
                // newest frame wins; older ones are released straight away
                let mut newest = None;
                while let Ok(f) = pool.TryGetNextFrame() {
                    sh.wgc_frames.fetch_add(1, Relaxed);
                    if let Some(old) = newest.replace(f) {
                        let _ = old.Close();
                        sh.superseded.fetch_add(1, Relaxed);
                    }
                }
                let Some(frame) = newest else { continue };

                let r = (|| -> WResult<()> {
                    let cs = frame.ContentSize()?;
                    let surface = frame.Surface()?;
                    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
                    let tex: ID3D11Texture2D = access.GetInterface()?;
                    let mut desc = D3D11_TEXTURE2D_DESC::default();
                    tex.GetDesc(&mut desc);
                    let (tw, th) = (desc.Width as i32, desc.Height as i32);
                    let rect = *sh.rect.lock().unwrap();
                    let (ox, oy) = client_offset(hwnd, cs.Width, cs.Height);
                    let left = (ox + rect.x).clamp(0, tw);
                    let top = (oy + rect.y).clamp(0, th);
                    let right = (ox + rect.x + rect.w).clamp(0, tw);
                    let bottom = (oy + rect.y + rect.h).clamp(0, th);
                    let (cw, ch) = ((right - left) as u32, (bottom - top) as u32);
                    if cw < 2 || ch < 2 {
                        return Ok(()); // phone not visible for a moment: keep the last frame
                    }
                    let (want_w, want_h) = {
                        let l = sh.layout.lock().unwrap();
                        (l.dw as u32, l.dh as u32)
                    };

                    // Where do the pixels come from: a straight GPU copy of the crop (1:1), or the video processor (scaled)?
                    let scaled = (cw != want_w || ch != want_h) && vp_ok;
                    let (read, w, h): (ID3D11Texture2D, usize, usize);
                    if scaled {
                        let key = (tw as u32, th as u32, want_w, want_h);
                        if vp.as_ref().map(|v| v.key) != Some(key) {
                            vp = match make_vp(&device, &context, key.0, key.1, key.2, key.3) {
                                Ok(v) => Some(v),
                                Err(_) => {
                                    vp_ok = false;
                                    None
                                }
                            };
                        }
                    }
                    let mut used_vp = false;
                    if scaled {
                        if let Some(v) = vp.as_ref() {
                            let src = RECT { left, top, right, bottom };
                            if vp_blt(v, &tex, src, want_w, want_h).is_ok() {
                                context.CopyResource(&v.stage, &v.out_tex);
                                used_vp = true;
                            } else {
                                vp_ok = false;
                            }
                        }
                    }
                    if used_vp {
                        read = vp.as_ref().unwrap().stage.clone();
                        w = want_w as usize;
                        h = want_h as usize;
                    } else {
                        if staging.as_ref().map(|s| (s.1, s.2)) != Some((cw, ch)) {
                            let d = D3D11_TEXTURE2D_DESC {
                                Width: cw,
                                Height: ch,
                                MipLevels: 1,
                                ArraySize: 1,
                                Format: desc.Format,
                                SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                                Usage: D3D11_USAGE_STAGING,
                                BindFlags: 0,
                                CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                                MiscFlags: 0,
                            };
                            let mut t: Option<ID3D11Texture2D> = None;
                            device.CreateTexture2D(&d, None, Some(&mut t))?;
                            staging = Some((t.ok_or_else(|| err("staging texture"))?, cw, ch));
                        }
                        let st = staging.as_ref().unwrap().0.clone();
                        let b = D3D11_BOX {
                            left: left as u32,
                            top: top as u32,
                            front: 0,
                            right: right as u32,
                            bottom: bottom as u32,
                            back: 1,
                        };
                        context.CopySubresourceRegion(&st, 0, 0, 0, 0, &tex, 0, Some(&b));
                        read = st;
                        w = cw as usize;
                        h = ch as usize;
                    }

                    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                    context.Map(&read, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                    let mut buf = sh.pool.lock().unwrap().pop().unwrap_or_default();
                    buf.resize(w * h * 4, 0);
                    let src = mapped.pData as *const u8;
                    for y in 0..h {
                        let row = std::slice::from_raw_parts(src.add(y * mapped.RowPitch as usize), w * 4);
                        buf[y * w * 4..(y + 1) * w * 4].copy_from_slice(row);
                    }
                    context.Unmap(&read, 0);
                    let mut mb = sh.mailbox.lock().unwrap();
                    if let Some(old) = mb.replace(Frame { data: buf, w, h }) {
                        sh.superseded.fetch_add(1, Relaxed);
                        sh.pool.lock().unwrap().push(old.data);
                    }
                    sh.has_frame.store(true, Release);
                    if cs.Width != size.Width || cs.Height != size.Height {
                        size = cs;
                        pool.Recreate(&d3d_dev, fmt, 3, size)?;
                    }
                    Ok(())
                })();
                let _ = frame.Close();
                let _ = r; // a bad frame is skipped; the next one is processed normally
            }
            let _ = pool.RemoveFrameArrived(token);
            let _ = session.Close();
            let _ = pool.Close();
            Ok(())
        }
    }

    /* ───────────── encoder (Media Foundation H.264 → MP4) ───────────── */

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        Software,
        Hardware,
        HardwareD3d, // hardware with a Direct3D device manager (what some drivers need before they accept the job)
    }

    struct Encoder {
        writer: IMFSinkWriter,
        stream: u32,
        info: EncInfo,
        _d3d: Option<(ID3D11Device, IMFDXGIDeviceManager)>,
        mft: Option<Mft>, // set when we drive the hardware encoder ourselves
        _dll: Option<DllDirGuard>, // keeps the driver folder on the DLL search path while the encoder lives (dropped last)
    }

    unsafe fn set_u64(t: &IMFMediaType, key: &GUID, a: u32, b: u32) -> WResult<()> {
        t.SetUINT64(key, ((a as u64) << 32) | b as u64)
    }

    unsafe fn make_dxgi_manager() -> WResult<(ID3D11Device, IMFDXGIDeviceManager)> {
        let mut dev: Option<ID3D11Device> = None;
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            None,
        )?;
        let dev = dev.ok_or_else(|| err("no D3D11 device for the encoder"))?;
        if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        let mut token = 0u32;
        let mut mgr: Option<IMFDXGIDeviceManager> = None;
        MFCreateDXGIDeviceManager(&mut token, &mut mgr)?;
        let mgr = mgr.ok_or_else(|| err("no DXGI device manager"))?;
        mgr.ResetDevice(&dev, token)?;
        Ok((dev, mgr))
    }

    // Which encoder did Windows really pick? (name, is it hardware, did we find it at all)
    // Hardware encoders are asynchronous MFTs; Microsoft's software encoder is synchronous and publishes no name.
    unsafe fn actual_encoder(writer: &IMFSinkWriter, stream: u32) -> (String, bool, bool) {
        let mut name = String::new();
        let mut hw = false;
        let mut found = false;
        if let Ok(ex) = writer.cast::<IMFSinkWriterEx>() {
            for idx in 0..8u32 {
                let mut cat = GUID::zeroed();
                let mut t: Option<IMFTransform> = None;
                if ex.GetTransformForStream(stream, idx, Some(&mut cat), &mut t).is_err() {
                    break;
                }
                if cat == MFT_CATEGORY_VIDEO_PROCESSOR || cat == MFT_CATEGORY_VIDEO_EFFECT {
                    continue; // a colour converter, not the encoder
                }
                let Some(t) = t else { continue };
                found = true;
                if let Ok(a) = t.GetAttributes() {
                    if a.GetStringLength(&MFT_ENUM_HARDWARE_URL_Attribute).is_ok()
                        || a.GetUINT32(&MF_TRANSFORM_ASYNC).map(|v| v != 0).unwrap_or(false)
                    {
                        hw = true;
                    }
                    let mut s = PWSTR::null();
                    let mut len = 0u32;
                    if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len).is_ok() && !s.is_null() {
                        name = s.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(s.0 as *const c_void));
                    }
                }
                break;
            }
        }
        let n = name.to_lowercase();
        if ["intel", "quick sync", "nvidia", "nvenc", "amd", "radeon", "qualcomm"].iter().any(|k| n.contains(k)) {
            hw = true;
        }
        (name, hw, found)
    }

    #[derive(Clone, Copy)]
    struct Opt {
        lite: bool,     // only the bare essentials on the media type (some hardware drivers refuse extras)
        baseline: bool, // Baseline profile: no B-frames, much cheaper for a software encoder
    }


    /* ───────── hardware encoder driven directly (when the sink writer refuses to use it) ─────────
       Windows' own file writer sometimes quietly skips a hardware encoder. Here we talk to the encoder (an asynchronous
       Media Foundation transform) ourselves: feed it NV12 when it asks, collect H.264 when it has some, and hand that H.264
       to the MP4 writer untouched. */

    struct Mft {
        xf: IMFTransform,
        gen: IMFMediaEventGenerator,
        provides: bool,
        out_size: u32,
    }

    // error with the step name and code, so a failure can be explained exactly
    fn ctx(label: &str, e: Error) -> Error {
        Error::new(e.code(), format!("{} (0x{:08X}) {}", label, e.code().0 as u32, e.message()))
    }

    unsafe fn var_u32(v: u32) -> VARIANT {
        let mut var = VARIANT::default();
        let inner = &mut *var.Anonymous.Anonymous;
        inner.vt = VT_UI4;
        inner.Anonymous.ulVal = v;
        var
    }

    unsafe fn make_sample(nv12: &[u8], ts: i64, dur: i64) -> WResult<IMFSample> {
        let buf = MFCreateMemoryBuffer(nv12.len() as u32)?;
        let mut p: *mut u8 = std::ptr::null_mut();
        buf.Lock(&mut p, None, None)?;
        std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
        buf.Unlock()?;
        buf.SetCurrentLength(nv12.len() as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(ts)?;
        s.SetSampleDuration(dur)?;
        Ok(s)
    }

    unsafe fn hw_activates() -> Vec<IMFActivate> {
        let input = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_NV12 };
        let output = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: MFVideoFormat_H264 };
        let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        let mut v = Vec::new();
        if MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut acts,
            &mut n,
        )
        .is_ok()
            && !acts.is_null()
        {
            for k in 0..n as usize {
                if let Some(a) = (*acts.add(k)).take() {
                    v.push(a);
                }
            }
            CoTaskMemFree(Some(acts as *const c_void));
        }
        v
    }

    /* ───────── finding, starting and verifying the hardware encoder ─────────
       Windows can list a hardware encoder whose registration is outdated (here: it points to a folder that no longer
       exists while the real files sit in the driver store). We never edit the registry or copy files. We read the
       registration, find the real file, load it from there and add its folder to THIS process's DLL search path
       only while the encoder is in use. Hardware is reported as available only after a real test encode worked. */

    fn wide_os(s: &std::ffi::OsStr) -> Vec<u16> {
        use std::os::windows::ffi::OsStrExt;
        s.encode_wide().chain(std::iter::once(0)).collect()
    }

    fn guid_text(g: &GUID) -> String {
        format!(
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4], g.data4[5], g.data4[6], g.data4[7]
        )
    }

    unsafe fn act_name(a: &IMFActivate) -> String {
        let mut s = PWSTR::null();
        let mut len = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len).is_ok() && !s.is_null() {
            let n = s.to_string().unwrap_or_default();
            CoTaskMemFree(Some(s.0 as *const c_void));
            return n;
        }
        "hardware H.264 encoder".into()
    }

    unsafe fn act_clsid(a: &IMFActivate) -> Option<GUID> {
        a.GetGUID(&MFT_TRANSFORM_CLSID_Attribute).ok()
    }

    // The DLL Windows has registered for a class (read only; 64-bit registry view of this process).
    fn registered_dll(clsid: &GUID) -> Option<PathBuf> {
        unsafe {
            let key = format!("CLSID\\{}\\InprocServer32", guid_text(clsid));
            let k: Vec<u16> = key.encode_utf16().chain(std::iter::once(0)).collect();
            let mut buf = vec![0u16; 1024];
            let mut len = (buf.len() * 2) as u32;
            let r = RegGetValueW(
                HKEY_CLASSES_ROOT,
                PCWSTR(k.as_ptr()),
                PCWSTR::null(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut c_void),
                Some(&mut len),
            );
            if r.0 != 0 {
                return None;
            }
            let n = (len as usize / 2).saturating_sub(1).min(buf.len());
            let s = String::from_utf16_lossy(&buf[..n]);
            if s.trim().is_empty() {
                None
            } else {
                Some(PathBuf::from(s))
            }
        }
    }

    // Looks for `file` in every driver folder of the Windows driver store (no folder name or version is assumed).
    // If several drivers ship it, the most recently written copy wins.
    fn find_in_driverstore(file: &str) -> Option<PathBuf> {
        let root = PathBuf::from(std::env::var_os("SystemRoot").or_else(|| std::env::var_os("windir"))?)
            .join("System32")
            .join("DriverStore")
            .join("FileRepository");
        let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
        for d in std::fs::read_dir(&root).ok()?.flatten() {
            let p = d.path().join(file);
            if let Ok(md) = std::fs::metadata(&p) {
                let t = md.modified().unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().map_or(true, |b| t > b.0) {
                    best = Some((t, p));
                }
            }
        }
        best.map(|b| b.1)
    }

    fn mtime_text(p: &Path) -> String {
        std::fs::metadata(p)
            .and_then(|m| m.modified())
            .map(|t| format!("{:?}", t))
            .unwrap_or_default()
    }

    // Adds a folder to this process's DLL search path and removes it again when the last user is gone.
    static DLLDIR_USERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    struct DllDirGuard;
    impl DllDirGuard {
        fn set(dir: &Path) -> DllDirGuard {
            let w = wide_os(dir.as_os_str());
            unsafe {
                let _ = SetDllDirectoryW(PCWSTR(w.as_ptr()));
            }
            DLLDIR_USERS.fetch_add(1, SeqCst);
            DllDirGuard
        }
    }
    impl Drop for DllDirGuard {
        fn drop(&mut self) {
            if DLLDIR_USERS.fetch_sub(1, SeqCst) == 1 {
                unsafe {
                    let _ = SetDllDirectoryW(PCWSTR::null());
                }
            }
        }
    }

    // Plain COM: load the DLL, ask it for its class factory, create the encoder (IMFTransform).
    unsafe fn create_from_dll(path: &Path, clsid: &GUID) -> WResult<IMFTransform> {
        type GetClassObject = unsafe extern "system" fn(*const GUID, *const GUID, *mut *mut c_void) -> HRESULT;
        let w = wide_os(path.as_os_str());
        let h = LoadLibraryExW(PCWSTR(w.as_ptr()), None, LOAD_WITH_ALTERED_SEARCH_PATH).map_err(|e| ctx("load encoder file", e))?;
        let f = GetProcAddress(h, s!("DllGetClassObject")).ok_or_else(|| err("the encoder file has no DllGetClassObject"))?;
        let f: GetClassObject = std::mem::transmute(f);
        let mut cf: *mut c_void = std::ptr::null_mut();
        f(clsid, &IClassFactory::IID, &mut cf).ok().map_err(|e| ctx("get class factory", e))?;
        let factory = IClassFactory::from_raw(cf);
        factory
            .CreateInstance::<_, IMFTransform>(None::<&IUnknown>)
            .map_err(|e| ctx("create encoder", e))
    }

    struct Created {
        xf: IMFTransform,
        dll: Option<DllDirGuard>,
        method: &'static str,
        dll_path: String,
    }

    // Starts the encoder: normally through its Windows registration, otherwise from the real file in the driver store.
    unsafe fn create_xf(act: &IMFActivate, clsid: &GUID) -> Result<Created, String> {
        let reg = registered_dll(clsid);
        let first = match act.ActivateObject::<IMFTransform>() {
            Ok(xf) => {
                return Ok(Created {
                    xf,
                    dll: None,
                    method: "windows",
                    dll_path: reg.map(|p| p.display().to_string()).unwrap_or_default(),
                })
            }
            Err(e) => ctx("start via Windows registration", e).message(),
        };
        let file = reg
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "mfx_mft_h264ve_64.dll".to_string());
        let mut cands: Vec<PathBuf> = Vec::new();
        if let Some(p) = &reg {
            if p.exists() {
                cands.push(p.clone());
            }
        }
        if let Some(p) = find_in_driverstore(&file) {
            if !cands.contains(&p) {
                cands.push(p);
            }
        }
        if cands.is_empty() {
            return Err(format!(
                "{}. The registered file ({}) does not exist and no copy of {} was found in the driver store",
                first,
                reg.map(|p| p.display().to_string()).unwrap_or_else(|| "none".into()),
                file
            ));
        }
        let mut last = first.clone();
        for p in cands {
            let guard = DllDirGuard::set(p.parent().unwrap_or_else(|| Path::new("")));
            match create_from_dll(&p, clsid) {
                Ok(xf) => {
                    return Ok(Created { xf, dll: Some(guard), method: "driver-folder", dll_path: p.display().to_string() });
                }
                Err(e) => last = format!("{} | {}", first, e.message()),
            }
        }
        Err(last)
    }

    static HW_CACHE: Mutex<Option<(String, HwReport)>> = Mutex::new(None);

    pub fn hw_cached() -> HwReport {
        HW_CACHE
            .lock()
            .unwrap()
            .as_ref()
            .map(|(_, r)| r.clone())
            .unwrap_or_else(|| HwReport { status: "not-checked".into(), ..Default::default() })
    }

    // A real, small encode: 30 moving frames at 640x360 → MP4 → read back and checked.
    fn test_encode(c: Created, name: &str, with_mgr: bool) -> Result<(), String> {
        let (w, h, fps) = (640u32, 360u32, 30u32);
        let path = std::env::temp_dir().join(format!("apppeek-qsv-test-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let result = (|| -> Result<(), String> {
            let enc = unsafe { Encoder::from_xf(c.xf, name.to_string(), &path, w, h, fps, 4_000_000, with_mgr, c.dll) }
                .map_err(|e| e.message())?;
            let (wu, hu) = (w as usize, h as usize);
            let mut nv12 = vec![128u8; wu * hu * 3 / 2];
            for n in 0..30usize {
                for y in 0..hu {
                    for x in 0..wu {
                        nv12[y * wu + x] = (16 + ((x + y + n * 6) % 220)) as u8; // moving gradient: real work for the encoder
                    }
                }
                enc.write(&nv12, (n as i64) * 10_000_000 / fps as i64, 10_000_000 / fps as i64)
                    .map_err(|e| ctx("encode a frame", e).message())?;
            }
            enc.finish().map_err(|e| ctx("finish the test file", e).message())?;
            match inspect_mp4(&path) {
                Some(i) if i.width == w && i.height == h && i.frames >= 25 => Ok(()),
                Some(i) => Err(format!("the test file was not valid ({}x{}, {} frames)", i.width, i.height, i.frames)),
                None => Err("the test file could not be read back".into()),
            }
        })();
        let _ = std::fs::remove_file(&path);
        result
    }

    // The capability check. Cached; refreshed only when the registered encoders or the files behind them change.
    pub fn hw_status(force: bool) -> HwReport {
        co_init();
        unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
        }
        let r = hw_status_inner(force);
        unsafe {
            let _ = MFShutdown();
        }
        r
    }

    fn hw_status_inner(force: bool) -> HwReport {
        let acts = unsafe { hw_activates() };
        if acts.is_empty() {
            let r = HwReport {
                status: "not-detected".into(),
                detail: "Windows lists no hardware H.264 encoder on this PC, so the software encoder is used.".into(),
                ..Default::default()
            };
            *HW_CACHE.lock().unwrap() = Some(("none".into(), r.clone()));
            return r;
        }
        let infos: Vec<(IMFActivate, String, Option<GUID>)> = acts
            .into_iter()
            .map(|a| {
                let n = unsafe { act_name(&a) };
                let c = unsafe { act_clsid(&a) };
                (a, n, c)
            })
            .collect();
        let registered: Vec<String> = infos.iter().map(|i| i.1.clone()).collect();
        // what the cache depends on: the encoders, their registration and the files behind it
        let mut key = String::new();
        for (_, n, c) in &infos {
            key.push_str(n);
            if let Some(c) = c {
                key.push_str(&guid_text(c));
                if let Some(p) = registered_dll(c) {
                    key.push_str(&p.display().to_string());
                    key.push_str(&mtime_text(&p));
                    if let Some(f) = p.file_name().map(|f| f.to_string_lossy().into_owned()) {
                        if let Some(d) = find_in_driverstore(&f) {
                            key.push_str(&d.display().to_string());
                            key.push_str(&mtime_text(&d));
                        }
                    }
                }
            }
        }
        if !force {
            if let Some((k, r)) = HW_CACHE.lock().unwrap().as_ref() {
                if *k == key {
                    return r.clone();
                }
            }
        }

        let mut start_errs: Vec<String> = Vec::new();
        let mut encode_errs: Vec<String> = Vec::new();
        let mut verdict: Option<HwReport> = None;
        'all: for (act, name, clsid) in &infos {
            let Some(clsid) = clsid else { continue };
            let intel = {
                let n = name.to_lowercase();
                n.contains("intel") || n.contains("quick sync")
            };
            for with_mgr in [false, true] {
                let created = match unsafe { create_xf(act, clsid) } {
                    Ok(c) => c,
                    Err(e) => {
                        start_errs.push(format!("{}: {}", name, e));
                        break;
                    }
                };
                let (method, dll_actual) = (created.method, created.dll_path.clone());
                match test_encode(created, name, with_mgr) {
                    Ok(()) => {
                        verdict = Some(HwReport {
                            status: "available".into(),
                            detail: format!(
                                "{} was verified with a real test encode{}.",
                                name,
                                if method == "driver-folder" {
                                    " (its Windows registration is outdated, so AppPeek started it from the driver's own folder)"
                                } else {
                                    ""
                                }
                            ),
                            encoder: name.clone(),
                            clsid: guid_text(clsid),
                            dll_registered: registered_dll(clsid).map(|p| p.display().to_string()).unwrap_or_default(),
                            dll_actual,
                            method: method.into(),
                            needs_d3d: with_mgr,
                            intel,
                            registered: registered.clone(),
                        });
                        break 'all;
                    }
                    Err(e) => encode_errs.push(format!("{}{}: {}", name, if with_mgr { " (with graphics device)" } else { "" }, e)),
                }
            }
        }
        let report = verdict.unwrap_or_else(|| {
            if !encode_errs.is_empty() {
                HwReport {
                    status: "verification-failed".into(),
                    detail: format!("The hardware encoder started, but a test encode failed ({}). The software encoder is used.", encode_errs.join(" | ")),
                    registered: registered.clone(),
                    ..Default::default()
                }
            } else {
                HwReport {
                    status: "registered-unavailable".into(),
                    detail: format!("Windows lists a hardware encoder ({}) but it could not be started ({}). The software encoder is used.", registered.join(", "), start_errs.join(" | ")),
                    registered: registered.clone(),
                    ..Default::default()
                }
            }
        });
        *HW_CACHE.lock().unwrap() = Some((key, report.clone()));
        report
    }

    impl Mft {
        unsafe fn next_event(&self, deadline: Instant) -> WResult<IMFMediaEvent> {
            loop {
                match self.gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(e) => return Ok(e),
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                        if Instant::now() > deadline {
                            return Err(err("the hardware encoder stopped responding"));
                        }
                        thread::sleep(Duration::from_micros(400));
                    }
                    Err(e) => return Err(e),
                }
            }
        }

        unsafe fn drain_one(&self, writer: &IMFSinkWriter, stream: u32) -> WResult<()> {
            let sample = if self.provides {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_size.max(1 << 20))?)?;
                Some(s)
            };
            let mut bufs = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: 0,
                pSample: std::mem::ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: std::mem::ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.xf.ProcessOutput(0, &mut bufs, &mut status);
            let out = std::mem::ManuallyDrop::take(&mut bufs[0].pSample);
            let _ = std::mem::ManuallyDrop::take(&mut bufs[0].pEvents);
            match r {
                Ok(()) => {
                    if let Some(s) = out {
                        writer.WriteSample(stream, &s)?;
                    }
                    Ok(())
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(()),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    if let Ok(t) = self.xf.GetOutputAvailableType(0, 0) {
                        let _ = self.xf.SetOutputType(0, &t, 0);
                    }
                    Ok(())
                }
                Err(e) => Err(e),
            }
        }

        // Waits until the encoder asks for a frame (collecting any finished video meanwhile), then gives it one.
        unsafe fn feed(&self, writer: &IMFSinkWriter, stream: u32, nv12: &[u8], ts: i64, dur: i64) -> WResult<()> {
            let deadline = Instant::now() + Duration::from_secs(6);
            loop {
                let ev = self.next_event(deadline)?;
                let t = ev.GetType()?;
                if t == METransformNeedInput.0 as u32 {
                    let s = make_sample(nv12, ts, dur)?;
                    return self.xf.ProcessInput(0, &s, 0);
                } else if t == METransformHaveOutput.0 as u32 {
                    self.drain_one(writer, stream)?;
                }
            }
        }

        unsafe fn finish(&self, writer: &IMFSinkWriter, stream: u32) -> WResult<()> {
            self.xf.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.xf.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
            let deadline = Instant::now() + Duration::from_secs(15);
            loop {
                let ev = self.next_event(deadline)?;
                let t = ev.GetType()?;
                if t == METransformHaveOutput.0 as u32 {
                    self.drain_one(writer, stream)?;
                } else if t == METransformDrainComplete.0 as u32 {
                    break;
                }
            }
            let _ = self.xf.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            Ok(())
        }
    }

    impl Encoder {
        // Deliberately plain: container, codec, size, rate, bitrate, High profile, a keyframe every second, BT.709.
        // No extra encoder tuning: tuning switched coding tools on after the stream headers were written and produced
        // files that no decoder could read.
        fn open(path: &Path, w: u32, h: u32, fps: u32, bitrate: u32, mode: Mode, opt: Opt) -> WResult<Encoder> {
            unsafe {
                let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
                let mut attrs: Option<IMFAttributes> = None;
                MFCreateAttributes(&mut attrs, 6)?;
                let attrs = attrs.ok_or_else(|| err("attributes"))?;
                attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, (mode != Mode::Software) as u32)?;
                attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
                attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
                let mut d3d = None;
                if mode == Mode::HardwareD3d {
                    let (dev, mgr) = make_dxgi_manager()?;
                    attrs.SetUnknown(&MF_SINK_WRITER_D3D_MANAGER, &mgr)?;
                    d3d = Some((dev, mgr));
                }
                let writer = MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, &attrs)?;

                let out = MFCreateMediaType()?;
                out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
                out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                set_u64(&out, &MF_MT_FRAME_SIZE, w, h)?;
                set_u64(&out, &MF_MT_FRAME_RATE, fps, 1)?;
                set_u64(&out, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                if !opt.lite {
                    out.SetUINT32(&MF_MT_MPEG2_PROFILE, if opt.baseline { 66 } else { 100 })?; // Baseline / High
                    out.SetUINT32(&MF_MT_MAX_KEYFRAME_SPACING, fps)?; // a keyframe every second
                    out.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                    out.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                    out.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                    out.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                }
                let stream = writer.AddStream(&out)?;

                let inp = MFCreateMediaType()?;
                inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                set_u64(&inp, &MF_MT_FRAME_SIZE, w, h)?;
                set_u64(&inp, &MF_MT_FRAME_RATE, fps, 1)?;
                set_u64(&inp, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                if !opt.lite {
                    inp.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                    inp.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                    inp.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                    inp.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                }
                writer.SetInputMediaType(stream, &inp, None)?;

                let (name, hw, found) = actual_encoder(&writer, stream);
                let info = EncInfo {
                    name: if !name.is_empty() {
                        name
                    } else if hw {
                        "hardware H.264 encoder".into()
                    } else if found {
                        "Microsoft software H.264 encoder".into()
                    } else {
                        "H.264 encoder".into()
                    },
                    hardware: hw,
                    note: String::new(),
                };
                writer.BeginWriting()?;
                Ok(Encoder { writer, stream, info, _d3d: d3d, mft: None, _dll: None })
            }
        }

        // Drives an already created hardware encoder; the MP4 writer only receives the finished H.264.
        unsafe fn from_xf(xf: IMFTransform, name: String, path: &Path, w: u32, h: u32, fps: u32, bitrate: u32, with_mgr: bool, dll: Option<DllDirGuard>) -> WResult<Encoder> {
            if let Ok(a) = xf.GetAttributes() {
                let _ = a.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }
            let mut d3d = None;
            if with_mgr {
                let (dev, mgr) = make_dxgi_manager().map_err(|e| ctx("graphics device", e))?;
                xf.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr.as_raw() as usize)
                    .map_err(|e| ctx("give graphics device", e))?;
                d3d = Some((dev, mgr));
            }
            let mk_out = |profile: bool| -> WResult<IMFMediaType> {
                let out = MFCreateMediaType()?;
                out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
                out.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
                out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                set_u64(&out, &MF_MT_FRAME_SIZE, w, h)?;
                set_u64(&out, &MF_MT_FRAME_RATE, fps, 1)?;
                set_u64(&out, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                if profile {
                    out.SetUINT32(&MF_MT_MPEG2_PROFILE, 100)?;
                }
                Ok(out)
            };
            if xf.SetOutputType(0, &mk_out(true)?, 0).is_err() {
                xf.SetOutputType(0, &mk_out(false)?, 0).map_err(|e| ctx("set output format", e))?;
            }
            let inp = MFCreateMediaType()?;
            inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            inp.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            inp.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            set_u64(&inp, &MF_MT_FRAME_SIZE, w, h)?;
            set_u64(&inp, &MF_MT_FRAME_RATE, fps, 1)?;
            set_u64(&inp, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            xf.SetInputType(0, &inp, 0).map_err(|e| ctx("set input format", e))?;
            if let Ok(codec) = xf.cast::<ICodecAPI>() {
                let _ = codec.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &var_u32(0)); // no B-frames: simple, in-order timestamps
                let _ = codec.SetValue(&CODECAPI_AVEncMPVGOPSize, &var_u32(fps)); // a keyframe every second
            }
            let gen: IMFMediaEventGenerator = xf.cast().map_err(|e| ctx("event interface", e))?;
            let si = xf.GetOutputStreamInfo(0).map_err(|e| ctx("stream info", e))?;
            let provides = si.dwFlags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;
            xf.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0).map_err(|e| ctx("begin streaming", e))?;
            xf.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0).map_err(|e| ctx("start of stream", e))?;

            // the MP4 writer just stores the finished H.264
            let wide: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 4)?;
            let attrs = attrs.ok_or_else(|| err("attributes"))?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;
            attrs.SetUINT32(&MF_SINK_WRITER_DISABLE_THROTTLING, 1)?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            let writer = MFCreateSinkWriterFromURL(PCWSTR(wide.as_ptr()), None, &attrs).map_err(|e| ctx("create file", e))?;
            let ot = xf.GetOutputCurrentType(0).map_err(|e| ctx("read output format", e))?;
            let stream = writer.AddStream(&ot).map_err(|e| ctx("add video stream", e))?;
            writer.SetInputMediaType(stream, &ot, None).map_err(|e| ctx("file format", e))?;
            writer.BeginWriting().map_err(|e| ctx("begin file", e))?;
            Ok(Encoder {
                writer,
                stream,
                info: EncInfo { name, hardware: true, note: String::new() },
                _d3d: d3d,
                mft: Some(Mft { xf, gen, provides, out_size: si.cbSize }),
                _dll: dll,
            })
        }

        fn write(&self, nv12: &[u8], ts: i64, dur: i64) -> WResult<()> {
            if let Some(m) = &self.mft {
                return unsafe { m.feed(&self.writer, self.stream, nv12, ts, dur) };
            }
            unsafe {
                let buf = MFCreateMemoryBuffer(nv12.len() as u32)?;
                let mut p: *mut u8 = std::ptr::null_mut();
                buf.Lock(&mut p, None, None)?;
                std::ptr::copy_nonoverlapping(nv12.as_ptr(), p, nv12.len());
                buf.Unlock()?;
                buf.SetCurrentLength(nv12.len() as u32)?;
                let s = MFCreateSample()?;
                s.AddBuffer(&buf)?;
                s.SetSampleTime(ts)?;
                s.SetSampleDuration(dur)?;
                self.writer.WriteSample(self.stream, &s)
            }
        }

        fn finish(self) -> WResult<()> {
            unsafe {
                if let Some(m) = &self.mft {
                    m.finish(&self.writer, self.stream)?;
                }
                self.writer.Finalize()
            }
        }
    }

    // Hardware only when it has been VERIFIED (see hw_status); otherwise, or if it fails to start now, the software
    // encoder (Baseline, the cheapest profile) records exactly as before.
    fn open_best(path: &Path, w: u32, h: u32, fps: u32, bitrate: u32, allow_hw: bool) -> WResult<Encoder> {
        let mut note = String::new();
        if allow_hw {
            let rep = hw_status(false);
            if rep.status == "available" {
                match open_verified(path, w, h, fps, bitrate, &rep) {
                    Ok(e) => return Ok(e),
                    Err(why) => {
                        let _ = std::fs::remove_file(path);
                        note = format!("The hardware encoder passed its test earlier but did not start for this recording ({}).", why);
                    }
                }
            } else {
                note = rep.detail.clone();
            }
            // Windows' own file writer can still use a hardware encoder on PCs where its registration is fine
            if rep.status != "not-detected" && rep.status != "registered-unavailable" {
                for lite in [false, true] {
                    for mode in [Mode::Hardware, Mode::HardwareD3d] {
                        let opt = Opt { lite, baseline: false };
                        match Encoder::open(path, w, h, fps, bitrate, mode, opt) {
                            Ok(e) if e.info.hardware => return Ok(e),
                            Ok(e) => drop(e),
                            Err(_) => {}
                        }
                        let _ = std::fs::remove_file(path);
                    }
                }
            }
        }
        let mut e = Encoder::open(path, w, h, fps, bitrate, Mode::Software, Opt { lite: false, baseline: true })?;
        e.info.note = note;
        Ok(e)
    }

    fn open_verified(path: &Path, w: u32, h: u32, fps: u32, bitrate: u32, rep: &HwReport) -> Result<Encoder, String> {
        unsafe {
            for act in hw_activates() {
                let Some(clsid) = act_clsid(&act) else { continue };
                if guid_text(&clsid) != rep.clsid {
                    continue;
                }
                let c = create_xf(&act, &clsid)?;
                return Encoder::from_xf(c.xf, rep.encoder.clone(), path, w, h, fps, bitrate, rep.needs_d3d, c.dll).map_err(|e| e.message());
            }
        }
        Err("the verified encoder is no longer listed".into())
    }

    fn cores() -> usize {
        thread::available_parallelism().map(|n| n.get()).unwrap_or(2)
    }

    fn encoder_main(
        sh: Arc<Shared>,
        path: PathBuf,
        w: u32,
        h: u32,
        fps: u32,
        bitrate: u32,
        rx: mpsc::Receiver<EncFrame>,
        init: mpsc::Sender<Result<EncInfo, String>>,
        done: mpsc::Sender<Result<EncDone, String>>,
    ) {
        co_init();
        unsafe {
            let _ = MFStartup(MF_VERSION, MFSTARTUP_FULL);
            timeBeginPeriod(1); // the encoder thread waits on the hardware encoder with short sleeps
        }
        let mut enc = match open_best(&path, w, h, fps, bitrate, true) {
            Ok(e) => Some(e),
            Err(e) => {
                let _ = init.send(Err(format!("could not open the H.264 encoder: {}", e.message())));
                unsafe {
                    timeEndPeriod(1);
                    let _ = MFShutdown();
                }
                return;
            }
        };
        let _ = init.send(Ok(enc.as_ref().unwrap().info.clone()));

        let (wu, hu) = (w as usize, h as usize);
        let mut nv12 = vec![0u8; wu * hu * 3 / 2];
        let mut last_id = u64::MAX;
        let threads = cores().clamp(1, 4);
        let mut error: Option<String> = None;
        let mut written = 0u64;
        while let Ok(f) = rx.recv() {
            sh.queue_len.fetch_sub(1, Relaxed);
            let t0 = Instant::now();
            if f.id != last_id {
                bgra_to_nv12(&f.data, wu, hu, &mut nv12, threads);
                last_id = f.id;
            }
            let t_conv = t0.elapsed();
            let mut r = enc.as_ref().unwrap().write(&nv12, f.ts, f.dur);
            // a hardware encoder that fails on its very first frames is replaced by the software one
            if r.is_err() && enc.as_ref().map(|e| e.info.hardware).unwrap_or(false) && written < 30 {
                // close the failed hardware writer first (it holds the file), then start over in software
                drop(enc.take());
                let _ = std::fs::remove_file(&path);
                match Encoder::open(&path, w, h, fps, bitrate, Mode::Software, Opt { lite: false, baseline: true }) {
                    Ok(e2) => {
                        r = e2.write(&nv12, f.ts, f.dur);
                        enc = Some(e2);
                    }
                    Err(e2) => error = Some(e2.message()),
                }
            }
            if let Err(e) = r {
                error = Some(format!("encoder error: {}", e.message()));
                break;
            }
            written += 1;
            sh.enc_written.store(written, Relaxed);
            sh.enc_busy_ns.fetch_add(t0.elapsed().as_nanos() as u64, Relaxed);
            sh.conv_ns.fetch_add(t_conv.as_nanos() as u64, Relaxed);
            sh.write_ns.fetch_add((t0.elapsed() - t_conv).as_nanos() as u64, Relaxed);
            drop(f); // release the frame's memory right away
        }
        // stop: if we bailed on an error, make the capture side stop feeding us
        if error.is_some() {
            sh.stop.store(true, Release);
            while rx.try_recv().is_ok() {
                sh.queue_len.fetch_sub(1, Relaxed);
            }
        }
        let info = enc.as_ref().map(|e| e.info.clone()).unwrap_or_default();
        let fin = match enc.take() {
            Some(e) => e.finish(),
            None => Err(windows::core::Error::new(E_FAIL, "encoder was closed")),
        };
        unsafe {
            timeEndPeriod(1);
            let _ = MFShutdown();
        }
        if let Err(e) = fin {
            error.get_or_insert(format!("could not finish the file: {}", e.message()));
        }
        let _ = done.send(Ok(EncDone { enc: info, error }));
    }

    /* ───────────── pacer (fixed 60 Hz clock + compositing) ───────────── */

    fn wait_until(due: Instant) {
        loop {
            let now = Instant::now();
            if now >= due {
                return;
            }
            let rem = due - now;
            if rem > Duration::from_micros(2600) {
                thread::sleep(rem - Duration::from_micros(2000));
            } else {
                thread::yield_now();
            }
        }
    }

    fn sys_times() -> (u64, u64) {
        unsafe {
            let (mut i, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default());
            let _ = GetSystemTimes(Some(&mut i), Some(&mut k), Some(&mut u));
            let q = |f: FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
            (q(i), q(k) + q(u)) // kernel time includes idle
        }
    }

    fn ram_free_mb() -> u64 {
        unsafe {
            let mut m = MEMORYSTATUSEX {
                dwLength: size_of::<MEMORYSTATUSEX>() as u32,
                ..Default::default()
            };
            if GlobalMemoryStatusEx(&mut m).is_ok() {
                m.ullAvailPhys / 1048576
            } else {
                0
            }
        }
    }

    fn pacer_main(sh: Arc<Shared>, tx: mpsc::SyncSender<EncFrame>, w: usize, h: usize, fps: u32) {
        unsafe {
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            timeBeginPeriod(1);
        }
        while !sh.begun.load(Acquire) {
            if sh.stop.load(Acquire) {
                unsafe {
                    timeEndPeriod(1);
                }
                return;
            }
            thread::sleep(Duration::from_millis(3));
        }
        let t0 = Instant::now();
        let tick_ns = |i: u64| i as u128 * 1_000_000_000 / fps as u128;
        let ts = |i: u64| (i as i128 * 10_000_000 / fps as i128) as i64;
        let interval = Duration::from_nanos((1_000_000_000 / fps) as u64);
        let mut resizer = Resizer::new();
        let mut scaled: Vec<u8> = Vec::new();
        let mut last: Option<(Arc<Vec<u8>>, u64)> = None;
        let mut next_id = 0u64;
        let mut i = 0u64;

        // per-second bookkeeping
        let mut sec_mark = 1u64;
        let mut sec_delivered = 0u32;
        let (mut p_unique, mut p_drop, mut p_busy) = (0u64, 0u64, 0u64);
        let (mut p_idle, mut p_total) = sys_times();
        let mut p_wall = Instant::now();

        loop {
            if sh.stop.load(Acquire) {
                break;
            }
            let due = t0 + Duration::from_nanos(tick_ns(i) as u64);
            wait_until(due);
            if sh.stop.load(Acquire) {
                break;
            }
            let late = Instant::now().saturating_duration_since(due);
            if late > interval + interval / 2 {
                // we fell behind (CPU starved): skip the ticks we missed. The gap is real and is counted.
                let skip = (late.as_nanos() / interval.as_nanos().max(1)) as u64;
                sh.drop_late.fetch_add(skip, Relaxed);
                i += skip;
            }

            let fresh = sh.mailbox.lock().unwrap().take();
            let mut sent: Option<(Arc<Vec<u8>>, u64)> = None;
            if let Some(f) = fresh {
                let layout = sh.layout.lock().unwrap().clone();
                let mut out = vec![0u8; layout.w * layout.h * 4];
                if f.w == layout.dw && f.h == layout.dh {
                    compose(&layout, &f.data, &mut out);
                } else {
                    resizer.run(&f.data, f.w, f.h, layout.dw, layout.dh, &mut scaled);
                    compose(&layout, &scaled, &mut out);
                }
                sh.pool.lock().unwrap().push(f.data);
                next_id += 1;
                sh.unique.fetch_add(1, Relaxed);
                let a = Arc::new(out);
                last = Some((a.clone(), next_id));
                sent = Some((a, next_id));
            } else if let Some((a, id)) = &last {
                // nothing changed on screen since the last tick: re-send the same picture (counted as "held")
                sh.held.fetch_add(1, Relaxed);
                sent = Some((a.clone(), *id));
            }
            if let Some((data, id)) = sent {
                let fr = EncFrame {
                    data,
                    id,
                    ts: ts(i),
                    dur: ts(i + 1) - ts(i),
                };
                sh.queue_len.fetch_add(1, Relaxed);
                match tx.try_send(fr) {
                    Ok(()) => {
                        sh.delivered.fetch_add(1, Relaxed);
                        sec_delivered += 1;
                    }
                    Err(mpsc::TrySendError::Full(_)) => {
                        sh.queue_len.fetch_sub(1, Relaxed);
                        sh.drop_queue.fetch_add(1, Relaxed); // the encoder could not keep up
                    }
                    Err(mpsc::TrySendError::Disconnected(_)) => {
                        sh.queue_len.fetch_sub(1, Relaxed);
                        break;
                    }
                }
            }
            i += 1;
            sh.ticks.store(i, Relaxed);

            // once per second: live numbers, history, honest warnings
            while tick_ns(i) >= sec_mark as u128 * 1_000_000_000 {
                let unique = sh.unique.load(Relaxed);
                let drops = sh.drop_queue.load(Relaxed) + sh.drop_late.load(Relaxed);
                let busy = sh.enc_busy_ns.load(Relaxed);
                let (idle, total) = sys_times();
                let wall = p_wall.elapsed().as_secs_f64().max(0.001);
                let dropped_now = drops - p_drop;
                let mut lv = sh.live.lock().unwrap();
                lv.delivered_fps = sec_delivered as f64;
                lv.capture_fps = (unique - p_unique) as f64;
                lv.encoder_busy = ((busy - p_busy) as f64 / 1e9 / wall).min(1.0);
                lv.cpu = if total > p_total { (1.0 - (idle - p_idle) as f64 / (total - p_total) as f64) * 100.0 } else { 0.0 };
                lv.ram_free_mb = ram_free_mb();
                lv.elapsed = i as f64 / fps as f64;
                if dropped_now as f64 >= (fps as f64 * 0.08).max(3.0) || (sec_delivered as f64) < fps as f64 * 0.88 && sec_mark > 1 && dropped_now > 0 {
                    lv.bad_secs += 1;
                } else if lv.bad_secs > 0 && dropped_now == 0 {
                    lv.bad_secs -= 1;
                }
                if lv.bad_secs >= 2 && lv.warn.is_none() {
                    lv.warn = Some(format!("This PC is too slow for {}×{} at {} fps (encoder {:.0}% busy).", w, h, fps, lv.encoder_busy * 100.0));
                }
                drop(lv);
                sh.secs.lock().unwrap().push(sec_delivered);
                sec_delivered = 0;
                p_unique = unique;
                p_drop = drops;
                p_busy = busy;
                p_idle = idle;
                p_total = total;
                p_wall = Instant::now();
                sec_mark += 1;
            }
        }
        drop(tx); // closes the queue: the encoder drains it and finishes the file
        unsafe {
            timeEndPeriod(1);
        }
    }

    /* ───────────── public operations ───────────── */

    fn videos_dir() -> PathBuf {
        unsafe {
            if let Ok(p) = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None) {
                let s = p.to_string().unwrap_or_default();
                CoTaskMemFree(Some(p.0 as *const c_void));
                if !s.is_empty() {
                    return PathBuf::from(s).join("AppPeek");
                }
            }
        }
        std::env::var_os("USERPROFILE")
            .map(|u| PathBuf::from(u).join("Videos").join("AppPeek"))
            .unwrap_or_else(std::env::temp_dir)
    }

    fn unique_path(dir: &Path, stem: &str) -> PathBuf {
        let mut p = dir.join(format!("{}.mp4", stem));
        let mut n = 1;
        while p.exists() {
            p = dir.join(format!("{}-{}.mp4", stem, n));
            n += 1;
        }
        p
    }

    pub fn probe() -> Probe {
        co_init();
        let mut pr = Probe::default();
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
            match GraphicsCaptureSession::IsSupported() {
                Ok(true) => {}
                _ => {
                    pr.reason = "Windows Graphics Capture needs Windows 10 (1903) or newer".into();
                    return pr;
                }
            }
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
                pr.reason = "Media Foundation is not available".into();
                return pr;
            }
            pr.encoders = hw_encoders();
            pr.hardware = !pr.encoders.is_empty();
            let _ = MFShutdown();
        }
        pr.available = true;
        pr
    }

    unsafe fn hw_encoders() -> Vec<String> {
        let mut out = Vec::new();
        let input = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_NV12,
        };
        let output = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut acts: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut n = 0u32;
        if MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            Some(&input),
            Some(&output),
            &mut acts,
            &mut n,
        )
        .is_ok()
            && !acts.is_null()
        {
            for k in 0..n as usize {
                if let Some(a) = (*acts.add(k)).take() {
                    let mut s = PWSTR::null();
                    let mut len = 0u32;
                    if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut s, &mut len).is_ok() && !s.is_null() {
                        out.push(s.to_string().unwrap_or_default());
                        CoTaskMemFree(Some(s.0 as *const c_void));
                    }
                }
            }
            CoTaskMemFree(Some(acts as *const c_void));
        }
        out
    }

    // Encodes synthetic UI-like frames as fast as the encoder takes them and reports the real throughput.
    pub fn bench(w: u32, h: u32, fps: u32) -> BenchResult {
        co_init();
        let (w, h) = (w.max(2) & !1, h.max(2) & !1);
        unsafe {
            if MFStartup(MF_VERSION, MFSTARTUP_FULL).is_err() {
                return BenchResult::default();
            }
            timeBeginPeriod(1); // fine timer, so the encoder polling is not slowed to ~15 ms steps
        }
        let path = std::env::temp_dir().join(format!("apppeek-bench-{}.mp4", std::process::id()));
        let bitrate = 20_000_000;
        let mut res = BenchResult::default();
        if let Ok(enc) = open_best(&path, w, h, fps, bitrate, true) {
            let (wu, hu) = (w as usize, h as usize);
            let mut bgra = vec![255u8; wu * hu * 4];
            for y in 0..hu {
                // text-like bars
                if (y / 6) % 3 == 0 {
                    for x in (wu / 10)..(wu * 7 / 10) {
                        let o = (y * wu + x) * 4;
                        bgra[o] = 20;
                        bgra[o + 1] = 20;
                        bgra[o + 2] = 20;
                    }
                }
            }
            let mut nv12 = vec![0u8; wu * hu * 3 / 2];
            let t_start = Instant::now();
            let mut n = 0u64;
            let mut t_meas = Instant::now();
            let mut ok = true;
            while t_start.elapsed() < Duration::from_millis(1400) {
                // moving content so the encoder has real work on every frame
                let band = (n as usize * 7) % hu.saturating_sub(40).max(1);
                for y in band..(band + 40).min(hu) {
                    let row = &mut bgra[y * wu * 4..(y + 1) * wu * 4];
                    let v = (n as u8).wrapping_mul(3);
                    for p in row.chunks_exact_mut(4) {
                        p[0] = v;
                        p[1] = 255 - v;
                    }
                }
                bgra_to_nv12(&bgra, wu, hu, &mut nv12, cores().clamp(1, 4));
                let ts = (n as i64) * 10_000_000 / fps as i64;
                if enc.write(&nv12, ts, 10_000_000 / fps as i64).is_err() {
                    ok = false;
                    break;
                }
                n += 1;
                if n == 12 {
                    t_meas = Instant::now(); // ignore the warm-up
                }
                if n > 20 && t_meas.elapsed() > Duration::from_millis(500) {
                    // hopeless: stop early instead of making the user wait
                    let so_far = (n - 12) as f64 / t_meas.elapsed().as_secs_f64();
                    if so_far < fps as f64 * 0.8 {
                        break;
                    }
                }
            }
            res.hardware = enc.info.hardware;
            res.encoder = enc.info.name.clone();
            let _ = enc.finish();
            let secs = t_meas.elapsed().as_secs_f64().max(0.001);
            res.fps = if n > 12 { (n - 12) as f64 / secs } else { 0.0 };
            // needs headroom: compositing and the live app also use the CPU while recording
            let need = if res.hardware { 1.1 } else { 1.9 }; // software also competes with the app for the CPU
            res.ok = ok && res.fps >= fps as f64 * need;
        }
        let _ = std::fs::remove_file(&path);
        unsafe {
            timeEndPeriod(1);
            let _ = MFShutdown();
        }
        res
    }

    pub fn prepare(hwnd: isize, data: Vec<u8>) -> Result<PrepareInfo, String> {
        cancel(); // never two recordings at once
        let (meta, layout) = parse_payload(&data)?;
        drop(data);
        let dir = videos_dir();
        std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create {}: {}", dir.display(), e))?;
        let stem = if meta.name.is_empty() { "AppPeek".to_string() } else { meta.name.clone() };
        let path = unique_path(&dir, &stem);
        // The encoder writes into the temp folder (always writable); the finished file is copied to Videos\AppPeek.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let tmp = std::env::temp_dir().join(format!("apppeek-rec-{}-{}.mp4", std::process::id(), nanos));

        let free = ram_free_mb();
        let qcap = if free < 2500 { 3 } else { 6 };
        let sh = Arc::new(Shared {
            stop: AtomicBool::new(false),
            begun: AtomicBool::new(false),
            has_frame: AtomicBool::new(false),
            cursor_excluded: AtomicBool::new(false),
            rect: Mutex::new(meta.rect),
            layout: Mutex::new(Arc::new(layout)),
            mailbox: Mutex::new(None),
            pool: Mutex::new(Vec::new()),
            wgc_frames: AtomicU64::new(0),
            superseded: AtomicU64::new(0),
            unique: AtomicU64::new(0),
            held: AtomicU64::new(0),
            delivered: AtomicU64::new(0),
            drop_queue: AtomicU64::new(0),
            drop_late: AtomicU64::new(0),
            enc_written: AtomicU64::new(0),
            enc_busy_ns: AtomicU64::new(0),
            conv_ns: AtomicU64::new(0),
            write_ns: AtomicU64::new(0),
            queue_len: AtomicUsize::new(0),
            ticks: AtomicU64::new(0),
            live: Mutex::new(Live::default()),
            secs: Mutex::new(Vec::new()),
            fps: meta.fps,
        });

        let (tx, rx) = mpsc::sync_channel::<EncFrame>(qcap);
        let (einit_tx, einit_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let mut threads = Vec::new();
        {
            let (sh2, p2) = (sh.clone(), tmp.clone());
            let (w, h, fps, br) = (meta.w as u32, meta.h as u32, meta.fps, meta.bitrate.max(1_000_000));
            threads.push(thread::spawn(move || encoder_main(sh2, p2, w, h, fps, br, rx, einit_tx, done_tx)));
        }
        let enc = match einit_rx.recv_timeout(Duration::from_secs(12)) {
            Ok(Ok(i)) => i,
            Ok(Err(e)) => {
                sh.stop.store(true, Release);
                return Err(e);
            }
            Err(_) => {
                sh.stop.store(true, Release);
                return Err("the video encoder did not start in time".into());
            }
        };

        let (cinit_tx, cinit_rx) = mpsc::channel();
        {
            let sh2 = sh.clone();
            threads.push(thread::spawn(move || capture_main(hwnd, sh2, cinit_tx)));
        }
        let cap = match cinit_rx.recv_timeout(Duration::from_secs(8)) {
            Ok(Ok(c)) => c,
            Ok(Err(e)) => {
                sh.stop.store(true, Release);
                let _ = std::fs::remove_file(&tmp);
                return Err(e);
            }
            Err(_) => {
                sh.stop.store(true, Release);
                let _ = std::fs::remove_file(&tmp);
                return Err("window capture did not start in time".into());
            }
        };
        // wait for the first real frame so the recording never starts on nothing
        let t = Instant::now();
        while !sh.has_frame.load(Acquire) {
            if t.elapsed() > Duration::from_millis(3000) {
                sh.stop.store(true, Release);
                let _ = std::fs::remove_file(&tmp);
                return Err("the window produced no frames (is it minimised?)".into());
            }
            thread::sleep(Duration::from_millis(10));
        }
        {
            let (sh2, w, h, fps) = (sh.clone(), meta.w, meta.h, meta.fps);
            threads.push(thread::spawn(move || pacer_main(sh2, tx, w, h, fps)));
        }
        let info = PrepareInfo {
            encoder: enc.name.clone(),
            hardware: enc.hardware,
            cursor_excluded: cap.cursor_excluded,
            path: path.to_string_lossy().into_owned(),
            queue: qcap,
        };
        *ENGINE.lock().unwrap() = Some(Engine {
            shared: sh,
            threads,
            done_rx,
            path,
            tmp,
            meta,
            enc,
        });
        Ok(info)
    }

    pub fn set_layout(data: Vec<u8>) -> Result<(), String> {
        let (meta, layout) = parse_payload(&data)?;
        let g = ENGINE.lock().unwrap();
        let e = g.as_ref().ok_or("no recording is running")?;
        if meta.w != e.meta.w || meta.h != e.meta.h {
            return Err("the output size cannot change during a recording".into());
        }
        *e.shared.layout.lock().unwrap() = Arc::new(layout);
        *e.shared.rect.lock().unwrap() = meta.rect;
        Ok(())
    }

    pub fn set_rect(r: RectArg) {
        if let Some(e) = ENGINE.lock().unwrap().as_ref() {
            *e.shared.rect.lock().unwrap() = RectI { x: r.x, y: r.y, w: r.w, h: r.h };
        }
    }

    pub fn begin() -> Result<(), String> {
        let g = ENGINE.lock().unwrap();
        let e = g.as_ref().ok_or("no recording is prepared")?;
        e.shared.begun.store(true, Release);
        Ok(())
    }

    pub fn stats() -> Stats {
        let g = ENGINE.lock().unwrap();
        let Some(e) = g.as_ref() else { return Stats::default() };
        let sh = &e.shared;
        let lv = sh.live.lock().unwrap();
        Stats {
            running: sh.begun.load(Acquire) && !sh.stop.load(Acquire),
            elapsed: lv.elapsed,
            delivered_fps: lv.delivered_fps,
            capture_fps: lv.capture_fps,
            encoder_busy: lv.encoder_busy,
            cpu: lv.cpu,
            ram_free_mb: lv.ram_free_mb,
            queue: sh.queue_len.load(Relaxed),
            dropped: sh.drop_queue.load(Relaxed) + sh.drop_late.load(Relaxed),
            warn: lv.warn.clone(),
        }
    }

    pub fn cancel() {
        let e = ENGINE.lock().unwrap().take();
        if let Some(e) = e {
            e.shared.stop.store(true, Release);
            for t in e.threads {
                let _ = t.join();
            }
            let _ = std::fs::remove_file(&e.tmp);
        }
    }

    pub fn stop() -> Result<Report, String> {
        let e = ENGINE.lock().unwrap().take().ok_or("no recording is running")?;
        let sh = e.shared.clone();
        sh.stop.store(true, Release);
        let done = e.done_rx.recv_timeout(Duration::from_secs(60));
        for t in e.threads {
            let _ = t.join();
        }
        let done = match done {
            Ok(Ok(d)) => d,
            _ => return Err("the encoder did not finish".into()),
        };
        if let Some(msg) = done.error {
            let _ = std::fs::remove_file(&e.tmp);
            return Err(msg);
        }
        let mut notes = Vec::new();
        let mut final_path = e.path.clone();
        match std::fs::copy(&e.tmp, &e.path) {
            Ok(_) => {
                let _ = std::fs::remove_file(&e.tmp);
            }
            Err(err) => {
                // never lose a finished recording: keep it where it is and say so
                final_path = e.tmp.clone();
                notes.push(format!(
                    "could not copy into {} ({}); the video is kept at {}",
                    e.path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
                    err,
                    e.tmp.display()
                ));
            }
        }
        let ticks = sh.ticks.load(Relaxed);
        let fps = e.meta.fps;
        let duration = ticks as f64 / fps as f64;
        let delivered = sh.delivered.load(Relaxed);
        let (dq, dl) = (sh.drop_queue.load(Relaxed), sh.drop_late.load(Relaxed));
        let secs = sh.secs.lock().unwrap().clone();
        let avg = if duration > 0.0 { delivered as f64 / duration } else { 0.0 };
        let min = if secs.is_empty() { avg } else { *secs.iter().min().unwrap() as f64 };
        let dropped = dq + dl;
        let sustained = ticks > 0 && (dropped as f64) / (ticks as f64) < 0.01 && min >= fps as f64 * 0.9;
        let inspect = inspect_mp4(&final_path);
        if let Some(i) = &inspect {
            if i.width as usize != e.meta.w || i.height as usize != e.meta.h {
                notes.push(format!("file is {}×{} but {}×{} was requested", i.width, i.height, e.meta.w, e.meta.h));
            }
            if i.frames == 0 {
                notes.push("the saved file contains no video frames".into());
            }
        } else {
            notes.push("the saved file could not be inspected".into());
        }
        if !done.enc.note.is_empty() {
            notes.push(done.enc.note.clone());
        }
        if !sustained {
            // the UI turns this into a plain sentence; kept short here
            notes.push(format!("{} of {} frames were lost", dropped, ticks));
        }
        Ok(Report {
            path: final_path.to_string_lossy().into_owned(),
            name: final_path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            width: e.meta.w as u32,
            height: e.meta.h as u32,
            fps_target: fps,
            duration,
            avg_fps: avg,
            min_fps: min,
            delivered,
            unique_frames: sh.unique.load(Relaxed),
            held_frames: sh.held.load(Relaxed),
            dropped_queue: dq,
            dropped_late: dl,
            dropped,
            encoder: done.enc.name,
            hardware: done.enc.hardware,
            bitrate_target: e.meta.bitrate,
            sustained,
            hw_status: hw_cached().status,
            hw_detail: hw_cached().detail,
            convert_ms: sh.conv_ns.load(Relaxed) as f64 / 1e6 / sh.enc_written.load(Relaxed).max(1) as f64,
            encode_ms: sh.write_ns.load(Relaxed) as f64 / 1e6 / sh.enc_written.load(Relaxed).max(1) as f64,
            notes,
            inspect,
        })
    }

    /* ───────────── MP4 inspection (the same facts ffprobe prints, read from the saved file) ───────────── */

    fn be32(b: &[u8], o: usize) -> u32 {
        b.get(o..o + 4).map(|s| u32::from_be_bytes(s.try_into().unwrap())).unwrap_or(0)
    }
    fn be64(b: &[u8], o: usize) -> u64 {
        b.get(o..o + 8).map(|s| u64::from_be_bytes(s.try_into().unwrap())).unwrap_or(0)
    }

    fn boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
        let mut v = Vec::new();
        let mut o = 0usize;
        while o + 8 <= data.len() {
            let size = be32(data, o) as u64;
            let typ: [u8; 4] = data[o + 4..o + 8].try_into().unwrap();
            let (hdr, size) = match size {
                1 => (16usize, be64(data, o + 8)),
                0 => (8usize, (data.len() - o) as u64),
                s => (8usize, s),
            };
            if size < hdr as u64 || o as u64 + size > data.len() as u64 {
                break;
            }
            v.push((typ, &data[o + hdr..o + size as usize]));
            o += size as usize;
        }
        v
    }

    fn find<'a>(list: &[([u8; 4], &'a [u8])], t: &[u8; 4]) -> Option<&'a [u8]> {
        list.iter().find(|(k, _)| k == t).map(|(_, v)| *v)
    }

    pub fn inspect_mp4(path: &Path) -> Option<Inspect> {
        let mut f = std::fs::File::open(path).ok()?;
        let file_bytes = f.metadata().ok()?.len();
        // walk the top-level boxes without reading the media data
        let (mut pos, mut moov, mut moov_at, mut mdat_at) = (0u64, None::<Vec<u8>>, u64::MAX, u64::MAX);
        let mut brand = String::new();
        while pos + 8 <= file_bytes {
            f.seek(SeekFrom::Start(pos)).ok()?;
            let mut h = [0u8; 16];
            let n = f.read(&mut h).ok()?;
            if n < 8 {
                break;
            }
            let mut size = u32::from_be_bytes(h[0..4].try_into().unwrap()) as u64;
            let typ: [u8; 4] = h[4..8].try_into().unwrap();
            let mut hdr = 8u64;
            if size == 1 && n >= 16 {
                size = u64::from_be_bytes(h[8..16].try_into().unwrap());
                hdr = 16;
            } else if size == 0 {
                size = file_bytes - pos;
            }
            if size < hdr || pos + size > file_bytes {
                break;
            }
            match &typ {
                b"ftyp" => {
                    let mut b = vec![0u8; 4];
                    f.seek(SeekFrom::Start(pos + hdr)).ok()?;
                    f.read_exact(&mut b).ok()?;
                    brand = String::from_utf8_lossy(&b).into_owned();
                }
                b"mdat" => mdat_at = mdat_at.min(pos),
                b"moov" => {
                    moov_at = pos;
                    let mut b = vec![0u8; (size - hdr) as usize];
                    f.seek(SeekFrom::Start(pos + hdr)).ok()?;
                    f.read_exact(&mut b).ok()?;
                    moov = Some(b);
                }
                _ => {}
            }
            pos += size;
        }
        let moov = moov?;
        for (t, trak) in boxes(&moov) {
            if &t != b"trak" {
                continue;
            }
            let tb = boxes(trak);
            let mdia = boxes(find(&tb, b"mdia")?);
            let hdlr = find(&mdia, b"hdlr")?;
            if hdlr.get(8..12)? != b"vide" {
                continue;
            }
            let tkhd = find(&tb, b"tkhd")?;
            let off = if tkhd[0] == 1 { 88 } else { 76 };
            let (width, height) = (be32(tkhd, off) >> 16, be32(tkhd, off + 4) >> 16);
            let mdhd = find(&mdia, b"mdhd")?;
            let (scale, dur) = if mdhd[0] == 1 {
                (be32(mdhd, 20) as f64, be64(mdhd, 24) as f64)
            } else {
                (be32(mdhd, 12) as f64, be32(mdhd, 16) as f64)
            };
            let duration = if scale > 0.0 { dur / scale } else { 0.0 };
            let stbl = boxes(find(&boxes(find(&mdia, b"minf")?), b"stbl")?);
            // sample count + total bytes
            let stsz = find(&stbl, b"stsz")?;
            let (fixed, count) = (be32(stsz, 4) as u64, be32(stsz, 8) as u64);
            let bytes: u64 = if fixed != 0 { fixed * count } else { (0..count as usize).map(|i| be32(stsz, 12 + i * 4) as u64).sum() };
            // codec / profile / level
            let stsd = find(&stbl, b"stsd")?;
            let entries = boxes(stsd.get(8..)?);
            let (kind, entry) = entries.first()?;
            let codec = String::from_utf8_lossy(kind).into_owned();
            let mut profile = String::new();
            let mut level = String::new();
            if let Some(ch) = entry.get(78..) {
                if let Some(avcc) = find(&boxes(ch), b"avcC") {
                    profile = match avcc.get(1).copied().unwrap_or(0) {
                        66 => "Baseline",
                        77 => "Main",
                        88 => "Extended",
                        100 => "High",
                        110 => "High 10",
                        122 => "High 4:2:2",
                        244 => "High 4:4:4",
                        _ => "unknown",
                    }
                    .into();
                    let l = avcc.get(3).copied().unwrap_or(0);
                    level = format!("{}.{}", l / 10, l % 10);
                }
            }
            return Some(Inspect {
                container: if brand.is_empty() { "mp4".into() } else { format!("mp4 ({})", brand.trim()) },
                codec: if codec == "avc1" { "H.264".into() } else { codec },
                profile,
                level,
                width,
                height,
                frames: count,
                duration,
                avg_fps: if duration > 0.0 { count as f64 / duration } else { 0.0 },
                bitrate: if duration > 0.0 { (bytes as f64 * 8.0 / duration) as u64 } else { 0 },
                file_bytes,
                faststart: moov_at < mdat_at,
                by: "built-in MP4 inspector (same fields as ffprobe)".into(),
            });
        }
        None
    }

}